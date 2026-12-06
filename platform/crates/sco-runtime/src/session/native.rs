// SPDX-License-Identifier: GPL-3.0-only
use super::{describe, Backing, Instance, Session, Step};
use crate::{ExtensionReport, RunOptions, PLATFORM_VERSION};
use sco_contracts::{
    CAPABILITY_MISSING, EXTENSION_FAILED, OK, PERMISSION_DENIED, VERSION_INCOMPATIBLE,
};
use sco_kernel::CallbackOutcome;
use sco_package::{interface_matches, Manifest, Store};
use sco_plugin_native::{Candidate, LoadError};
use std::ptr;

type Issue = (sco_contracts::ResultCode, String);

impl Session {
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

    fn bootstrap_failure(&mut self, row: usize, id: &str, error: LoadError) -> Step {
        let r = &mut self.report.extensions[row];
        r.loaded_path = error.loaded_path;
        r.entry_sha256 = error.entry_sha256;
        r.unloaded = error.unloaded;
        let state = match error.stage {
            "load" | "query" => "failed",
            _ => "refused",
        };
        r.fail(state, error.stage, error.result, &error.diagnostic);
        if error.retained {
            r.retirement = "retained".into();
            self.provider_state(id, None, "retained");
            return Err(format!(
                "{id}: native bootstrap could not establish quiescence"
            ));
        }
        self.provider_state(id, None, state);
        Ok(())
    }

    pub(super) unsafe fn start_native(
        &mut self,
        id: &str,
        candidate: Box<Candidate>,
        store: &Store,
        options: &RunOptions,
    ) -> Step {
        let k = self.kernel.clone();
        let m = candidate.manifest();
        let trust = options
            .trusted_native
            .get(candidate.digest())
            .map(String::as_str);
        let row = self.report.extensions.len();
        self.report.extensions.push(ExtensionReport::selected(
            id,
            &m.plugin.version,
            candidate.digest(),
            trust.is_some(),
        ));
        let admission = match candidate.admit(id, PLATFORM_VERSION, PLATFORM_VERSION) {
            Ok(admission) => admission,
            Err(error) => return self.bootstrap_failure(row, id, error),
        };
        if trust.is_none() {
            self.report.extensions[row].fail(
                "refused",
                "trust",
                PERMISSION_DENIED,
                "host did not authorize this exact digest for native execution",
            );
            self.provider_state(id, None, "refused");
            return Ok(());
        }
        if let Err((code, reason)) = self.required(options, m) {
            self.report.extensions[row].fail("refused", "bindings", code, &reason);
            self.provider_state(id, None, "refused");
            return Ok(());
        }
        let mut grants: Vec<&str> = m.requires.keys().map(String::as_str).collect();
        for (name, range) in &m.optional {
            match self.binding(options, m, name, range) {
                Ok(()) => grants.push(name),
                Err((code, reason)) => self.report.extensions[row]
                    .diagnostics
                    .push(format!("{id}: optional binding: {reason} (result {code})")),
            }
        }
        let has_optional_gap = grants.len() != m.requires.len() + m.optional.len();
        let host_table = k.host_table();
        // SAFETY: the exact selected digest was explicitly authorized. The loader rechecks
        // the whole installed object with a write-excluding entry pin before mapping.
        let module = match unsafe { admission.load(store, host_table, trust) } {
            Ok(module) => module,
            Err(error) => return self.bootstrap_failure(row, id, error),
        };
        let r = &mut self.report.extensions[row];
        r.loaded_path = Some(module.path().to_owned());
        r.entry_sha256 = Some(module.entry_sha256().to_owned());
        let publication_rights = self.select_publications(id);
        let owner = match k.create_owner(id, &grants, &publication_rights) {
            Ok(owner) => owner,
            Err(code) => {
                let r = &mut self.report.extensions[row];
                r.fail("refused", "admission", code, "owner admission refused");
                // SAFETY: only the trusted quiescent query ran, with no owner or registrations.
                if let Err(error) = unsafe { module.unload() } {
                    r.retirement = "retained".into();
                    self.provider_state(id, None, "retained");
                    return Err(format!("{id}: DLL reference release failed: {error}"));
                }
                r.unloaded = true;
                self.provider_state(id, None, "refused");
                return Ok(());
            }
        };
        let desc = module.descriptor();
        let i = self.instances.len();
        self.report.extensions[row].owner = Some(owner);
        self.provider_state(id, Some(owner), "starting");
        self.instances.push(Instance {
            id: id.into(),
            owner,
            row: Some(row),
            initialised: false,
            committed: false,
            backing: Some(Backing::Native {
                module,
                state: ptr::null_mut(),
                candidate,
            }),
        });
        if self.check_required(i, options, row)? {
            return Ok(());
        }
        let mut state = ptr::null_mut();
        // SAFETY: the negotiated descriptor belongs to the pinned module and the basic table
        // is exactly the layout offered at query. Native failures are not caught by the kernel.
        let outcome = k.invoke_callback(owner, || unsafe {
            (desc.initialise)(host_table, owner, &mut state)
        });
        let Some(Backing::Native { state: slot, .. }) = &mut self.instances[i].backing else {
            unreachable!("native backing set above")
        };
        *slot = state;
        if outcome.code != OK {
            self.callback_failure(i, row, "initialise", &outcome);
            if !state.is_null() {
                self.retain(
                    i,
                    "initialise",
                    EXTENSION_FAILED,
                    "failed initialise returned non-NULL private state",
                );
                return Err(format!("{id}: partial private state is unaccounted for"));
            }
            return self.close(i, false);
        }
        self.instances[i].initialised = true;
        self.report.extensions[row].initialised = true;
        if let Err(code) = k.begin_activation(owner) {
            self.report.extensions[row].fail(
                "refused",
                "activate",
                code,
                "activation gate was closed",
            );
            return self.close(i, false);
        }
        // SAFETY: initialise succeeded; its state and the same native callbacks stay pinned.
        let outcome = k.invoke_callback(owner, || unsafe { (desc.activate)(owner, state) });
        if outcome.code != OK {
            self.callback_failure(i, row, "activate", &outcome);
            return self.close(i, false);
        }
        if self.check_required(i, options, row)? {
            return Ok(());
        }
        if let Err(code) = k.commit(owner) {
            self.report.extensions[row].fail(
                "refused",
                "commit",
                code,
                "kernel refused activation commit",
            );
            return self.close(i, false);
        }
        if let Err((code, reason)) = self.verify_publications(id) {
            self.report.extensions[row].fail("failed", "publish", code, &reason);
            k.fault(owner, "publish", reason);
            return self.close(i, false);
        }
        self.instances[i].committed = true;
        let r = &mut self.report.extensions[row];
        r.activated = true;
        r.degraded = has_optional_gap;
        r.state = "active".into();
        self.provider_state(id, Some(owner), "available");
        self.report.phase_trace.push(format!("activate:{id}"));
        Ok(())
    }

    fn check_required(&mut self, i: usize, options: &RunOptions, row: usize) -> Step<bool> {
        let m = self.instances[i]
            .backing
            .as_ref()
            .and_then(Backing::manifest)
            .expect("native manifest");
        if let Err((code, reason)) = self.required(options, m) {
            self.report.extensions[row].fail("refused", "bindings", code, &reason);
            self.close(i, false)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn callback_failure(&mut self, i: usize, row: usize, stage: &str, outcome: &CallbackOutcome) {
        let reason = describe(stage, outcome);
        self.report.extensions[row].fail("failed", stage, EXTENSION_FAILED, &reason);
        self.kernel.fault(self.instances[i].owner, stage, reason);
    }
}
