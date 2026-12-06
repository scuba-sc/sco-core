// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::{export_plugin, Error, Host, Lease, Plugin, Result};

// Reuse the author's checked projection; this fixture only uses part of it.
#[allow(dead_code, reason = "shared author projection")]
#[path = "../../../hello-rust/src/inventory.rs"]
mod inventory;

use inventory::{Inventory, Snapshot};

#[derive(Default)]
struct FailActivation {
    // Neither this resource nor its lease is closed by the failing plugin.
    // The host must sweep the resource before calling retire.
    held: Option<Snapshot<Lease<Inventory>>>,
}

impl Plugin for FailActivation {
    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        let inventory = host.acquire::<Inventory>()?;
        let container = Snapshot::open(inventory, host, "starter")?;
        if container.count(host)? != 2 {
            return Err(Error::failure("activation fixture did not open starter"));
        }
        self.held = Some(container);
        Err(Error::failure("intentional activation failure"))
    }
}

export_plugin!(id = "fail-activation", plugin = FailActivation);
