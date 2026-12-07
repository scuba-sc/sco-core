// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in component backend. The embedding host selects checked providers and controls owners,
//! lifecycle, and capability grants. The benchmark uses the same inventory route as plugins.
#![cfg(feature = "component")]

mod budget;
mod inventory;
mod lease;
mod plugin;

use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sco_contracts::Handle;
use sco_kernel::Kernel;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Error, Result, Store, Strategy};

use budget::MemoryBudget;
use inventory::Route;

pub use lease::AcquireError;
pub use plugin::{EmitLine, PluginInstance, PreparedPlugin, OUTPUT};
pub use wasmtime::{Error as GuestError, Trap};

wasmtime::component::bindgen!({
    path: "../../examples/hello-wasm/wit",
    world: "benchmark",
    with: { "game:inventory/read.container": crate::inventory::Backing },
    imports: { default: trappable },
});

const TICK: Duration = Duration::from_millis(5);
const DEADLINE_TICKS: u64 = 10;
const FUEL: u64 = 1_000_000;

/// A reusable compiler and shared store budget. The epoch clock runs independently of guest
/// code; a blocking host import is not preemptible.
#[derive(Clone)]
pub struct ComponentEngine(Arc<EngineState>);

struct EngineState {
    engine: Engine,
    stop: Option<Sender<()>>,
    clock: Option<JoinHandle<()>>,
    memory: Arc<AtomicUsize>,
}

impl ComponentEngine {
    pub fn new() -> Result<Self> {
        let mut config = Config::new();
        config.strategy(Strategy::Cranelift);
        config.consume_fuel(true).epoch_interruption(true);
        let engine = Engine::new(&config)?;
        let (stop, rx) = channel();
        let clock_engine = engine.clone();
        let clock = thread::Builder::new()
            .name("sco-wasm-epoch".into())
            .spawn(move || {
                let mut next = Instant::now() + TICK;
                while let Err(RecvTimeoutError::Timeout) =
                    rx.recv_timeout(next.saturating_duration_since(Instant::now()))
                {
                    let now = Instant::now();
                    // Catch up to the monotonic clock if the scheduler delays a wakeup.
                    while next <= now {
                        clock_engine.increment_epoch();
                        next += TICK;
                    }
                }
            })
            .map_err(Error::new)?;
        Ok(Self(Arc::new(EngineState {
            engine,
            stop: Some(stop),
            clock: Some(clock),
            memory: Arc::default(),
        })))
    }

    fn store(&self, route: Route, output: Option<plugin::Output>) -> Result<Store<State>> {
        let mut table = ResourceTable::new();
        table.set_max_capacity(64);
        let mut store = Store::new(
            &self.0.engine,
            State {
                route,
                table,
                memory: MemoryBudget::new(self.0.memory.clone()),
                output,
            },
        );
        store.limiter(|state| &mut state.memory);
        arm(&mut store)?;
        Ok(store)
    }

    /// Validate, compile and prelink the exact immutable installed bytes verified by the caller.
    /// Only the checked inventory imports are linked; there is no ambient WASI.
    pub fn prepare(&self, bytes: &[u8]) -> Result<Prepared<'_>> {
        let component = Component::from_binary(&self.0.engine, bytes)?;
        let mut linker = Linker::new(&self.0.engine);
        Benchmark::add_to_linker::<_, HasSelf<_>>(&mut linker, |data| data)?;
        let linked = BenchmarkPre::new(linker.instantiate_pre(&component)?)?;
        Ok(Prepared {
            engine: self,
            linked,
        })
    }
}

pub struct Prepared<'e> {
    engine: &'e ComponentEngine,
    linked: BenchmarkPre<State>,
}

impl Prepared<'_> {
    /// Create a store under the owner's authenticated kernel callback. The host must sweep the
    /// owner's checked leases even if instantiation or a subsequent guest entry traps.
    pub fn instantiate(&self, kernel: &Kernel, owner: Handle) -> Result<WasmPlugin> {
        let route = Route::acquire(kernel, owner).map_err(Error::new)?;
        let mut store = self.engine.store(route, None)?;
        let guest = self.linked.instantiate(&mut store)?;
        Ok(WasmPlugin {
            guest,
            store,
            _engine: self.engine.clone(),
        })
    }
}

impl Drop for EngineState {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(clock) = self.clock.take() {
            clock.join().expect("epoch clock panicked");
        }
    }
}

struct State {
    route: Route,
    table: ResourceTable,
    memory: MemoryBudget,
    output: Option<plugin::Output>,
}

fn arm(store: &mut Store<State>) -> Result<()> {
    store.set_fuel(FUEL)?;
    store.set_epoch_deadline(DEADLINE_TICKS);
    Ok(())
}

/// One owner's store. The host enters the kernel callback before invoking guest code and retires
/// a faulted owner and store. Guest result codes stay separate from engine errors and traps.
pub struct WasmPlugin {
    guest: Benchmark,
    store: Store<State>,
    // The interruption clock must outlive every store using this engine.
    _engine: ComponentEngine,
}

impl WasmPlugin {
    pub fn activate(&mut self) -> Result<Result<(), u32>> {
        arm(&mut self.store)?;
        self.guest.call_activate(&mut self.store)
    }

    pub fn batch(&mut self, iterations: u32, service: bool) -> Result<Result<u32, u32>> {
        self.arm_batch()?.call(iterations, service)
    }

    /// Prepare one metered batch separately from its invocation for scalar timing.
    pub fn arm_batch(&mut self) -> Result<ArmedBatch<'_>> {
        arm(&mut self.store)?;
        Ok(ArmedBatch(self))
    }

    /// Isolate the epoch cutoff from the earlier fuel cutoff in a fixed long guest loop.
    #[cfg(feature = "qualification")]
    pub fn probe_epoch(&mut self) -> Result<Result<u32, u32>> {
        self.store.set_fuel(u64::MAX)?;
        self.store.set_epoch_deadline(DEADLINE_TICKS);
        self.guest.call_batch(&mut self.store, u32::MAX, false)
    }

    /// Live store-local references and charged linear-memory bytes, respectively.
    pub fn live_state(&self) -> (usize, usize) {
        let state = self.store.data();
        (state.table.len(), state.memory.charged())
    }
}

/// Exclusive, single-use access to a store whose fuel and epoch deadline are set.
pub struct ArmedBatch<'a>(&'a mut WasmPlugin);

impl ArmedBatch<'_> {
    pub fn call(self, iterations: u32, service: bool) -> Result<Result<u32, u32>> {
        self.0
            .guest
            .call_batch(&mut self.0.store, iterations, service)
    }
}
