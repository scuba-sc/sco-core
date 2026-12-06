// SPDX-License-Identifier: GPL-3.0-only

use sco_contracts::EXTENSION_FAILED;
use sco_runtime::ExtensionReport;

use crate::receipt::Subcases;
use crate::support::host::{code, diagnostic, extension_row, hello, ordered_trace, FIXTURE};
use crate::support::{require, Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    ("activation-failure", "4"),
    ("caught-callback-panic", "4"),
    ("failed-owner-later-ticks", "0"),
    ("healthy-survivor-ticks", "1"),
];

fn failed(row: &ExtensionReport, active_before_fault: bool, message: &str) -> Result<()> {
    code(row, EXTENSION_FAILED)?;
    require(
        row.state == "failed"
            && row.initialised
            && row.owner.is_some_and(|owner| owner != 0)
            && row.retirement == "retired"
            && row.activated == active_before_fault
            && row.loaded_path.is_some()
            && row.unloaded
            && row.resources_disposed > 0,
        format_args!(
            "{}: expected contained fault and cleanup; state {}, activated {}, unloaded {}, disposed {}",
            row.id, row.state, row.activated, row.unloaded, row.resources_disposed
        ),
    )?;
    diagnostic(row, message)
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut root = suite.scenario("plugin-failure")?;
    for id in ["fail-activation", "panic-callback", "hello-rust"] {
        root.install(id)?;
    }
    let report = root.run("managed-faults", FIXTURE, Default::default())?;
    let activation = extension_row(&report, "fail-activation")?;
    let callback = extension_row(&report, "panic-callback")?;
    let peer = extension_row(&report, "hello-rust")?;
    let unexpected_ticks = callback
        .observations
        .iter()
        .filter(|line| *line == "panic-callback:unexpected-tick")
        .count();
    let healthy_ticks = peer
        .observations
        .iter()
        .filter(|line| *line == "hello:tick")
        .count();
    let checks = [
        cases.verify_extension("activation-failure", activation.result, activation, || {
            failed(activation, false, "intentional activation failure")?;
            require(
                activation.stage == "activate",
                format_args!("unexpected activation fault stage {}", activation.stage),
            )
        }),
        cases.verify_extension("caught-callback-panic", callback.result, callback, || {
            failed(callback, true, "intentional ready callback panic")?;
            require(
                callback.stage.contains("sco.runtime.ready"),
                format_args!("unexpected callback fault stage {}", callback.stage),
            )
        }),
        cases.verify("failed-owner-later-ticks", unexpected_ticks, || {
            ordered_trace(
                &report,
                &[
                    "sco.runtime.ready",
                    "retire:panic-callback",
                    "sco.runtime.tick",
                    "stopping",
                ],
            )
        }),
        cases.verify_extension("healthy-survivor-ticks", healthy_ticks, peer, || {
            hello(&report)?;
            require(
                activation.owner != callback.owner
                    && peer.owner != activation.owner
                    && peer.owner != callback.owner,
                "failed plugins and survivor did not have distinct host owners",
            )
        }),
    ];
    for check in checks {
        check?;
    }
    Ok(format!(
        "The host reported {} for activation failure and {} for the caught ready-callback panic, disposed {} and {} resources respectively, and unloaded both extensions; the failed subscriber received {unexpected_ticks} later ticks and healthy hello-rust received {healthy_ticks}.",
        activation.result,
        callback.result,
        activation.resources_disposed,
        callback.resources_disposed
    ))
}
