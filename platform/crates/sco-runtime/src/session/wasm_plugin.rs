// SPDX-License-Identifier: GPL-3.0-only
use super::{describe, Backing, Session, Step};
use sco_contracts::{Handle, ResultCode, EXTENSION_FAILED, OK, RESULT_CODES};
use sco_kernel::Kernel;
use sco_plugin_wasm::{
    ComponentEngine, GuestError, PluginInstance, Prepared, PreparedPlugin, Trap, WasmPlugin,
};

type GuestResult = Result<Result<(), u32>, GuestError>;

pub(super) enum Linked<'a> {
    Benchmark(Prepared<'a>),
    Lifecycle(PreparedPlugin),
}

impl<'a> Linked<'a> {
    pub(super) fn new(
        engine: &'a ComponentEngine,
        bytes: &[u8],
        lifecycle: bool,
    ) -> Result<Self, GuestError> {
        if lifecycle {
            engine.prepare_plugin(bytes).map(Self::Lifecycle)
        } else {
            engine.prepare(bytes).map(Self::Benchmark)
        }
    }

    pub(super) fn instantiate(&self, kernel: &Kernel, owner: Handle) -> Result<Guest, GuestError> {
        match self {
            Self::Benchmark(linked) => linked.instantiate(kernel, owner).map(Guest::Benchmark),
            Self::Lifecycle(linked) => linked.instantiate(kernel, owner).map(Guest::Lifecycle),
        }
    }
}

pub(super) enum Guest {
    Benchmark(WasmPlugin),
    Lifecycle(PluginInstance),
}

impl Guest {
    pub(super) fn activate(&mut self, settings: &[(String, String)]) -> GuestResult {
        match self {
            Self::Benchmark(guest) => guest.activate(),
            Self::Lifecycle(guest) => guest.activate(settings),
        }
    }
}

pub(super) fn call(
    kernel: &Kernel,
    owner: Handle,
    stage: &str,
    guest: impl FnOnce() -> GuestResult,
) -> Result<(), (ResultCode, String)> {
    let mut detail = None;
    let outcome = kernel.invoke_callback(owner, || match guest() {
        Ok(Ok(())) => OK,
        Ok(Err(code)) => {
            detail = Some(format!("guest returned error {code}"));
            if code != OK && RESULT_CODES.iter().any(|(_, known)| *known == code) {
                code
            } else {
                EXTENSION_FAILED
            }
        }
        Err(error) => {
            detail = Some(match error.downcast_ref::<Trap>() {
                Some(trap) => format!("{trap:?}: {error:#}"),
                None => format!("{error:#}"),
            });
            EXTENSION_FAILED
        }
    });
    if outcome.code == OK {
        Ok(())
    } else {
        Err((
            outcome.code,
            detail.unwrap_or_else(|| describe(stage, &outcome)),
        ))
    }
}

impl Session {
    pub(super) fn ready_wasm(&mut self) -> Step {
        let kernel = self.kernel.clone();
        for index in 0..self.instances.len() {
            let instance = &mut self.instances[index];
            if !instance.committed {
                continue;
            }
            let Some(Backing::Wasm {
                guest: Some(guest), ..
            }) = &mut instance.backing
            else {
                continue;
            };
            let Guest::Lifecycle(guest) = &mut ***guest else {
                continue;
            };
            let row = instance.row.expect("component extension row");
            match call(&kernel, instance.owner, "ready", || guest.ready()) {
                Ok(()) => self
                    .report
                    .phase_trace
                    .push(format!("ready:{}", instance.id)),
                // Retire this fault and any required dependants before entering the next peer.
                Err((code, detail)) => {
                    self.report.extensions[row].fail("failed", "ready", code, &detail);
                    kernel.fault(instance.owner, "ready", detail);
                    self.close_group(index, true)?;
                }
            }
            // Checked dispatch can also fault a provider during this guest entry. Retire
            // its required consumers before advancing, after preserving this guest's result.
            self.reconcile_faults()?;
        }
        Ok(())
    }
}
