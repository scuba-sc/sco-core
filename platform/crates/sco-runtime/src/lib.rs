// SPDX-License-Identifier: GPL-3.0-only
//! Game-neutral owner lifecycle and finite host composition. The embedding host supplies
//! selected providers, contracts, the exact package graph, and native trust decisions.

mod plan;
mod report;
mod retirement;
mod session;
#[cfg(feature = "wasm")]
pub mod wasm_output;

pub use plan::PLATFORM as PLATFORM_VERSION;
pub use report::{ExtensionReport, ExtensionStatus, ProviderReport, RunReport, StatusKind};
pub use retirement::{retire_owner, PrivateState};
pub use sco_abi::{ABI_MAJOR, ABI_MINOR};
#[cfg(feature = "native")]
pub use sco_plugin_native::TARGET as NATIVE_TARGET;
pub use sco_provider_api::{BuiltinProvider, ProviderHost, PROVIDER_API_REVISION};

use sco_contracts::{Contract, Handle, VERSION_INCOMPATIBLE};
use sco_kernel::{CallbackOutcome, KResult, Kernel};
use sco_package::{Lock, Manifest, Store};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::TryLockError;
use std::time::Duration;

#[cfg(feature = "native")]
const LAB_TARGET: &str = if cfg!(target_os = "linux") {
    "linux-x86_64"
} else {
    NATIVE_TARGET
};
#[cfg(not(feature = "native"))]
const LAB_TARGET: &str = "any";

/// The embedding host supplies a boxed implementation and observed input identity. The box
/// retains a stable address from publication until confirmed retirement.
pub struct SelectedBuiltin {
    pub provider: Box<dyn BuiltinProvider>,
    pub version: &'static str,
    pub configuration: BTreeMap<String, String>,
}

/// A strict host supplies the graph it replayed against this exact profile, store and target.
/// An explicitly requested lab selection may instead derive a diagnostic activation order.
pub enum Selection<'a> {
    Replayed {
        lock: &'a Lock,
        objects: &'a BTreeMap<String, String>,
    },
    Lab(&'a BTreeMap<String, String>),
}

/// Explicit host decisions. Neither a profile nor a package pin authorizes native execution.
#[derive(Default)]
pub struct RunOptions {
    pub trusted_native: BTreeSet<String>,
    pub denied_capabilities: BTreeMap<String, BTreeSet<String>>,
    pub retire_after_ready: Vec<String>,
}

/// In-process observations for the embedding host, not plugin callbacks.
pub enum RunObservation {
    /// The first successful component instantiation in this run. Instantiation includes checked
    /// acquisitions and store construction, not compilation, prelink, or guest activation.
    FirstWasmInstantiation {
        compile_and_prelink: Duration,
        instantiate: Duration,
    },
    /// All selected owners committed and remain live; no ready event has been dispatched.
    ActivationCommitted,
    /// Ready and the first tick completed with all selected owners still live, before stopping.
    WorkloadComplete,
}

// Keep two runs from sharing native module state, and refuse all later runs after a retention.
static RUN_RETAINED: Mutex<bool> = Mutex::new(false);

