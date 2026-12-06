// SPDX-License-Identifier: GPL-3.0-only

use crate::receipt::Subcases;
use crate::support::{architecture, host::extent, Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    ("dependency-graph", "true"),
    ("feature-off-host", "stopped"),
    extent::SELECTED_MAP,
    extent::SELECTED_QUERY,
    extent::SELECTED_LIFECYCLE,
    extent::SIZE_REFUSAL,
];

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let graph = architecture::verify();
    cases.verify("dependency-graph", graph.is_ok(), || graph)?;
    let mut root = suite.scenario("architecture-isolation")?;
    root.install(extent::ID)?;
    let empty = extent::capture(&root, false)?;
    cases.verify("feature-off-host", &empty.report.state, || {
        super::empty_host::check(&empty.report)
    })?;
    extent::selected_control(&root, cases)?;
    Ok("Cargo resolved the guarded neutral leaves and a feature-off production host with no provider implementations; the same host stopped empty and independently mapped and queried a selected fixture without entering lifecycle.".into())
}
