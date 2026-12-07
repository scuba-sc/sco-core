// SPDX-License-Identifier: GPL-3.0-only
use super::plan::{Binding, Plan, Source};
#[cfg(feature = "native")]
use super::PrivateState;
use super::{
    retire_owner, stage_provider, ProviderReport, RunObservation, RunOptions, RunReport,
    SelectedBuiltin,
};
use sco_abi::{REPORT_ERROR, REPORT_WARN};
use sco_contracts::{
    runtime_event, Contract, Handle, ResultCode, CAPABILITY_MISSING, EXTENSION_FAILED, OK,
};
#[cfg(feature = "native")]
use sco_contracts::{PERMISSION_DENIED, VERSION_INCOMPATIBLE};
use sco_kernel::{CallbackOutcome, Kernel};
#[cfg(feature = "native")]
use sco_package::interface_matches;
use sco_package::{Manifest, Store};
#[cfg(feature = "native")]
use sco_plugin_native::{Candidate, NativeLibrary};
use sco_provider_api::BuiltinProvider;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "native")]
use std::ffi::c_void;
use std::mem::ManuallyDrop;

#[cfg(feature = "native")]
mod native;
#[cfg(feature = "wasm")]
mod wasm;
#[cfg(feature = "wasm")]
mod wasm_plugin;

#[cfg(feature = "native")]
type Issue = (ResultCode, String);

type Step<T = ()> = Result<T, String>;

enum Backing {
    Builtin(ManuallyDrop<Box<dyn BuiltinProvider>>),
    #[cfg(feature = "native")]
    Native {
        module: NativeLibrary,
        state: *mut c_void,
        candidate: Box<Candidate>,
    },
    #[cfg(feature = "wasm")]
    Wasm {
        object: Box<sco_package::Installed>,
        guest: Option<ManuallyDrop<Box<wasm_plugin::Guest>>>,
    },
}

impl Backing {
    fn manifest(&self) -> Option<&Manifest> {
        match self {
            Self::Builtin(_) => None,
            #[cfg(feature = "native")]
            Self::Native { candidate, .. } => Some(candidate.manifest()),
            #[cfg(feature = "wasm")]
            Self::Wasm { object, .. } => Some(&object.manifest),
        }
    }
}

struct Instance {
    id: String,
    owner: Handle,
    backing: Option<Backing>,
    row: Option<usize>,
    #[cfg(feature = "native")]
    initialised: bool,
    committed: bool,
}

struct Session {
    kernel: Kernel,
    bindings: BTreeMap<String, Binding>,
    instances: Vec<Instance>,
    report: RunReport,
}