/// Run one finite composition on the calling thread. `stopped` means teardown completed,
/// not that every extension activated. A retained run requires a fresh process.
///
/// # Safety
/// The host must supply a successfully replayed graph for `Selection::Replayed`, control
/// the store from verification through use, and deliberately authorize only quiescent,
/// ABI-conforming native packages in `trusted_native`. Native code has the process's
/// privileges. An OS crash, invalid pointer, or foreign unwind is not a managed outcome.
pub unsafe fn run(
    profile: &Manifest,
    host_id: &str,
    store: &Store,
    selection: Selection<'_>,
    builtins: Vec<SelectedBuiltin>,
    contracts: &[&'static Contract],
    options: &RunOptions,
) -> RunReport {
    // SAFETY: uses the same store and native admission contract as this entry point.
    unsafe {
        run_inner(
            profile, host_id, store, selection, builtins, contracts, options, None,
        )
    }
}

/// Like [`run`], with synchronous host observations on the calling thread, outside guest entries.
/// The observer must return promptly and must not panic. A refused activation never emits
/// [`RunObservation::ActivationCommitted`].
///
/// # Safety
/// The safety requirements for [`run`] apply unchanged.
#[allow(clippy::too_many_arguments)]
pub unsafe fn run_observed(
    profile: &Manifest,
    host_id: &str,
    store: &Store,
    selection: Selection<'_>,
    builtins: Vec<SelectedBuiltin>,
    contracts: &[&'static Contract],
    options: &RunOptions,
    observer: &mut dyn FnMut(RunObservation),
) -> RunReport {
    // SAFETY: uses the same store and native admission contract as this entry point.
    unsafe {
        run_inner(
            profile,
            host_id,
            store,
            selection,
            builtins,
            contracts,
            options,
            Some(observer),
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_inner(
    profile: &Manifest,
    host_id: &str,
    store: &Store,
    selection: Selection<'_>,
    builtins: Vec<SelectedBuiltin>,
    contracts: &[&'static Contract],
    options: &RunOptions,
    observer: Option<&mut dyn FnMut(RunObservation)>,
) -> RunReport {
    let mut report = RunReport::preparing(&profile.plugin.id);
    let mut retained = match RUN_RETAINED.try_lock() {
        Ok(guard) if !*guard => guard,
        Ok(_) | Err(TryLockError::Poisoned(_)) => {
            report.abort("earlier run retained or lost backing; process restart required".into());
            return report;
        }
        Err(TryLockError::WouldBlock) => {
            report.abort("another runtime run is active".into());
            return report;
        }
    };
    let plan = match plan::prepare(
        profile, host_id, store, selection, builtins, contracts, options,
    ) {
        Ok(plan) => plan,
        Err(error) => {
            report.abort(error);
            return report;
        }
    };
    // SAFETY: mapping is gated separately by exact-digest native admission at the use site.
    let report = unsafe { session::execute(plan, store, contracts, options, report, observer) };
    *retained = report.state == "retained";
    report
}

/// Stage a selected provider through the same checked publication call as a native extension.
/// The embedding host controls grants, activation, commit and eventual retirement.
///
/// # Safety
/// The provider must remain at a stable address, with its callbacks and private state alive,
/// through confirmed retirement of the owner. It must contain its own language failures.
pub unsafe fn stage_provider(
    kernel: &Kernel,
    owner: Handle,
    provider: &mut dyn BuiltinProvider,
) -> KResult<(Handle, CallbackOutcome)> {
    if !PROVIDER_API_REVISION.serves(provider.revision()) {
        return Err(VERSION_INCOMPATIBLE);
    }
    kernel.register_contract(provider.contract())?;
    let table = kernel.host_table();
    let host = ProviderHost::new(table, Arc::new(kernel.provider_owner_lookup(owner)));
    let desc = provider.descriptor(&host);
    let publish = table.interface_publish.expect("kernel publication slot");
    let mut publication = 0;
    // SAFETY: the caller retains provider and its callback context through owner retirement.
    let outcome =
        kernel.invoke_callback(owner, || unsafe { publish(owner, &desc, &mut publication) });
    Ok((publication, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sco_abi::ProviderDesc;
    use sco_contracts::{Contract, InterfaceVersion};

    struct ForeignRevision;

    // Never enters descriptor generation: the matched-source revision is incompatible.
    unsafe impl BuiltinProvider for ForeignRevision {
        fn id(&self) -> &'static str {
            "foreign"
        }

        fn contract(&self) -> &'static Contract {
            panic!("incompatible provider must be refused before reading its contract");
        }

        fn revision(&self) -> InterfaceVersion {
            InterfaceVersion::new(2, 0).unwrap()
        }

        fn descriptor(&mut self, _: &ProviderHost) -> ProviderDesc {
            panic!("incompatible provider must be refused before staging");
        }
    }

    #[test]
    fn incompatible_provider_is_refused_before_its_metadata_or_callbacks() {
        let kernel = Kernel::new();
        kernel
            .turn(|| {
                let owner = kernel.create_owner("foreign", &[], &[]).unwrap();
                kernel.begin_activation(owner).unwrap();
                // SAFETY: no callback can be staged by this incompatible provider.
                let result = unsafe { stage_provider(&kernel, owner, &mut ForeignRevision) };
                assert_eq!(result.unwrap_err(), VERSION_INCOMPATIBLE);
                // SAFETY: no extension state or provider backing has been published.
                unsafe { retire_owner(&kernel, owner, None) }.unwrap();
            })
            .unwrap();
    }
}
