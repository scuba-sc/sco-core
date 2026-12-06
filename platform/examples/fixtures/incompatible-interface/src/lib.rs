// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::contracts::{Contract, INVENTORY};
use sco_sdk::{export_plugin, Host, Interface, Plugin, Report, Result};

struct LaterInventory;

impl Interface for LaterInventory {
    const CONTRACT: &'static Contract = &Contract {
        minor: 1,
        ..INVENTORY
    };
}

#[derive(Default)]
struct LaterMinor;

impl Plugin for LaterMinor {
    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        // Preflight should normally refuse this fixture on a 2.0-only profile.
        // Its executable also requests the advertised minimum, not a 2.0 lease.
        let inventory = host.acquire::<LaterInventory>()?;
        let version = inventory.version();
        inventory.release(host)?;
        host.report(
            Report::Info,
            &format!(
                "incompatible-interface:acquired={}.{}",
                version.major, version.minor
            ),
        )
    }
}

export_plugin!(id = "incompatible-interface", plugin = LaterMinor);
