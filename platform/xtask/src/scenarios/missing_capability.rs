// SPDX-License-Identifier: GPL-3.0-only

use sco_contracts::{ResultCode, CAPABILITY_MISSING, INVENTORY, PERMISSION_DENIED};
use sco_runtime::{ExtensionReport, RunReport, StatusKind};

use crate::receipt::Subcases;
use crate::support::host::{
    diagnostic, extension_row, hello, observation, refused_before_lifecycle, retired, status,
    Controls, FIXTURE, KV_ONLY, RESOLVER_REFUSAL,
};
use crate::support::{require, Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    (RESOLVER_REFUSAL, "PKG-009"),
    ("required-absent", "1"),
    ("optional-absent", "kv=ready;inventory=unavailable"),
    ("required-denied", "7"),
    ("optional-denied", "7"),
    ("granted-peer", "kv=ready;inventory=amber,flint"),
];

fn binding_refusal(report: &RunReport, row: &ExtensionReport, expected: ResultCode) -> Result<()> {
    refused_before_lifecycle(report, row, expected)?;
    require(
        row.stage == "bindings" && row.execution_authorized && row.loaded_path.is_none(),
        format_args!(
            "{}: expected authorized binding refusal before mapping, got {row:?}",
            row.id
        ),
    )?;
    diagnostic(row, INVENTORY.id)
}

fn fixture_value<'a>(row: &'a ExtensionReport, prefix: &str) -> &'a str {
    row.observations
        .iter()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or("not observed")
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut root = suite.scenario("missing-capability")?;
    root.install("missing-required")?;
    root.install("optional-missing")?;
    let absent = root.run_lab("inventory-absent", KV_ONLY, Default::default(), cases)?;
    let required = extension_row(&absent, "missing-required")?;
    let absent_required =
        cases.verify_extension("required-absent", required.result, required, || {
            binding_refusal(&absent, required, CAPABILITY_MISSING)
        });
    let optional = extension_row(&absent, "optional-missing")?;
    let absent_optional = cases.verify_extension(
        "optional-absent",
        fixture_value(optional, "optional-missing:"),
        optional,
        || {
            retired(optional, true)?;
            status(
                optional,
                StatusKind::Degraded,
                "game.inventory.read unavailable; continuing with sco.kv",
            )
        },
    );

    root.install("hello-rust")?;
    let denied = root.run(
        "inventory-denied",
        FIXTURE,
        Controls {
            deny: &[
                ("missing-required", INVENTORY.id),
                ("optional-missing", INVENTORY.id),
            ],
            ..Default::default()
        },
    )?;
    let required = extension_row(&denied, "missing-required")?;
    let denied_required =
        cases.verify_extension("required-denied", required.result, required, || {
            binding_refusal(&denied, required, PERMISSION_DENIED)
        });
    let optional = extension_row(&denied, "optional-missing")?;
    let fallback = fixture_value(optional, "optional-missing:");
    let denied_result = fallback
        .split_once(";result=")
        .map_or(fallback, |(_, result)| result);
    let denied_optional =
        cases.verify_extension("optional-denied", denied_result, optional, || {
            retired(optional, true)?;
            status(
                optional,
                StatusKind::Degraded,
                "game.inventory.read denied by policy; continuing with sco.kv",
            )?;
            observation(
                optional,
                &format!("optional-missing:kv=ready;inventory=denied;result={PERMISSION_DENIED}"),
            )
        });
    let peer = extension_row(&denied, "hello-rust")?;
    let granted_peer =
        cases.verify_extension("granted-peer", fixture_value(peer, "hello:"), peer, || {
            hello(&denied).map(|_| ())
        });
    for check in [
        absent_required,
        absent_optional,
        denied_required,
        denied_optional,
        granted_peer,
    ] {
        check?;
    }
    Ok("With inventory absent, the required plugin was refused and the optional plugin used KV; with a compatible inventory binding denied by policy, the required plugin was refused, the optional plugin used KV, and the separately granted peer read amber and flint.".into())
}
