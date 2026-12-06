// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeSet;

use sco_conformance::{inventory, inventory_second_seed, CaseResult, INVENTORY_SUITE};
use sco_runtime::RunReport;
use sco_sim::{Inventory, COMPARISON_SEED, SECOND_SEED};
use serde_json::json;

use crate::receipt::Subcases;
use crate::support::host::{extension_row, hello, Controls, FIXTURE, SEEDED};
use crate::support::{require, Failure, Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    ("unchanged-dll", "true"),
    ("substituted-provider-observations", "true"),
    ("fixture-replay", "true"),
    ("seeded-replay", "true"),
    ("fixture-contract-vectors", "12"),
    ("seeded-contract-vectors", "12"),
    ("same-contract-vectors", "true"),
    ("independent-second-seed", "true"),
];

fn compare(
    cases: &mut Subcases,
    id: &str,
    left: &RunReport,
    right: &RunReport,
    replay: bool,
) -> Result<()> {
    let expected = extension_row(left, "hello-rust")?;
    let actual = extension_row(right, "hello-rust")?;
    let divergent_step = (0..expected.observations.len().max(actual.observations.len()))
        .find(|&step| expected.observations.get(step) != actual.observations.get(step));
    cases.verify_extension(id, divergent_step.is_none(), actual, || {
        hello(left)?;
        hello(right)?;
        require(
            expected.loaded_path == actual.loaded_path
                && expected.digest == actual.digest
                && expected.entry_sha256 == actual.entry_sha256
                && expected.status == actual.status
                && expected.resources_disposed == actual.resources_disposed,
            format_args!("{id}: installed DLL or resource cleanup changed"),
        )?;
        if replay {
            require(
                left.schema == right.schema
                    && left.profile == right.profile
                    && left.state == right.state
                    && left.phase_trace == right.phase_trace
                    && left.diagnostics == right.diagnostics
                    && left.providers.len() == right.providers.len()
                    && left.providers.iter().zip(&right.providers).all(|(a, b)| {
                        a.id == b.id
                            && a.interface == b.interface
                            && (a.major, a.minor) == (b.major, b.minor)
                            && a.state == b.state
                            && a.configuration == b.configuration
                    }),
                format_args!("{id}: host lifecycle or effective provider inputs changed"),
            )?;
        }
        if let Some(step) = divergent_step {
            return Err(Failure::new(format_args!(
                "{id}: first divergence at consumer observation {step}: expected {:?}, got {:?}",
                expected.observations.get(step),
                actual.observations.get(step)
            )));
        }
        Ok(())
    })
}

