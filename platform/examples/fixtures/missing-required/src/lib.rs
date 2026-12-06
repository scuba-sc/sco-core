// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::{export_plugin, Host, Plugin, Report, Result};

// Reuse the author's checked projection; this fixture only uses part of it.
#[allow(dead_code, reason = "shared author projection")]
#[path = "../../../hello-rust/src/inventory.rs"]
mod inventory;

use inventory::{Inventory, Snapshot};

#[derive(Default)]
struct Required;

impl Plugin for Required {
    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        let inventory = host.acquire::<Inventory>()?;
        let mut starter = Snapshot::open(&inventory, host, "starter")?;
        let count = starter.count(host)?;
        starter.close(host)?;
        inventory.release(host)?;
        host.report(Report::Info, &format!("missing-required:inventory={count}"))
    }
}

export_plugin!(id = "missing-required", plugin = Required);
