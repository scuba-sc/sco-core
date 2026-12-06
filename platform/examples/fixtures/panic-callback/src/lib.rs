// SPDX-License-Identifier: GPL-3.0-only

#[cfg(not(panic = "unwind"))]
compile_error!("the panic callback witness requires panic = \"unwind\"");

use sco_sdk::{export_plugin, Error, Event, EventKind, Host, Lease, Plugin, Report, Result};

// Reuse the author's checked projection; this fixture only uses part of it.
#[allow(dead_code, reason = "shared author projection")]
#[path = "../../../hello-rust/src/inventory.rs"]
mod inventory;

use inventory::{Inventory, Snapshot};

#[derive(Default)]
struct PanicCallback {
    held: Option<Snapshot<Lease<Inventory>>>,
}

impl Plugin for PanicCallback {
    const EVENTS: &'static [EventKind] = &[EventKind::Ready, EventKind::Tick];

    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        let inventory = host.acquire::<Inventory>()?;
        self.held = Some(Snapshot::open(inventory, host, "starter")?);
        Ok(())
    }

    fn event(&mut self, host: &Host<'_>, event: Event) -> Result<()> {
        match event {
            Event::Ready => {
                let container = self
                    .held
                    .as_ref()
                    .ok_or_else(|| Error::failure("panic fixture lost its resource"))?;
                if container.count(host)? != 2 {
                    return Err(Error::failure(
                        "panic fixture could not use its open resource",
                    ));
                }
                panic!("intentional ready callback panic");
            }
            Event::Tick { .. } => host.report(Report::Info, "panic-callback:unexpected-tick"),
            Event::Stopping => Ok(()),
        }
    }
}

export_plugin!(id = "panic-callback", plugin = PanicCallback);
