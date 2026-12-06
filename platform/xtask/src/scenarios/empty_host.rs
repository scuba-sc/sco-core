// SPDX-License-Identifier: GPL-3.0-only

use std::fs;

use sco_runtime::RunReport;

use crate::receipt::Subcases;
use crate::support::host::extent;
use crate::support::{require, Explain, Failure, Result, ScenarioRoot, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    ("installed-witness", extent::ID),
    ("empty-lock-packages", "0"),
    ("empty-host-extensions", "0"),
    ("unselected-module-map", "absent"),
    ("unselected-abi-query", "absent"),
    ("unselected-lifecycle", "absent"),
    extent::SELECTED_MAP,
    extent::SELECTED_QUERY,
    extent::SELECTED_LIFECYCLE,
    extent::SIZE_REFUSAL,
];

pub(super) fn check(report: &RunReport) -> Result<()> {
    require(
        report.extensions.is_empty()
            && report.providers.is_empty()
            && report.diagnostics.is_empty(),
        format_args!(
            "empty host reported {} extensions, {} providers and diagnostics {:?}",
            report.extensions.len(),
            report.providers.len(),
            report.diagnostics
        ),
    )
}

fn unselected(root: &ScenarioRoot<'_>, cases: &mut Subcases) -> Result<()> {
    let run = extent::capture(root, false)?;
    let lock = &run.lock;
    let selection = cases.verify("empty-lock-packages", lock.packages.len(), || {
        require(
            lock.roots.is_empty()
                && lock.dependencies.is_empty()
                && lock.providers.is_empty()
                && lock.bindings.is_empty()
                && lock.activation_order.is_empty(),
            format_args!("canonical empty profile produced a nonempty selection: {lock:?}"),
        )
    });
    let stopped = cases.verify("empty-host-extensions", run.report.extensions.len(), || {
        check(&run.report)?;
        require(
            !run.report
                .phase_trace
                .iter()
                .any(|p| p.starts_with("activate:") || p.starts_with("retire:")),
            format_args!(
                "empty host ran an extension phase: {:?}",
                run.report.phase_trace
            ),
        )
    });
    let markers = run.markers(
        cases,
        [
            "unselected-module-map",
            "unselected-abi-query",
            "unselected-lifecycle",
        ],
    );
    selection.and(stopped).and(markers)
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut root = suite.scenario("empty-host")?;
    root.install(extent::ID)?;
    let object = root.object(extent::ID)?;
    let installed = cases.verify("installed-witness", &object.manifest.plugin.id, || {
        let entry = object
            .entry
            .as_ref()
            .ok_or_else(|| Failure::new("installed witness has no entry"))?;
        let metadata = fs::metadata(entry).explain(format_args!(
            "reading installed witness {}",
            entry.display()
        ))?;
        require(
            metadata.is_file() && metadata.len() != 0,
            "installed witness is not a nonempty DLL",
        )
    });
    let empty = unselected(&root, cases);
    // The control selects the same installed bytes and supplies their matching execution grant.
    let calibrated = extent::selected_control(&root, cases);
    installed.and(empty).and(calibrated)?;
    Ok(format!(
        "The empty lock stopped with zero extensions, providers or diagnostics and no DLL map, query or lifecycle entry; selecting the same installed {} digest {} observed map and query but no lifecycle.",
        extent::ID,
        object.digest
    ))
}
