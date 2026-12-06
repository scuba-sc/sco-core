// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::{export_plugin, Error, Host, Plugin, Report, Result, PERMISSION_DENIED};

// Reuse the author's checked projection; this fixture only uses part of it.
#[allow(dead_code, reason = "shared author projection")]
#[path = "../../../hello-rust/src/inventory.rs"]
mod inventory;

use inventory::{Inventory, Snapshot};

#[derive(Default)]
struct Optional;

impl Plugin for Optional {
    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        let kv = host.kv()?;
        kv.set(host, "optional.ready", b"ready")?;
        let mut out = [0; 5];
        if kv.get_into(host, "optional.ready", &mut out)? != Some(&b"ready"[..]) {
            return Err(Error::failure(
                "optional plugin KV fallback readback failed",
            ));
        }
        kv.release(host)?;

        match host.optional::<Inventory>() {
            Ok(None) => {
                host.report(
                    Report::Degraded,
                    "game.inventory.read unavailable; continuing with sco.kv",
                )?;
                host.report(
                    Report::Info,
                    "optional-missing:kv=ready;inventory=unavailable",
                )
            }
            Err(error) if error.code() == PERMISSION_DENIED => {
                host.report(
                    Report::Degraded,
                    "game.inventory.read denied by policy; continuing with sco.kv",
                )?;
                host.report(
                    Report::Info,
                    &format!(
                        "optional-missing:kv=ready;inventory=denied;result={}",
                        error.code()
                    ),
                )
            }
            Err(error) => Err(error),
            Ok(Some(inventory)) => {
                let mut starter = Snapshot::open(&inventory, host, "starter")?;
                let count = starter.count(host)?;
                starter.close(host)?;
                inventory.release(host)?;
                host.report(
                    Report::Info,
                    &format!("optional-missing:kv=ready;inventory=present;count={count}"),
                )
            }
        }
    }
}

export_plugin!(id = "optional-missing", plugin = Optional);
