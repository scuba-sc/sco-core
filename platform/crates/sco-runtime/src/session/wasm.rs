// SPDX-License-Identifier: GPL-3.0-only
use super::wasm_plugin::{call, Linked};
use super::{describe, host_result, Backing, Instance, Session, Step};
use crate::{ExtensionReport, RunObservation, RunOptions};
use sco_contracts::{
    ResultCode, BAD_ARGUMENT, CAPABILITY_MISSING, EXTENSION_FAILED, INVENTORY, OK,
    VERSION_INCOMPATIBLE,
};
use sco_package::Installed;
use sco_plugin_wasm::{AcquireError, ComponentEngine, OUTPUT};
use std::mem::ManuallyDrop;
use std::time::Instant;

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_wasm(
        &mut self,
        id: &str,
        object: Box<Installed>,
        options: &RunOptions,
        engine: &mut Option<ComponentEngine>,
        settings: &[(String, String)],
        sample_first: bool,
        first_wasm: &mut Option<RunObservation>,
    ) -> Step {
        let m = &object.manifest;
        let row = self.report.extensions.len();
        self.report.extensions.push(ExtensionReport::selected(
            id,
            &m.plugin.version,
            &object.digest,
            true,
        ));
        // The output declaration selects the separate lifecycle world. It remains a static
        // import, not an optional or ambient grant, even if a package puts it in [optional].
        let lifecycle = m.requires.contains_key(OUTPUT.id) || m.optional.contains_key(OUTPUT.id);
        let imports = if lifecycle {
            &[INVENTORY.id, OUTPUT.id][..]
        } else {
            &[INVENTORY.id]
        };
        let admission = self.required(options, m).and_then(|()| {
            for id in imports {
                let range = m
                    .requires
                    .get(*id)
                    .or_else(|| m.optional.get(*id))
                    .ok_or_else(|| {
                        (
                            CAPABILITY_MISSING,
                            format!("static import {id} does not have a binding declaration"),
                        )
                    })?;
                self.binding(options, m, id, range)?;
            }
            if !lifecycle && !settings.is_empty() {
                return Err((
                    BAD_ARGUMENT,
                    "the benchmark world does not accept settings".into(),
                ));
            }
            Ok(())
        });
        if let Err((code, reason)) = admission {
            self.report.extensions[row].fail("refused", "bindings", code, &reason);
            return Ok(());
        }
        let entry = object
            .entry
            .as_ref()
            .expect("verified component has an entry");
        let bytes = match std::fs::read(entry) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.report.extensions[row].fail(
                    "refused",
                    "store",
                    EXTENSION_FAILED,
                    &error.to_string(),
                );
                return Ok(());
            }
        };
        if engine.is_none() {
            *engine = Some(
                ComponentEngine::new().map_err(|e| format!("starting component engine: {e}"))?,
            );
        }
        let compile_started = sample_first.then(Instant::now);
        let prepared = match Linked::new(
            engine.as_ref().expect("initialized component engine"),
            &bytes,
            lifecycle,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.report.extensions[row].fail(
                    "refused",
                    "link",
                    VERSION_INCOMPATIBLE,
                    &format!("{error:#}"),
                );
                return Ok(());
            }
        };
        let compile_and_prelink = compile_started.map(|start| start.elapsed());
        let k = self.kernel.clone();
        // No capability outside the recognized world crosses the guest boundary.
        let owner = host_result("create component owner", k.create_owner(id, imports, &[]))?;
        let i = self.instances.len();
        let r = &mut self.report.extensions[row];
        r.owner = Some(owner);
        r.loaded_path = Some(entry.clone());
        r.entry_sha256 = Some(sco_package::sha256_bytes(&bytes));
        drop(bytes);
        self.instances.push(Instance {
            id: id.into(),
            owner,
            row: Some(row),
            initialised: false,
            committed: false,
            backing: Some(Backing::Wasm {
                object,
                guest: None,
            }),
        });
        host_result("begin component activation", k.begin_activation(owner))?;
        let mut guest = None;
        let mut error_detail = None;
        let outcome = k.invoke_callback(owner, || {
            let instantiate_started = sample_first.then(Instant::now);
            let instance = prepared.instantiate(&k, owner);
            let instantiate = instantiate_started.map(|start| start.elapsed());
            match instance {
                Ok(value) => {
                    if let Some((compile_and_prelink, instantiate)) =
                        compile_and_prelink.zip(instantiate)
                    {
                        *first_wasm = Some(RunObservation::FirstWasmInstantiation {
                            compile_and_prelink,
                            instantiate,
                        });
                    }
                    guest = Some(value);
                    OK
                }
                Err(error) => {
                    let code = error
                        .downcast_ref::<AcquireError>()
                        .map_or(EXTENSION_FAILED, |e| e.0);
                    error_detail = Some(format!("{error:#}"));
                    code
                }
            }
        });
        if outcome.code != OK {
            let detail = error_detail.unwrap_or_else(|| describe("instantiate", &outcome));
            return self.fail_wasm(i, row, "instantiate", outcome.code, &detail);
        }
        let Some(Backing::Wasm { guest: backing, .. }) = &mut self.instances[i].backing else {
            unreachable!("component owner has component backing");
        };
        let guest = backing.insert(ManuallyDrop::new(Box::new(
            guest.expect("instantiated component"),
        )));
        self.report.extensions[row].initialised = true;
        if let Err((code, detail)) = call(&k, owner, "activate", || guest.activate(settings)) {
            return self.fail_wasm(i, row, "activate", code, &detail);
        }
        if let Err(code) = k.commit(owner) {
            return self.fail_wasm(i, row, "commit", code, "component owner commit refused");
        }
        self.instances[i].committed = true;
        let r = &mut self.report.extensions[row];
        r.activated = true;
        r.state = "active".into();
        r.stage = "activate".into();
        self.report.phase_trace.push(format!("activate:{id}"));
        Ok(())
    }

    fn fail_wasm(
        &mut self,
        index: usize,
        row: usize,
        stage: &str,
        code: ResultCode,
        detail: &str,
    ) -> Step {
        self.report.extensions[row].fail("failed", stage, code, detail);
        self.kernel
            .fault(self.instances[index].owner, stage, detail.to_owned());
        self.close(index, false)
    }
}
