// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::{export_plugin, Error, Event, EventKind, Host, Lease, Plugin, Report, Result, RETIRED};

// Reuse the author's checked projection; this fixture only uses part of it.
#[allow(dead_code, reason = "shared author projection")]
#[path = "../../../hello-rust/src/inventory.rs"]
mod inventory;

use inventory::{Inventory, Snapshot};

#[derive(Default)]
struct Retirement {
    saved: Option<Lease<Inventory>>,
    closed_resource_observed: bool,
}

impl Plugin for Retirement {
    const EVENTS: &'static [EventKind] = &[EventKind::Ready, EventKind::Tick];

    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        // This dependency must be optional: its disappearance after ready is
        // the experiment, and must not retire the consumer along with it.
        self.saved = host.optional::<Inventory>()?;
        if self.saved.is_none() {
            host.report(
                Report::Degraded,
                "game.inventory.read unavailable; no resource to exercise",
            )?;
        }
        Ok(())
    }

    fn event(&mut self, host: &Host<'_>, event: Event) -> Result<()> {
        let Some(inventory) = self.saved.as_ref() else {
            return Ok(());
        };
        match event {
            Event::Ready => {
                let mut container = Snapshot::open(inventory, host, "starter")?;
                if container.count(host)? != 2 {
                    return Err(Error::failure(
                        "retirement fixture could not read its live resource",
                    ));
                }
                container.close(host)?;
                // Count still dispatches the original container token with the
                // same live lease; no local closed-state error is fabricated.
                let code = match container.count(host) {
                    Err(error) if error.code() == RETIRED => error.code(),
                    Err(error) => return Err(error),
                    Ok(_) => return Err(Error::failure("closed container still admitted count")),
                };
                host.report(Report::Info, &format!("closed-resource={code}"))?;
                self.closed_resource_observed = true;
                Ok(())
            }
            Event::Tick { .. } => {
                if !self.closed_resource_observed {
                    return Err(Error::failure(
                        "tick reached consumer before close was exercised",
                    ));
                }
                // The runner has withdrawn and retired the provider between
                // ready and tick. Do not release or reacquire the saved lease.
                let code = match Snapshot::open(inventory, host, "starter") {
                    Err(error) if error.code() == RETIRED => error.code(),
                    Err(error) => return Err(error),
                    Ok(mut container) => {
                        container.close(host)?;
                        return Err(Error::failure("retired provider lease still admitted open"));
                    }
                };
                host.report(Report::Info, &format!("retired-lease={code}"))
            }
            Event::Stopping => Ok(()),
        }
    }
}

export_plugin!(id = "resource-retirement", plugin = Retirement);
