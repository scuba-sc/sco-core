// SPDX-License-Identifier: GPL-3.0-only
//! One slot allocator for the entire process, including distinct kernels and restarted hosts.
use super::*;
use std::sync::LazyLock;

pub(super) const OWNER: u8 = 1;
pub(super) const LEASE: u8 = 2;
pub(super) const PUBLICATION: u8 = 3;
pub(super) const RESOURCE: u8 = 4;
pub(super) const SUBSCRIPTION: u8 = 5;
const LAST_GENERATION: u32 = 0xff_ffff;

#[derive(Default)]
struct Pool {
    slots: Vec<(u32, u8)>,
    free: Vec<u32>,
}

impl Pool {
    fn take(&mut self, kind: u8) -> KResult<Handle> {
        let index = if let Some(slot) = self.free.pop() {
            slot
        } else {
            let slot = u32::try_from(self.slots.len() + 1).map_err(|_| LIMIT_EXCEEDED)?;
            self.slots.try_reserve(1).map_err(|_| LIMIT_EXCEEDED)?;
            self.slots.push((0, 0));
            slot
        };
        let slot = &mut self.slots[index as usize - 1];
        slot.0 += 1;
        slot.1 = kind;
        Ok((u64::from(kind) << 56) | (u64::from(slot.0) << 32) | u64::from(index))
    }

    fn put(&mut self, handle: Handle) {
        let index = handle as u32;
        let slot = &mut self.slots[index as usize - 1];
        debug_assert_eq!(slot.1, (handle >> 56) as u8);
        debug_assert_eq!(slot.0, (handle >> 32) as u32 & LAST_GENERATION);
        slot.1 = 0;
        if slot.0 < LAST_GENERATION {
            self.free.push(index);
        }
    }
}

static POOL: LazyLock<Mutex<Pool>> = LazyLock::new(Mutex::default);

pub(super) fn allocate(kind: u8) -> KResult<Handle> {
    POOL.lock().unwrap().take(kind)
}

pub(super) fn release(handle: Handle) {
    POOL.lock().unwrap().put(handle);
}

type Routes = HashMap<Handle, Weak<Inner>>;
static ROUTES: LazyLock<Mutex<Routes>> = LazyLock::new(Mutex::default);
pub(super) fn attach(owner: Handle, runtime: &Arc<Inner>) {
    ROUTES
        .lock()
        .unwrap()
        .insert(owner, Arc::downgrade(runtime));
}
pub(super) fn detach(owner: Handle) {
    ROUTES.lock().unwrap().remove(&owner);
}
pub(super) fn route(owner: Handle) -> KResult<Kernel> {
    if context::has_frame() {
        return context::route(owner).ok_or(RETIRED);
    }
    ROUTES
        .lock()
        .unwrap()
        .get(&owner)
        .and_then(Weak::upgrade)
        .map(Kernel)
        .ok_or(RETIRED)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slot_reuse_changes_generation_and_exhaustion_burns_slot() {
        let mut pool = Pool::default();
        let first = pool.take(OWNER).unwrap();
        pool.put(first);
        let next = pool.take(OWNER).unwrap();
        assert_eq!(first as u32, next as u32);
        assert_ne!(first, next);
        pool.put(next);
        pool.slots[0].0 = LAST_GENERATION - 1;
        let last = pool.take(OWNER).unwrap();
        pool.put(last);
        assert_ne!(pool.take(OWNER).unwrap() as u32, first as u32);
    }
}
