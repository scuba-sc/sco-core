// SPDX-License-Identifier: GPL-3.0-only
use super::{describe, host_result, Backing, Instance, Session, Step};
use crate::{ExtensionReport, RunOptions};
use sco_contracts::{
    ResultCode, CAPABILITY_MISSING, EXTENSION_FAILED, INVENTORY, OK, VERSION_INCOMPATIBLE,
};
use sco_package::Installed;
use sco_plugin_wasm::{AcquireError, ComponentEngine};
use std::mem::ManuallyDrop;

impl Session {
    pub(super) fn start_wasm(
        &mut self,
        id: &str,
        object: Box<Installed>,
        options: &RunOptions,
        engine: &mut Option<ComponentEngine>,
    ) -> Step {
        let m = &object.manifest;
        let row = self.report.extensions.len();
        self.report.extensions.push(ExtensionReport::selected(
            id,
            &m.plugin.version,
            &object.digest,
            true,
        ));
        let static_import = m
            .requires
            .get(INVENTORY.id)
            .or_else(|| m.optional.get(INVENTORY.id));
        let admission = self.required(options, m).and_then(|()| {
            let range = static_import.ok_or((
                CAPABILITY_MISSING,
                format!(
                    "static import {} does not have a binding declaration",
                    INVENTORY.id
                ),
            ))?;
            self.binding(options, m, INVENTORY.id, range)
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
        let prepared = match engine
            .as_ref()
            .expect("initialized component engine")
            .prepare(&bytes)
        {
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
        let k = self.kernel.clone();
        // This WIT world exposes only inventory.read. The static import is never
        // silently degraded; its grant was checked above even if marked optional.
        let owner = host_result(
            "create component owner",
            k.create_owner(id, &[INVENTORY.id], &[]),
        )?;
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
        let outcome = k.invoke_callback(owner, || match prepared.instantiate(&k, owner) {
            Ok(value) => {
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
        let outcome = k.invoke_callback(owner, || match guest.activate() {
            Ok(Ok(())) => OK,
            Ok(Err(code)) => {
                error_detail = Some(format!("guest returned error {code}"));
                EXTENSION_FAILED
            }
            Err(error) => {
                error_detail = Some(format!("{error:#}"));
                EXTENSION_FAILED
            }
        });
        if outcome.code != OK {
            let detail = error_detail.unwrap_or_else(|| describe("activate", &outcome));
            return self.fail_wasm(i, row, "activate", outcome.code, &detail);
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