pub(crate) unsafe fn execute(
    mut plan: Plan<'_>,
    store: &Store,
    contracts: &[&'static Contract],
    options: &RunOptions,
    mut report: RunReport,
    mut observer: Option<&mut dyn FnMut(RunObservation)>,
) -> RunReport {
    #[cfg(not(feature = "native"))]
    let _ = store;
    let kernel = Kernel::new();
    for (id, binding) in &plan.bindings {
        let config = match plan
            .nodes
            .get_mut(&binding.provider)
            .expect("bound provider")
        {
            Source::Builtin(builtin) => std::mem::take(&mut builtin.configuration),
            #[cfg(feature = "native")]
            Source::Native(_) => BTreeMap::new(),
            #[cfg(feature = "wasm")]
            Source::Wasm(_) => unreachable!("a component is not a provider in this world"),
        };
        report.providers.push(ProviderReport {
            id: binding.provider.clone(),
            interface: id.clone(),
            major: binding.major,
            minor: binding.minor,
            owner: None,
            state: "selected".into(),
            configuration: config,
        });
    }
    let mut session = Session {
        kernel: kernel.clone(),
        bindings: plan.bindings,
        instances: Vec::new(),
        report,
    };
    #[cfg(feature = "wasm")]
    let mut engine = None;
    #[cfg(feature = "wasm")]
    let mut first_wasm = None;
    let result = (|| -> Step {
        turn(&kernel, || {
            for contract in contracts {
                host_result("register contract", kernel.register_contract(contract))?;
            }
            Ok(())
        })?;
        session.report.transition("starting");
        for id in plan.order.as_ref() {
            let source = plan.nodes.remove(id).expect("ordered selected node");
            turn(&kernel, || {
                match source {
                    Source::Builtin(builtin) => session.start_builtin(id, builtin)?,
                    // SAFETY: `run` requires host control of the store; start_native checks
                    // authorization for the selected digest again before any native code runs.
                    #[cfg(feature = "native")]
                    Source::Native(candidate) => unsafe {
                        session.start_native(id, candidate, store, options)?;
                    },
                    #[cfg(feature = "wasm")]
                    Source::Wasm(object) => {
                        session.start_wasm(
                            id,
                            object,
                            options,
                            &mut engine,
                            plan.wasm_settings.get(id).map_or(&[], Vec::as_slice),
                            observer.is_some() && first_wasm.is_none(),
                            &mut first_wasm,
                        )?;
                    }
                }
                session.reconcile_faults()
            })?;
        }
        session.report.transition("running");
        if let Some(observe) = observer.as_mut() {
            #[cfg(feature = "wasm")]
            if let Some(phases) = first_wasm {
                observe(phases);
            }
            if session.all_committed(plan.order.as_ref().len()) {
                observe(RunObservation::ActivationCommitted);
                session
                    .report
                    .phase_trace
                    .push("observe:activation-committed".into());
            }
        }
        turn(&kernel, || session.event(runtime_event::READY.id, &[]))?;
        #[cfg(feature = "wasm")]
        turn(&kernel, || session.ready_wasm())?;
        for id in &options.retire_after_ready {
            if let Some(i) = session.live_index(id) {
                turn(&kernel, || session.close_group(i, false))?;
            } else {
                session
                    .report
                    .diagnostics
                    .push(format!("cannot withdraw inactive provider {id}"));
            }
        }
        // The first deterministic tick has an interval of zero nanoseconds.
        turn(&kernel, || {
            session.event(runtime_event::TICK.id, &0_u64.to_le_bytes())
        })?;
        if let Some(observe) = observer.as_mut() {
            if session.all_committed(plan.order.as_ref().len()) {
                observe(RunObservation::WorkloadComplete);
                session
                    .report
                    .phase_trace
                    .push("observe:workload-complete".into());
            }
        }
        turn(&kernel, || {
            host_result("begin stopping", kernel.begin_stopping())?;
            session.report.transition("stopping");
            session.event(runtime_event::STOPPING.id, &[])
        })?;
        for i in (0..session.instances.len()).rev() {
            if session.instances[i].backing.is_some() {
                turn(&kernel, || session.close(i, true))?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => session.report.transition("stopped"),
        Err(reason) => {
            session.report.diagnostics.push(reason);
            if session
                .instances
                .iter()
                .any(|instance| instance.backing.is_some())
                || session
                    .report
                    .extensions
                    .iter()
                    .any(|r| r.retirement == "retained")
            {
                // Close admission without retrying private cleanup or releasing uncertain
                // backing. Leave the registry alive for calls already admitted on workers.
                for i in (0..session.instances.len()).rev() {
                    let instance = &session.instances[i];
                    if instance.backing.is_none() {
                        continue;
                    }
                    let (code, reason) = match kernel.turn(|| kernel.begin_shutdown(instance.owner))
                    {
                        Ok(Ok(())) => (
                            EXTENSION_FAILED,
                            "admission closed; reachable backing retained",
                        ),
                        Ok(Err(code)) | Err(code) => {
                            (code, "closure/drain not confirmed; backing retained")
                        }
                    };
                    session.retain(i, "drain", code, reason);
                }
                session.report.transition("retained");
                std::mem::forget(kernel.clone());
            } else {
                session.report.transition("failed");
            }
        }
    }
    session.collect_reports();
    session.report
}

fn turn<T>(kernel: &Kernel, f: impl FnOnce() -> Step<T>) -> Step<T> {
    kernel
        .turn(f)
        .map_err(|code| format!("host turn refused: {code}"))?
}

fn host_result<T>(stage: &str, result: Result<T, ResultCode>) -> Step<T> {
    result.map_err(|code| format!("{stage}: kernel returned {code}"))
}

fn describe(stage: &str, outcome: &CallbackOutcome) -> String {
    match &outcome.detail {
        Some(detail) => format!("{stage} returned {}: {detail}", outcome.code),
        None => format!("{stage} returned {}", outcome.code),
    }
}

impl Session {
    // Both loaders admit requested interfaces against the exact live publication and grant.
    #[cfg(feature = "native")]
    fn binding(
        &self,
        options: &RunOptions,
        m: &Manifest,
        id: &str,
        range: &str,
    ) -> Result<(), Issue> {
        let Some(selected) = self.bindings.get(id) else {
            return Err((
                CAPABILITY_MISSING,
                format!("{id} {range}: no selected provider"),
            ));
        };
        if !interface_matches(range, selected.major, selected.minor) {
            return Err((
                VERSION_INCOMPATIBLE,
                format!(
                    "{id} {range}: selected {} {}.{}",
                    selected.provider, selected.major, selected.minor
                ),
            ));
        }
        self.kernel
            .check_binding(id, selected.major, selected.minor)
            .map_err(|code| {
                (
                    code,
                    format!(
                        "{id} {range}: live binding unavailable; selected {} {}.{}",
                        selected.provider, selected.major, selected.minor
                    ),
                )
            })?;
        if !m.permissions.capabilities.iter().any(|cap| cap == id)
            || options
                .denied_capabilities
                .get(&m.plugin.id)
                .is_some_and(|denied| denied.contains(id))
        {
            return Err((
                PERMISSION_DENIED,
                format!(
                    "{id} {range}: available from {}, permission denied for {}",
                    selected.provider, m.plugin.id
                ),
            ));
        }
        Ok(())
    }

    #[cfg(feature = "native")]
    fn required(&self, options: &RunOptions, m: &Manifest) -> Result<(), Issue> {
        for (id, range) in &m.requires {
            self.binding(options, m, id, range)?;
        }
        for id in m.dependencies.keys() {
            if self.live_index(id).is_none() {
                return Err((
                    CAPABILITY_MISSING,
                    format!("required extension {id} is not active"),
                ));
            }
        }
        Ok(())
    }

    fn all_committed(&self, selected: usize) -> bool {
        self.instances.len() == selected
            && self
                .instances
                .iter()
                .all(|i| i.committed && i.backing.is_some())
    }
    fn live_index(&self, id: &str) -> Option<usize> {
        self.instances
            .iter()
            .position(|i| i.id == id && i.committed && i.backing.is_some())
    }

    fn select_publications(&self, id: &str) -> Vec<(&str, u16)> {
        self.bindings
            .iter()
            .filter(|(_, b)| b.provider == id)
            .map(|(key, b)| (key.as_str(), b.major))
            .collect()
    }

    fn provider_state(&mut self, id: &str, owner: Option<Handle>, state: &str) {
        for row in self.report.providers.iter_mut().filter(|row| row.id == id) {
            row.owner = owner;
            row.state = state.into();
        }
    }

    fn start_builtin(&mut self, id: &str, builtin: SelectedBuiltin) -> Step {
        let k = self.kernel.clone();
        let publications = self.select_publications(id);
        let owner = host_result(
            "create built-in owner",
            k.create_owner(id, &[], &publications),
        )?;
        let i = self.instances.len();
        self.instances.push(Instance {
            id: id.into(),
            owner,
            row: None,
            #[cfg(feature = "native")]
            initialised: false,
            committed: false,
            backing: Some(Backing::Builtin(ManuallyDrop::new(builtin.provider))),
        });
        let staged = (|| -> Step {
            host_result("begin built-in activation", k.begin_activation(owner))?;
            let Some(Backing::Builtin(provider)) = self.instances[i].backing.as_mut() else {
                unreachable!("built-in backing set before staging")
            };
            // SAFETY: this box remains pinned from staging until proven owner retirement.
            let (publication, outcome) = host_result("stage built-in", unsafe {
                stage_provider(&k, owner, provider.as_mut())
            })?;
            if outcome.code != OK || publication == 0 {
                return Err(describe("built-in interface_publish", &outcome));
            }
            host_result("commit built-in", k.commit(owner))?;
            self.verify_publications(id).map_err(|(_, reason)| reason)
        })();
        match staged {
            Ok(()) => {
                self.instances[i].committed = true;
                self.provider_state(id, Some(owner), "available");
                self.report.phase_trace.push(format!("activate:{id}"));
            }
            Err(reason) => {
                self.report.diagnostics.push(format!("{id}: {reason}"));
                k.fault(owner, "publish", reason);
                self.close(i, false)?;
            }
        }
        Ok(())
    }

    fn verify_publications(&self, id: &str) -> Result<(), (ResultCode, String)> {
        for (name, b) in self.bindings.iter().filter(|(_, b)| b.provider == id) {
            self.kernel
                .check_binding(name, b.major, b.minor)
                .map_err(|code| {
                    (
                        code,
                        format!(
                            "{id}: selected publication {name} {}.{} is not live ({code})",
                            b.major, b.minor
                        ),
                    )
                })?;
        }
        Ok(())
    }

    fn event(&mut self, name: &str, payload: &[u8]) -> Step {
        host_result(name, self.kernel.emit_host(name, payload))?;
        host_result("drain event snapshot", self.kernel.drain())?;
        self.report.phase_trace.push(name.into());
        if name == runtime_event::STOPPING.id {
            // Cut dispatch for every owner after the final notification and before any
            // destructor, keeping tokens usable for reverse-order cleanup.
            host_result("close synchronous dispatch", self.kernel.close_dispatch())?;
            self.report.transition("closing");
        }
        self.reconcile_faults()
    }

    fn reconcile_faults(&mut self) -> Step {
        let mut faulted = Vec::new();
        let mut retention = None;
        for i in 0..self.instances.len() {
            let instance = &self.instances[i];
            if instance.backing.is_none() {
                continue;
            }
            let Some(fault) = self.kernel.fault_for(instance.owner) else {
                continue;
            };
            if let Some(row) = instance.row {
                self.report.extensions[row].fail(
                    "failed",
                    &fault.stage,
                    EXTENSION_FAILED,
                    &fault.message,
                );
            }
            if fault.stage == "dispose" && retention.is_none() {
                retention = Some(format!(
                    "{}: resource disposition not proven: {}",
                    instance.id, fault.message
                ));
            }
            faulted.push(i);
        }
        // Attribute all first faults before retirement of a provider adds dependency-loss
        // diagnostics to another owner already faulted in the same event snapshot.
        if let Some(reason) = retention {
            return Err(reason);
        }
        for i in faulted {
            if self.instances[i].backing.is_some() {
                self.close_group(i, true)?;
            }
        }
        Ok(())
    }

    /// Stop transitive required consumers first. Optional consumers keep the same (now stale)
    /// lease; the kernel, not a replacement provider, refuses their next call.
    fn close_group(&mut self, target: usize, faulted: bool) -> Step {
        let mut closing = BTreeSet::from([self.instances[target].id.clone()]);
        let mut affected = Vec::new();
        for i in target + 1..self.instances.len() {
            let instance = &self.instances[i];
            if let Some(manifest) = instance.backing.as_ref().and_then(Backing::manifest) {
                let loses = |name: &str| {
                    self.bindings
                        .get(name)
                        .is_some_and(|b| closing.contains(&b.provider))
                };
                let lost = manifest
                    .dependencies
                    .keys()
                    .find(|name| closing.contains(*name))
                    .or_else(|| manifest.requires.keys().find(|name| loses(name)));
                if let Some(lost) = lost {
                    affected.push((i, format!("required binding/dependency {lost} is closing")));
                    closing.insert(instance.id.clone());
                } else if let Some(row) = instance.row {
                    for name in manifest.optional.keys().filter(|name| loses(name)) {
                        let r = &mut self.report.extensions[row];
                        r.degraded = true;
                        r.diagnostics.push(format!(
                            "{}: optional binding {name} is closing",
                            instance.id
                        ));
                    }
                }
            }
        }
        for (i, reason) in affected.into_iter().rev() {
            let instance = &self.instances[i];
            if let Some(row) = instance.row {
                self.report.extensions[row].fail("failed", "bindings", CAPABILITY_MISSING, &reason);
            }
            self.kernel.fault(instance.owner, "bindings", reason);
            self.close(i, false)?;
        }
        self.close(target, !faulted)
    }

    fn close(&mut self, i: usize, normal: bool) -> Step {
        let instance = &self.instances[i];
        let (owner, row) = (instance.owner, instance.row);
        #[cfg(not(feature = "native"))]
        let private = {
            let _ = normal;
            None
        };
        #[cfg(feature = "native")]
        let private = match &instance.backing {
            Some(Backing::Native { module, state, .. }) if instance.initialised => {
                let desc = module.descriptor();
                Some(PrivateState {
                    state: *state,
                    retire: desc.retire,
                    deactivate: (normal && instance.committed).then_some(desc.deactivate),
                })
            }
            _ => None,
        };
        // SAFETY: this state belongs to the same successfully initialised owner. The backing
        // remains pinned until the entire owner retirement protocol succeeds.
        if let Err((stage, code, reason)) = unsafe { retire_owner(&self.kernel, owner, private) } {
            let error = format!("{}: {stage}: {reason} (result {code})", instance.id);
            if let Some(row) = row {
                let r = &mut self.report.extensions[row];
                if r.result == OK {
                    if let Some(fault) = self.kernel.fault_for(owner) {
                        r.fail("failed", &fault.stage, EXTENSION_FAILED, &fault.message);
                    }
                }
            }
            self.retain(i, stage, code, &reason);
            return Err(error);
        }
        match self.instances[i]
            .backing
            .take()
            .expect("live instance has backing")
        {
            Backing::Builtin(provider) => drop(ManuallyDrop::into_inner(provider)),
            #[cfg(feature = "native")]
            Backing::Native { module, .. } => {
                // SAFETY: drain, resource and private lifecycle cleanup have all succeeded.
                if let Err(error) = unsafe { module.unload() } {
                    let reason = format!("DLL reference release failed: {error}");
                    self.retain(i, "unload", EXTENSION_FAILED, &reason);
                    return Err(reason);
                }
                self.report.extensions[row.expect("native extension row")].unloaded = true;
            }
            #[cfg(feature = "wasm")]
            Backing::Wasm { guest, .. } => {
                if let Some(guest) = guest {
                    drop(ManuallyDrop::into_inner(guest));
                    self.report.extensions[row.expect("component extension row")].unloaded = true;
                }
            }
        }
        self.snapshot_usage(i);
        let faulted = self.kernel.fault_for(owner).is_some();
        let state = if let Some(row) = row {
            let r = &mut self.report.extensions[row];
            r.retirement = "retired".into();
            if r.result == OK {
                r.state = "retired".into();
                r.stage = "retire".into();
            }
            r.state.as_str()
        } else if faulted {
            "failed"
        } else {
            "retired"
        };
        let state = state.to_owned();
        let id = self.instances[i].id.clone();
        self.provider_state(&id, Some(owner), &state);
        self.report.phase_trace.push(format!("retire:{id}"));
        Ok(())
    }

    fn snapshot_usage(&mut self, i: usize) {
        let instance = &self.instances[i];
        if let Some(row) = instance.row {
            let usage = self.kernel.usage(instance.owner);
            let r = &mut self.report.extensions[row];
            r.resources_disposed = self.kernel.disposed_resources(instance.owner);
            r.in_flight = usage.in_flight;
            r.remaining_entries = usage.leases
                + usage.publications
                + usage.resources
                + usage.subscriptions
                + usage.operations;
        }
    }

    fn retain(&mut self, i: usize, stage: &str, code: ResultCode, reason: &str) {
        self.snapshot_usage(i);
        let instance = &self.instances[i];
        if let Some(row) = instance.row {
            let r = &mut self.report.extensions[row];
            r.fail("failed", stage, code, reason);
            r.retirement = "retained".into();
        }
        let id = instance.id.clone();
        let owner = instance.owner;
        self.provider_state(&id, Some(owner), "retained");
        self.report.diagnostics.push(format!("{id}: {reason}"));
    }

    fn collect_reports(&mut self) {
        let rows: BTreeMap<_, _> = self
            .instances
            .iter()
            .filter_map(|i| i.row.map(|r| (i.owner, r)))
            .collect();
        for message in self.kernel.reports() {
            if let Some(&index) = rows.get(&message.owner) {
                self.report.extensions[index].record(message.kind, message.text);
            } else if matches!(message.kind, REPORT_WARN | REPORT_ERROR) {
                self.report
                    .diagnostics
                    .push(format!("{}: {}", message.id, message.text));
            }
        }
        for ext in &self.report.extensions {
            self.report
                .diagnostics
                .extend(ext.diagnostics.iter().cloned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExtensionReport, ExtensionStatus, StatusKind};
    use sco_abi::{Bytes, REPORT_DEGRADED, REPORT_INFO, REPORT_STATUS};

    #[test]
    fn terminal_report_keeps_latest_status_for_the_exact_owner() {
        let kernel = Kernel::new();
        let mut session = Session {
            kernel: kernel.clone(),
            bindings: BTreeMap::new(),
            instances: Vec::new(),
            report: RunReport::preparing("status-probe"),
        };
        kernel
            .turn(|| {
                let report = kernel.host_table().report.unwrap();
                let submit = |owner, kind, text: &[u8]| {
                    // SAFETY: the owner and the borrowed report bytes live through this HOST turn.
                    assert_eq!(unsafe { report(owner, kind, &Bytes::new(text)) }, OK);
                };
                for (id, statuses) in [
                    (
                        "subject",
                        &[
                            (REPORT_STATUS, b"start".as_slice()),
                            (REPORT_DEGRADED, b"busy"),
                            (REPORT_STATUS, b""),
                        ][..],
                    ),
                    ("other", &[(REPORT_DEGRADED, b"other owner".as_slice())][..]),
                    ("subject", &[][..]),
                ] {
                    let owner = kernel.create_owner(id, &[], &[]).unwrap();
                    for &(kind, text) in statuses {
                        submit(owner, kind, text);
                    }
                    submit(owner, REPORT_INFO, b"misleading status");
                    // SAFETY: no extension resources or private callbacks were registered.
                    unsafe { retire_owner(&kernel, owner, None) }.unwrap();
                    let row = session.report.extensions.len();
                    let mut extension = ExtensionReport::selected(id, "1.0.0", "", false);
                    extension.owner = Some(owner);
                    session.report.extensions.push(extension);
                    session.instances.push(Instance {
                        id: id.into(),
                        owner,
                        backing: None,
                        row: Some(row),
                        #[cfg(feature = "native")]
                        initialised: false,
                        committed: false,
                    });
                }
            })
            .unwrap();

        session.collect_reports();
        let rows = &session.report.extensions;
        assert_eq!(
            rows[0].status,
            Some(ExtensionStatus {
                kind: StatusKind::Status,
                text: String::new(),
            })
        );
        assert_eq!(
            rows[1].status,
            Some(ExtensionStatus {
                kind: StatusKind::Degraded,
                text: "other owner".into(),
            })
        );
        assert!(!rows[1].degraded, "author text is not binding degradation");
        assert_eq!(
            rows[2].status, None,
            "new owner generation must not inherit status"
        );
        assert!(rows
            .iter()
            .all(|row| row.observations == ["misleading status"]));
    }
}
