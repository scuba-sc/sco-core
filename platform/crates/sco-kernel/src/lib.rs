// SPDX-License-Identifier: GPL-3.0-only
//! A game-neutral checked registry. Every plugin call returns through the immutable host table;
//! no consumer ever receives a provider address. State transitions and admissions share one lock.
use sco_abi as abi;
use sco_contracts::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::{self, ThreadId};

mod context;
mod events;
mod ffi;
mod handles;
mod registry;
#[cfg(test)]
mod tests;

pub type KResult<T> = Result<T, ResultCode>;

#[derive(Clone, Debug)]
pub struct Fault {
    pub stage: String,
    pub message: String,
}
#[derive(Clone, Debug)]
pub struct CallbackOutcome {
    pub code: ResultCode,
    pub detail: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Report {
    pub owner: Handle,
    pub id: Arc<str>,
    pub kind: u32,
    pub text: String,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub leases: usize,
    pub publications: usize,
    pub resources: usize,
    pub subscriptions: usize,
    pub operations: usize,
    pub in_flight: usize,
}
impl Usage {
    fn entries(self) -> usize {
        self.leases + self.publications + self.resources + self.subscriptions + self.operations
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Initialising,
    Activating,
    Active,
    Closing,
    Retiring,
}
struct Owner {
    id: Arc<str>,
    phase: Phase,
    grants: HashSet<String>,
    denied_methods: HashSet<(&'static str, u32)>,
    provides: HashSet<(String, u16)>,
    emits: HashSet<(String, u16)>,
    entries: usize,
    pins: usize,
    status_index: Option<usize>,
}

#[derive(Clone, Copy)]
struct Target {
    invoke: abi::InvokeFn,
    dispose: Option<abi::DropResourceFn>,
    ctx: *mut c_void,
}
// The descriptor's ABI requires a stable lifetime through publication drain. Callbacks declared
// ANY must serialize their own state; HOST callbacks are never invoked outside the bound turn.
unsafe impl Send for Target {}
struct Publication {
    owner: Handle,
    contract: &'static Contract,
    minor: u16,
    target: Target,
    closed: bool,
    pins: usize,
    /// Only types with a contract-declared live limit have entries in this map.
    live_counts: HashMap<(Handle, u32), u32>,
}
#[derive(Clone, Copy)]
struct Lease {
    owner: Handle,
    publication: Handle,
    open: bool,
    pins: usize,
}
#[derive(PartialEq, Eq)]
enum Life {
    Live,
    Closed,
    Disposing,
    Retained,
}
struct Resource {
    owner: Handle,
    publication: Handle,
    lease: Handle,
    ty: u32,
    cookie: u64,
    life: Life,
    pins: usize,
}

#[derive(Default)]
struct State {
    owners: HashMap<Handle, Owner>,
    live_ids: HashMap<Arc<str>, Handle>,
    contracts: HashMap<&'static str, HashMap<u16, &'static Contract>>,
    publications: HashMap<Handle, Publication>,
    names: HashMap<&'static str, HashMap<u16, Handle>>,
    leases: HashMap<Handle, Lease>,
    resources: HashMap<Handle, Resource>,
    subscriptions: HashMap<Handle, events::Subscription>,
    schedule: events::Schedule,
    faults: HashMap<Handle, Fault>,
    reports: Vec<Report>,
    disposed: HashMap<Handle, usize>,
    entries: usize,
    pending_disposals: usize,
    stopping: bool,
    dispatch_closed: bool,
}
impl State {
    fn owner(&self, h: Handle) -> KResult<&Owner> {
        self.owners.get(&h).ok_or(RETIRED)
    }
    fn owner_mut(&mut self, h: Handle) -> KResult<&mut Owner> {
        self.owners.get_mut(&h).ok_or(RETIRED)
    }
    fn allocate(&mut self, owner: Handle, kind: u8) -> KResult<Handle> {
        if self.entries >= 65_536 || self.owner(owner)?.entries >= 4096 {
            return Err(LIMIT_EXCEEDED);
        }
        let handle = handles::allocate(kind)?;
        self.entries += 1;
        self.owner_mut(owner)?.entries += 1;
        Ok(handle)
    }
    fn release(&mut self, owner: Handle, handle: Handle) {
        self.entries -= 1;
        self.owners.get_mut(&owner).unwrap().entries -= 1;
        handles::release(handle);
    }
    fn registerable(&self, self_id: Handle) -> KResult<()> {
        let phase = self.owner(self_id)?.phase;
        if self.stopping
            || context::disposing()
            || !matches!(
                phase,
                Phase::Initialising | Phase::Activating | Phase::Active
            )
        {
            Err(CLOSED)
        } else {
            Ok(())
        }
    }
    fn reducible(&self, owner: Handle) -> KResult<()> {
        if self.owner(owner)?.phase == Phase::Retiring || context::disposing() {
            Err(CLOSED)
        } else {
            Ok(())
        }
    }
    fn pin(&mut self, h: Handle) {
        self.owners.get_mut(&h).unwrap().pins += 1;
    }
    fn unpin(&mut self, h: Handle) {
        self.owners.get_mut(&h).unwrap().pins -= 1;
    }
    fn seal(&mut self, owner: Handle) {
        if let Some(o) = self.owners.get_mut(&owner) {
            if o.phase != Phase::Retiring {
                o.phase = Phase::Closing;
            }
        }
        let pubs: Vec<_> = self
            .publications
            .iter()
            .filter(|(_, p)| p.owner == owner && !p.closed)
            .map(|(&h, _)| h)
            .collect();
        for h in pubs {
            self.close_publication(h);
        }
        for v in self.subscriptions.values_mut().filter(|s| s.owner == owner) {
            v.closed = true;
        }
        self.schedule.cancel_publisher(owner);
    }
    fn sweep(&mut self, owner: Handle) {
        let leases: Vec<_> = self
            .leases
            .iter()
            .filter(|(_, l)| l.owner == owner)
            .map(|(&h, _)| h)
            .collect();
        for h in leases {
            self.close_lease(h);
        }
        let subs: Vec<_> = self
            .subscriptions
            .iter()
            .filter(|(_, s)| s.owner == owner && s.pins == 0)
            .map(|(&h, _)| h)
            .collect();
        for h in subs {
            self.subscriptions.remove(&h);
            self.release(owner, h);
        }
    }
}

struct Inner {
    host: ThreadId,
    state: Mutex<State>,
}
#[derive(Clone)]
pub struct Kernel(Arc<Inner>);
impl Default for Kernel {
    fn default() -> Self {
        Self::new()
    }
}
impl Kernel {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            host: thread::current().id(),
            state: Mutex::new(State::default()),
        }))
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap()
    }
    fn host(&self) -> KResult<()> {
        if context::on_host(self) {
            Ok(())
        } else {
            Err(WRONG_CONTEXT)
        }
    }
    fn control(&self) -> KResult<()> {
        self.host()?;
        if context::has_frame() {
            Err(BUSY)
        } else {
            Ok(())
        }
    }
    pub fn turn<T>(&self, f: impl FnOnce() -> T) -> KResult<T> {
        context::turn(self, f)
    }
    /// The physically base-only table for native and matched-source Rust callers.
    pub fn host_table(&self) -> &'static abi::HostApi {
        &ffi::TABLE
    }
    pub fn register_contract(&self, contract: &'static Contract) -> KResult<()> {
        self.control()?;
        if !valid_id(contract.id)
            || contract.major == 0
            || contract.methods.is_empty()
            || contract.methods.len() > 1024
        {
            return Err(BAD_ARGUMENT);
        }
        for (i, &(ty, limit)) in contract.resource_limits.iter().enumerate() {
            if ty == 0
                || limit == 0
                || contract.resource_limits[..i]
                    .iter()
                    .any(|&(prior, _)| prior == ty)
            {
                return Err(BAD_ARGUMENT);
            }
        }
        let mut last = 0;
        for m in contract.methods {
            if m.context > CONTEXT_HOST
                || m.since_minor < last
                || m.since_minor > contract.minor
                || [m.request_min_size, m.response_min_size]
                    .iter()
                    .any(|&n| n != 0 && !(4..=4096).contains(&n))
            {
                return Err(BAD_ARGUMENT);
            }
            last = m.since_minor;
        }
        let mut s = self.state();
        let versions = s.contracts.entry(contract.id).or_default();
        if let Some(prior) = versions.get(&contract.major) {
            return if std::ptr::eq(*prior, contract) {
                Ok(())
            } else {
                Err(BUSY)
            };
        }
        versions.insert(contract.major, contract);
        Ok(())
    }
    pub fn create_owner(
        &self,
        id: &str,
        grants: &[&str],
        publications: &[(&str, u16)],
    ) -> KResult<Handle> {
        self.control()?;
        if !valid_owner_id(id)
            || grants.iter().any(|g| !valid_id(g))
            || publications
                .iter()
                .any(|(id, major)| !valid_id(id) || *major == 0)
        {
            return Err(BAD_ARGUMENT);
        }
        let mut s = self.state();
        if s.stopping {
            return Err(CLOSED);
        }
        if s.live_ids.contains_key(id) {
            return Err(BUSY);
        }
        if s.owners.len() >= 1024 {
            return Err(LIMIT_EXCEEDED);
        }
        let owner = handles::allocate(handles::OWNER)?;
        let id: Arc<str> = id.into();
        s.live_ids.insert(id.clone(), owner);
        s.owners.insert(
            owner,
            Owner {
                id,
                phase: Phase::Initialising,
                grants: grants.iter().map(|g| g.to_string()).collect(),
                denied_methods: HashSet::new(),
                provides: publications
                    .iter()
                    .map(|(n, m)| (n.to_string(), *m))
                    .collect(),
                emits: HashSet::new(),
                entries: 0,
                pins: 0,
                status_index: None,
            },
        );
        handles::attach(owner, &self.0);
        Ok(owner)
    }
    pub fn owner_id(&self, owner: Handle) -> Option<Arc<str>> {
        self.state().owners.get(&owner).map(|o| o.id.clone())
    }
    /// Builds an identity resolver scoped to this provider instance's admitted call.
    /// It does not retain the runtime or grant access to unrelated owner handles.
    pub fn provider_owner_lookup(
        &self,
        provider: Handle,
    ) -> impl Fn(Handle) -> Option<Arc<str>> + Send + Sync + 'static {
        let inner = Arc::downgrade(&self.0);
        move |consumer| {
            let kernel = context::provider_route(provider, consumer)?;
            if inner.as_ptr() != Arc::as_ptr(&kernel.0) {
                return None;
            }
            kernel.owner_id(consumer)
        }
    }
    /// Revoke an interface grant immediately, retiring even previously acquired leases.
    pub fn revoke(&self, owner: Handle, id: &str) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        s.owner_mut(owner)?.grants.remove(id);
        let revoke: Vec<_> = s
            .leases
            .iter()
            .filter(|(_, l)| {
                l.owner == owner
                    && s.publications
                        .get(&l.publication)
                        .is_some_and(|p| p.contract.id == id)
            })
            .map(|(&h, _)| h)
            .collect();
        for h in revoke {
            s.close_lease(h);
        }
        drop(s);
        self.reap()
    }
    pub fn set_method_grant(
        &self,
        owner: Handle,
        id: &'static str,
        ordinal: u32,
        grant: bool,
    ) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        let o = s.owner_mut(owner)?;
        if grant {
            o.denied_methods.remove(&(id, ordinal));
        } else {
            o.denied_methods.insert((id, ordinal));
        }
        Ok(())
    }
    pub fn begin_activation(&self, owner: Handle) -> KResult<()> {
        self.transition(owner, Phase::Initialising, Phase::Activating)
    }
    pub fn commit(&self, owner: Handle) -> KResult<()> {
        self.transition(owner, Phase::Activating, Phase::Active)
    }
    fn transition(&self, h: Handle, from: Phase, to: Phase) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        if s.stopping {
            return Err(CLOSED);
        }
        let o = s.owner_mut(h)?;
        if o.phase != from {
            return Err(CLOSED);
        }
        o.phase = to;
        Ok(())
    }
    /// Runs an admitted host-lane closure. Rust unwinding from the closure is translated
    /// before returning; native callbacks must still contain their own failures.
    pub fn invoke_callback(
        &self,
        owner: Handle,
        action: impl FnOnce() -> ResultCode,
    ) -> CallbackOutcome {
        let admitted = self.control().and_then(|()| {
            let mut s = self.state();
            s.owner(owner)?;
            s.pin(owner);
            Ok(())
        });
        if let Err(code) = admitted {
            return CallbackOutcome { code, detail: None };
        }
        let (result, frame) = context::scoped(self, owner, context::Callout::Callback, || {
            catch_unwind(AssertUnwindSafe(action))
        });
        self.state().unpin(owner);
        match result {
            Ok(code) => CallbackOutcome {
                code,
                detail: frame.detail,
            },
            Err(payload) => {
                // Unknown payload destructors may unwind again. Do not enter one.
                std::mem::forget(payload);
                CallbackOutcome {
                    code: EXTENSION_FAILED,
                    detail: Some("managed Rust callback panicked".into()),
                }
            }
        }
    }
    pub fn fault(&self, owner: Handle, stage: &str, message: String) {
        let mut s = self.state();
        if s.owners.contains_key(&owner) {
            s.faults.entry(owner).or_insert_with(|| Fault {
                stage: stage.into(),
                message,
            });
            s.seal(owner);
        }
    }
    pub fn fault_for(&self, owner: Handle) -> Option<Fault> {
        self.state().faults.get(&owner).cloned()
    }
    pub fn begin_stopping(&self) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        if s.stopping {
            return Err(CLOSED);
        }
        s.stopping = true;
        s.schedule.clear();
        Ok(())
    }
    /// Cut ordinary synchronous dispatch for *all* owners after the last live notification.
    /// Retain their tokens for explicit cleanup and their backing for already admitted calls.
    pub fn close_dispatch(&self) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        if !s.stopping {
            return Err(CLOSED);
        }
        s.dispatch_closed = true;
        s.schedule.clear();
        Ok(())
    }
    pub fn begin_shutdown(&self, owner: Handle) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        s.owner(owner)?;
        s.seal(owner);
        if s.owner(owner)?.pins != 0 {
            Err(BUSY)
        } else {
            Ok(())
        }
    }
    pub fn begin_retire(&self, owner: Handle) -> KResult<()> {
        self.control()?;
        {
            let mut s = self.state();
            let o = s.owner(owner)?;
            if !matches!(o.phase, Phase::Closing | Phase::Retiring) {
                return Err(CLOSED);
            }
            if o.pins != 0 {
                return Err(BUSY);
            }
            s.sweep(owner);
        }
        self.reap()?;
        let mut s = self.state();
        let pubs: Vec<_> = s
            .publications
            .iter()
            .filter(|(_, p)| p.owner == owner)
            .map(|(&h, _)| h)
            .collect();
        for h in pubs {
            s.remove_publication(h)?;
        }
        let o = s.owner_mut(owner)?;
        if o.entries != 0 || o.pins != 0 {
            return Err(BUSY);
        }
        o.phase = Phase::Retiring;
        Ok(())
    }
    pub fn finish_retire(&self, owner: Handle) -> KResult<()> {
        self.control()?;
        let mut s = self.state();
        let o = s.owner(owner)?;
        if o.phase != Phase::Retiring {
            return Err(CLOSED);
        }
        if o.entries != 0 || o.pins != 0 {
            return Err(BUSY);
        }
        let o = s.owners.remove(&owner).unwrap();
        s.live_ids.remove(&o.id);
        handles::detach(owner);
        handles::release(owner);
        Ok(())
    }
    pub fn reports(&self) -> Vec<Report> {
        self.state().reports.clone()
    }
    pub fn usage(&self, owner: Handle) -> Usage {
        let s = self.state();
        let usage = Usage {
            leases: s.leases.values().filter(|o| o.owner == owner).count(),
            publications: s.publications.values().filter(|o| o.owner == owner).count(),
            resources: s.resources.values().filter(|o| o.owner == owner).count(),
            subscriptions: s
                .subscriptions
                .values()
                .filter(|o| o.owner == owner)
                .count(),
            operations: 0,
            in_flight: s.owners.get(&owner).map_or(0, |o| o.pins),
        };
        debug_assert_eq!(
            usage.entries(),
            s.owners.get(&owner).map_or(0, |o| o.entries)
        );
        usage
    }
    pub fn disposed_resources(&self, owner: Handle) -> usize {
        self.state().disposed.get(&owner).copied().unwrap_or(0)
    }
}

fn valid_id(s: &str) -> bool {
    (3..=127).contains(&s.len())
        && s.contains('.')
        && s.split('.').all(|seg| {
            let mut b = seg.bytes();
            b.next().is_some_and(|c| c.is_ascii_lowercase())
                && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        })
}
fn valid_owner_id(s: &str) -> bool {
    (1..=127).contains(&s.len())
        && s.split(['-', '.', '_']).all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

impl Drop for Inner {
    fn drop(&mut self) {
        // A dropped Rust runtime is not evidence of safe plugin teardown. Free only process
        // bookkeeping here; the composition layer must retain code/state on unknown drain.
        let s = self.state.get_mut().unwrap_or_else(|p| p.into_inner());
        for &h in s.owners.keys() {
            handles::detach(h);
            handles::release(h);
        }
        for &h in s
            .leases
            .keys()
            .chain(s.publications.keys())
            .chain(s.resources.keys())
            .chain(s.subscriptions.keys())
        {
            handles::release(h);
        }
    }
}
