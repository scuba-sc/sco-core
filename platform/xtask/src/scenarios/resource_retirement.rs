// SPDX-License-Identifier: GPL-3.0-only

use sco_conformance::inventory_foreign_owner;
use sco_contracts::{ResultCode, INVENTORY, RETIRED};
use sco_runtime::ExtensionReport;
use sco_sim::Inventory;

use crate::receipt::Subcases;
use crate::support::host::{diagnostic, extension_row, ordered_trace, retired, Controls};
use crate::support::{require, Explain, Failure, Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    ("closed-token", "3"),
    ("withdrawn-publication", "3"),
    ("retirement-order", "true"),
    ("foreign-owner", "true"),
];

fn refusal(
    cases: &mut Subcases,
    id: &str,
    row: &ExtensionReport,
    key: &str,
) -> (Option<usize>, Result<()>) {
    let mut found = row
        .observations
        .iter()
        .enumerate()
        .filter_map(|(step, s)| s.strip_prefix(key).map(|number| (step, number)));
    let first = found.next();
    let observed = first.map_or("not observed", |(_, number)| number);
    let check = cases.verify(id, observed, || {
        let (_, number) = first.ok_or_else(|| {
            Failure::new(format_args!(
                "missing {key} refusal in {:?}",
                row.observations
            ))
        })?;
        let actual = number
            .parse::<ResultCode>()
            .explain(format_args!("decoding {key} result"))?;
        if actual != RETIRED {
            return Err(Failure {
                code: Some(actual),
                detail: format!("{key} expected {RETIRED}, got {actual}"),
            });
        }
        require(
            found.next().is_none(),
            format_args!("more than one {key} refusal"),
        )
    });
    (first.map(|(step, _)| step), check)
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut root = suite.scenario("resource-retirement")?;
    root.install("resource-retirement")?;
    let report = root.run(
        "withdraw-after-ready",
        &[(INVENTORY.id, "sim-fixture")],
        Controls {
            retire_after_ready: &["sim-fixture"],
            ..Default::default()
        },
    )?;
    let owner = extension_row(&report, "resource-retirement")?;
    let (closed, closed_check) = refusal(cases, "closed-token", owner, "closed-resource=");
    let (withdrawn, withdrawn_check) =
        refusal(cases, "withdrawn-publication", owner, "retired-lease=");
    let ordered =
        matches!((closed, withdrawn), (Some(closed), Some(withdrawn)) if closed < withdrawn);
    let retirement_check = cases.verify_extension("retirement-order", ordered, owner, || {
        ordered_trace(
            &report,
            &[
                "sco.runtime.ready",
                "retire:sim-fixture",
                "sco.runtime.tick",
            ],
        )?;
        retired(owner, true)?;
        diagnostic(owner, INVENTORY.id)?;
        require(
            ordered && owner.resources_disposed > 0,
            format_args!(
                "stale resource must precede provider withdrawal, and cleanup must dispose a resource: {:?}, {} disposals",
                owner.observations, owner.resources_disposed
            ),
        )
    });
    let foreign = inventory_foreign_owner(|contract| {
        sco_host_headless::conformance_host(Box::new(Inventory::fixture()), contract)
    });
    let foreign_check = cases.verify("foreign-owner", foreign.pass, || {
        require(
            foreign.id == "inventory-2/04-foreign-owner" && foreign.pass,
            format_args!("{}: {}", foreign.id, foreign.detail),
        )
    });
    for check in [
        closed_check,
        withdrawn_check,
        retirement_check,
        foreign_check,
    ] {
        check?;
    }
    Ok(format!(
        "The SDK rejected the closed container and then the withdrawn lease, the host disposed {} resources with no remaining entries or in-flight calls, and the separate owner-isolation vector {} passed: {}.",
        owner.resources_disposed, foreign.id, foreign.detail
    ))
}