fn validate_cases(subject: &str, cases: &[CaseResult]) -> Result<()> {
    let mut ids = BTreeSet::new();
    for case in cases {
        require(
            ids.insert(case.id),
            format_args!("{subject}: duplicate case {}", case.id),
        )?;
        require(
            case.pass,
            format_args!("{subject}: {}: {}", case.id, case.detail),
        )?;
    }
    for id in [
        "inventory-2/01-open-count-read",
        "inventory-2/02-absent",
        "inventory-2/03-copy-out",
        "inventory-2/04-lifetime",
        "inventory-2/04-foreign-owner",
        "inventory-2/04-foreign-lease",
        "inventory-2/04-live-quota",
        "inventory-2/04-withdrawal",
        "inventory-2/05-context-permission",
        "inventory-2/05-no-grant",
        "inventory-2/06-record-validation",
        "inventory-2/07-deterministic-replay",
    ] {
        require(
            ids.contains(id),
            format_args!("{subject}: required synthetic vector {id} did not run"),
        )?;
    }
    Ok(())
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut root = suite.scenario("provider-substitution")?;
    root.install("hello-rust")?;
    let (fixed, fixed_replay) =
        root.run_repeated("substitution-fixed", FIXTURE, Default::default())?;
    let expected = extension_row(&fixed, "hello-rust")?;
    let fixture_dll = expected.entry_sha256.as_deref();
    let fixture_replay_check = compare(cases, "fixture-replay", &fixed, &fixed_replay, true);
    let (seeded, seeded_replay) = root.run_repeated(
        "substitution-seeded",
        SEEDED,
        Controls {
            seed: Some(COMPARISON_SEED),
            ..Default::default()
        },
    )?;
    let seeded_row = extension_row(&seeded, "hello-rust")?;
    let seeded_dll = seeded_row.entry_sha256.as_deref();
    let unchanged_dll = fixture_dll.is_some()
        && fixture_dll == seeded_dll
        && expected.digest == seeded_row.digest
        && expected.loaded_path == seeded_row.loaded_path;
    let dll_check = cases.observe("unchanged-dll", unchanged_dll);
    let substitution_check = compare(
        cases,
        "substituted-provider-observations",
        &fixed,
        &seeded,
        false,
    );
    let seeded_replay_check = compare(cases, "seeded-replay", &seeded, &seeded_replay, true);

    // These local vectors go through runtime dispatch in separate synthetic hosts. They are
    // not installed-DLL observations or public conformance or authority claims.
    let fixture_cases = inventory(|contract| {
        sco_host_headless::conformance_host(Box::new(Inventory::fixture()), contract)
    });
    let seeded_cases = inventory(|contract| {
        sco_host_headless::conformance_host(Box::new(Inventory::seeded(COMPARISON_SEED)), contract)
    });
    let second_case = inventory_second_seed(|contract, seed| {
        sco_host_headless::conformance_host(Box::new(Inventory::seeded(seed)), contract)
    });
    let fixture = Inventory::fixture();
    let first = Inventory::seeded(COMPARISON_SEED);
    let second = Inventory::seeded(SECOND_SEED);
    let evidence = json!({
        "schema": 1,
        "suite": INVENTORY_SUITE,
        "contract": "game.inventory.read@2.0",
        "binding": "ABI 2, local synthetic runtime dispatch only",
        "consumer_object": &root.object("hello-rust")?.digest,
        "consumer_dll_sha256": {"sim-fixture": &fixture_dll, "sim-seeded": &seeded_dll},
        "consumer_observations": &expected.observations,
        "profiles_replayed": [&fixed.profile, &seeded.profile],
        "observed_provider_configurations": {
            "sim-fixture": fixed.providers.iter().find(|p| p.id == "sim-fixture").map(|p| &p.configuration),
            "sim-seeded": seeded.providers.iter().find(|p| p.id == "sim-seeded").map(|p| &p.configuration),
        },
        "providers": [
            {"id":"sim-fixture", "recipe":fixture.recipe_id(), "initial_state":fixture.initial_state_digest(), "cases":&fixture_cases},
            {"id":"sim-seeded", "recipe":first.recipe_id(), "initial_state":first.initial_state_digest(), "seed":COMPARISON_SEED.to_string(), "cases":&seeded_cases},
            {"id":"sim-seeded", "recipe":second.recipe_id(), "initial_state":second.initial_state_digest(), "seed":SECOND_SEED.to_string(), "cases":[&second_case]},
        ],
    });
    let checks = [
        dll_check,
        substitution_check,
        fixture_replay_check,
        seeded_replay_check,
        cases.verify(
            "fixture-contract-vectors",
            fixture_cases.iter().filter(|case| case.pass).count(),
            || validate_cases("sim-fixture", &fixture_cases),
        ),
        cases.verify(
            "seeded-contract-vectors",
            seeded_cases.iter().filter(|case| case.pass).count(),
            || validate_cases("sim-seeded", &seeded_cases),
        ),
        cases.observe(
            "same-contract-vectors",
            !fixture_cases.is_empty()
                && fixture_cases
                    .iter()
                    .map(|c| c.id)
                    .eq(seeded_cases.iter().map(|c| c.id)),
        ),
        cases.verify("independent-second-seed", second_case.pass, || {
            require(
                second_case.id == "inventory-2/08-second-seed" && second_case.pass,
                format_args!(
                    "second-seed witness: {}: {}",
                    second_case.id, second_case.detail
                ),
            )
        }),
    ];
    for check in checks {
        if let Err(mut error) = check {
            error.detail = format!("{error}; synthetic_vectors={evidence}");
            return Err(error);
        }
    }
    Ok(format!(
        "The same installed consumer produced matching observations across both providers and their replays, and both passed the same 12 local inventory vectors with an independent second-seed check. Synthetic vector evidence: {evidence}"
    ))
}
