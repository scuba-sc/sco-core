// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::collections::VecDeque;

const READY: &str = "sco.runtime.ready";
const TICK: &str = "sco.runtime.tick";
const STOPPING: &str = "sco.runtime.stopping";

pub(super) struct Subscription {
    pub owner: Handle,
    pub closed: bool,
    pub pins: usize,
    id: String,
    major: u16,
    min_minor: u16,
    seq: u64,
    ctx: *mut c_void,
    callback: abi::EventFn,
}
// Registration borrows callback/ctx until confirmed unsubscribed or managed owner retirement.
// All invocations occur on the one host lane, with admission + pin taken under the state lock.
unsafe impl Send for Subscription {}
struct Queued {
    publisher: Handle,
    id: String,
    major: u16,
    minor: u16,
    data: Vec<u8>,
    sequence: u64,
}
#[derive(Default)]
pub(super) struct Schedule {
    queue: VecDeque<Queued>,
    bytes: usize,
    sequence: u64,
    sub_order: u64,
    ready: bool,
    stopping: bool,
}
impl Schedule {
    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.bytes = 0;
    }
    pub(super) fn cancel_publisher(&mut self, owner: Handle) {
        self.queue.retain(|e| {
            if e.publisher == owner {
                self.bytes -= e.data.len();
                false
            } else {
                true
            }
        });
    }
    fn add(
        &mut self,
        publisher: Handle,
        id: &str,
        major: u16,
        minor: u16,
        data: &[u8],
    ) -> KResult<()> {
        if self.queue.len() >= 1024 || self.bytes + data.len() > 16_777_216 {
            return Err(LIMIT_EXCEEDED);
        }
        let sequence = self.sequence.checked_add(1).ok_or(LIMIT_EXCEEDED)?;
        self.queue.try_reserve(1).map_err(|_| LIMIT_EXCEEDED)?;
        let mut copy = Vec::new();
        copy.try_reserve_exact(data.len())
            .map_err(|_| LIMIT_EXCEEDED)?;
        copy.extend_from_slice(data);
        self.bytes += data.len();
        self.sequence = sequence;
        self.queue.push_back(Queued {
            publisher,
            id: id.into(),
            major,
            minor,
            data: copy,
            sequence,
        });
        Ok(())
    }
}
impl Kernel {
    /// Composition authorizes a declared custom publisher. Core event names are host-only.
    pub fn bind_event(&self, owner: Handle, id: &str, major: u16) -> KResult<()> {
        self.control()?;
        if !valid_id(id) || major == 0 {
            return Err(BAD_ARGUMENT);
        }
        if matches!(id, READY | TICK | STOPPING) {
            return Err(PERMISSION_DENIED);
        }
        let mut s = self.state();
        s.registerable(owner)?;
        s.owner_mut(owner)?.emits.insert((id.into(), major));
        Ok(())
    }
    pub(super) unsafe fn subscribe(
        &self,
        owner: Handle,
        desc: &abi::SubscriptionDesc,
    ) -> KResult<Handle> {
        let mut s = self.state();
        s.registerable(owner)?;
        let id = unsafe { ffi::text(&desc.id, 127) }?;
        if !valid_id(id) || desc.major == 0 {
            return Err(BAD_ARGUMENT);
        }
        let callback = desc.callback.ok_or(BAD_ARGUMENT)?;
        let seq = s.schedule.sub_order.checked_add(1).ok_or(LIMIT_EXCEEDED)?;
        let h = s.allocate(owner, handles::SUBSCRIPTION)?;
        s.schedule.sub_order = seq;
        s.subscriptions.insert(
            h,
            Subscription {
                owner,
                closed: false,
                pins: 0,
                id: id.into(),
                major: desc.major,
                min_minor: desc.min_minor,
                seq,
                ctx: desc.ctx,
                callback,
            },
        );
        Ok(h)
    }
    pub(super) fn unsubscribe(&self, owner: Handle, h: Handle) -> KResult<()> {
        let mut s = self.state();
        let phase = s.owner(owner)?.phase;
        if s.subscriptions.get(&h).is_none_or(|v| v.owner != owner) {
            return Err(RETIRED);
        }
        s.reducible(owner)?;
        if phase == Phase::Initialising {
            return Err(CLOSED);
        }
        let sub = s.subscriptions.get_mut(&h).unwrap();
        sub.closed = true;
        if sub.pins != 0 {
            return Err(BUSY);
        }
        s.subscriptions.remove(&h);
        s.release(owner, h);
        Ok(())
    }
    pub(super) unsafe fn emit(&self, owner: Handle, event: &abi::Event) -> KResult<()> {
        let mut s = self.state();
        s.registerable(owner)?;
        let o = s.owner(owner)?;
        if o.phase != Phase::Active {
            return Err(CLOSED);
        }
        let id = unsafe { ffi::text(&event.id, 127) }?;
        if !valid_id(id) || event.major == 0 {
            return Err(BAD_ARGUMENT);
        }
        if !o
            .emits
            .iter()
            .any(|(key, m)| key == id && *m == event.major)
        {
            return Err(PERMISSION_DENIED);
        }
        let data = unsafe { abi::read_bytes(&event.payload, 65_536) }?;
        s.schedule.add(owner, id, event.major, event.minor, data)
    }
    pub fn emit_host(&self, id: &str, data: &[u8]) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        if s.dispatch_closed {
            return Err(CLOSED);
        }
        match id {
            READY if data.is_empty() && !s.schedule.ready && !s.stopping => {
                s.schedule.add(0, id, 1, 0, data)?;
                s.schedule.ready = true;
            }
            TICK if data.len() == 8 && !s.stopping => s.schedule.add(0, id, 1, 0, data)?,
            STOPPING if data.is_empty() && s.stopping && !s.schedule.stopping => {
                s.schedule.add(0, id, 1, 0, data)?;
                s.schedule.stopping = true;
            }
            READY | TICK | STOPPING if s.stopping || id == READY && s.schedule.ready => {
                return Err(CLOSED);
            }
            _ => return Err(BAD_ARGUMENT),
        }
        Ok(())
    }
    pub fn drain(&self) -> KResult<()> {
        self.control()?;
        let cutoff = self.state().schedule.sequence;
        loop {
            let mut s = self.state();
            if s.schedule.queue.front().is_none_or(|e| e.sequence > cutoff) {
                break;
            }
            let e = s.schedule.queue.pop_front().unwrap();
            // Keep the copied payload charged while it is borrowed for delivery.
            let mut snap: Vec<_> = s
                .subscriptions
                .iter()
                .filter(|(_, v)| {
                    !v.closed
                        && v.id == e.id
                        && v.major == e.major
                        && v.min_minor <= e.minor
                        && s.owners[&v.owner].phase == Phase::Active
                })
                .map(|(&h, v)| (v.seq, h))
                .collect();
            snap.sort_unstable();
            drop(s);
            let event = abi::Event {
                size: size_of::<abi::Event>() as u32,
                major: e.major,
                minor: e.minor,
                id: abi::Bytes::new(e.id.as_bytes()),
                payload: abi::Bytes::new(&e.data),
            };
            let callout = if e.publisher == 0 && e.id == STOPPING {
                context::Callout::FinalStopping
            } else {
                context::Callout::Callback
            };
            for (_, h) in snap {
                let mut s = self.state();
                if e.publisher != 0
                    && !s
                        .owners
                        .get(&e.publisher)
                        .is_some_and(|o| o.phase == Phase::Active)
                {
                    break;
                }
                let Some(sub) = s.subscriptions.get(&h) else {
                    continue;
                };
                let owner = sub.owner;
                if sub.closed || s.owners[&owner].phase != Phase::Active {
                    continue;
                }
                let callback = sub.callback;
                let ctx = sub.ctx;
                s.subscriptions.get_mut(&h).unwrap().pins += 1;
                s.pin(owner);
                drop(s);
                let (code, frame) = context::scoped(self, owner, callout, || unsafe {
                    callback(owner, ctx, h, &event)
                });
                let mut s = self.state();
                s.subscriptions.get_mut(&h).unwrap().pins -= 1;
                s.unpin(owner);
                if code != OK {
                    let message = frame
                        .detail
                        .unwrap_or_else(|| format!("{} callback returned {code}", e.id));
                    s.faults.entry(owner).or_insert_with(|| Fault {
                        stage: e.id.clone(),
                        message,
                    });
                    s.seal(owner);
                }
            }
            self.state().schedule.bytes -= e.data.len();
        }
        self.reap()
    }
}
