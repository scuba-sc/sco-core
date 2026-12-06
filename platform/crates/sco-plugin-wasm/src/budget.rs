// SPDX-License-Identifier: GPL-3.0-only
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use wasmtime::{Error, ResourceLimiter, Result};

const OWNER_LIMIT: usize = 64 << 20;
const TOTAL_LIMIT: usize = 256 << 20;

/// Sum linear-memory charges in one store and across this engine's stores. Charges do not
/// measure working set, executable pages or host allocations.
pub(super) struct MemoryBudget {
    total: Arc<AtomicUsize>,
    charged: usize,
}

impl MemoryBudget {
    pub fn new(total: Arc<AtomicUsize>) -> Self {
        Self { total, charged: 0 }
    }
    pub fn charged(&self) -> usize {
        self.charged
    }
}

impl ResourceLimiter for MemoryBudget {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool> {
        let growth = desired - current;
        if maximum.is_some_and(|max| desired > max) || growth > OWNER_LIMIT - self.charged {
            return Ok(false);
        }
        let reserved = self
            .total
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(growth).filter(|&next| next <= TOTAL_LIMIT)
            })
            .is_ok();
        if reserved {
            self.charged += growth;
        }
        Ok(reserved)
    }
    fn memory_grow_failed(&mut self, error: Error) -> Result<()> {
        // Wasmtime can report a failure *without* a corresponding memory_growing. Never refund
        // a previous successful grow based on that notification. Fail the outer guest entry;
        // dropping its store returns every remaining charge, including an allocator refusal.
        Err(error.context("linear memory growth failed; retire this store"))
    }
    fn table_growing(&mut self, _: usize, desired: usize, maximum: Option<usize>) -> Result<bool> {
        Ok(desired <= 4096 && maximum.is_none_or(|max| desired <= max))
    }
    fn instances(&self) -> usize {
        8
    }
    fn memories(&self) -> usize {
        4
    }
    fn tables(&self) -> usize {
        4
    }
}

impl Drop for MemoryBudget {
    fn drop(&mut self) {
        self.total.fetch_sub(self.charged, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmtime::{Config, Engine, Memory, MemoryType, Store};

    fn limited_store(engine: &Engine, total: &Arc<AtomicUsize>) -> Store<MemoryBudget> {
        let mut store = Store::new(engine, MemoryBudget::new(total.clone()));
        store.limiter(|budget| budget);
        store
    }

    #[test]
    fn owner_and_shared_ceiling_apply_to_real_memories_and_drop_returns_capacity() -> Result<()> {
        let engine = Engine::default();
        let total = Arc::default();
        let mut stores: Vec<_> = (0..4).map(|_| limited_store(&engine, &total)).collect();
        for s in &mut stores {
            let a = Memory::new(&mut *s, MemoryType::new(512, Some(2048))?)?;
            let _b = Memory::new(&mut *s, MemoryType::new(512, Some(2048))?)?;
            assert!(a.grow(&mut *s, 1).is_err());
            assert_eq!(a.size(&*s), 512);
        }
        let mut fifth = limited_store(&engine, &total);
        assert!(Memory::new(&mut fifth, MemoryType::new(1, None)?).is_err());
        assert_eq!(total.load(Ordering::Relaxed), TOTAL_LIMIT);
        drop(stores.pop());
        let m = Memory::new(&mut fifth, MemoryType::new(1, None)?)?;
        assert_eq!(m.size(&fifth), 1);
        drop((stores, fifth));
        assert_eq!(total.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[test]
    fn failed_grows_preserve_charges_until_faulted_store_drops() -> Result<()> {
        const CHUNK: usize = 64 << 10;
        let mut config = Config::new();
        config
            .wasm_custom_page_sizes(true)
            .memory_reservation((2 * CHUNK) as u64)
            .memory_guard_size(0)
            .memory_may_move(false);
        let engine = Engine::new(&config)?;
        let ty = MemoryType::builder()
            .min(CHUNK as u64)
            .page_size_log2(0)
            .build()?;
        let total = Arc::default();
        let mut healthy = limited_store(&engine, &total);
        let healthy_memory = Memory::new(&mut healthy, ty.clone())?;

        // A 32-bit byte-page memory reports an unrepresentable growth without admission.
        // The other request is charged, then fails because the mapping cannot move.
        for (delta, charged) in [(u64::from(u32::MAX), 2 * CHUNK), (CHUNK as u64, 3 * CHUNK)] {
            let mut faulted = limited_store(&engine, &total);
            let memory = Memory::new(&mut faulted, ty.clone())?;
            assert_eq!(memory.grow(&mut faulted, CHUNK as u64)?, CHUNK as u64);
            let error = memory.grow(&mut faulted, delta).unwrap_err();
            assert_eq!(
                error.downcast_ref::<&'static str>(),
                Some(&"linear memory growth failed; retire this store")
            );
            assert_eq!(memory.data_size(&faulted), 2 * CHUNK);
            assert_eq!(faulted.data().charged(), charged);
            assert_eq!(total.load(Ordering::Relaxed), charged + CHUNK);

            drop(faulted);
            assert_eq!(healthy_memory.data_size(&healthy), CHUNK);
            assert_eq!(healthy.data().charged(), CHUNK);
            assert_eq!(total.load(Ordering::Relaxed), CHUNK);
        }

        assert_eq!(
            healthy_memory.grow(&mut healthy, CHUNK as u64)?,
            CHUNK as u64
        );
        assert_eq!(total.load(Ordering::Relaxed), 2 * CHUNK);
        drop(healthy);
        assert_eq!(total.load(Ordering::Relaxed), 0);
        Ok(())
    }
}
