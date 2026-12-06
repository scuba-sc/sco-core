// SPDX-License-Identifier: GPL-3.0-only
//! The fixture's map hook, ABI query and lifecycle callbacks write independent markers to
//! the fresh child working directory. Selecting and admitting the same installed bytes calibrates the probe.
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use sco_contracts::VERSION_INCOMPATIBLE;
use sco_package::{read_manifest, resolve, Candidate, Lock};
use sco_runtime::RunReport;

use super::{
    diagnostic, extension_row, mapped_entry, refused_before_lifecycle, write_profile, GraphFile,
    ProfileInput,
};
use crate::receipt::Subcases;
use crate::support::{require, Explain, Failure, Result, ScenarioRoot};

pub(crate) const ID: &str = "host-extent-witness";
pub(crate) const SELECTED_MAP: (&str, &str) = ("selected-module-map", "present:mapped");
pub(crate) const SELECTED_QUERY: (&str, &str) = ("selected-query-required-size", "152");
pub(crate) const SELECTED_LIFECYCLE: (&str, &str) = ("selected-lifecycle", "absent");
pub(crate) const SIZE_REFUSAL: (&str, &str) = ("base-host-size-refusal", "2");

pub(crate) struct Probe {
    pub(crate) lock: Lock,
    pub(crate) report: RunReport,
    directory: PathBuf,
}

impl Probe {
    pub(crate) fn markers(&self, cases: &mut Subcases, ids: [&str; 3]) -> Result<()> {
        let mut result = Ok(());
        for (name, id) in ["map", "query", "lifecycle"].into_iter().zip(ids) {
            let path = self.directory.join(format!("host-extent.{name}"));
            let observation = match fs::read(&path) {
                Err(e) if e.kind() == ErrorKind::NotFound => "absent".into(),
                Err(e) => {
                    let error = Failure::new(format!("reading {}: {e}", path.display()));
                    result =
                        result.and(cases.verify(id, format_args!("I/O error: {e}"), || Err(error)));
                    continue;
                }
                Ok(bytes) => match (name, bytes.as_slice().try_into()) {
                    ("query", Ok(required)) => u32::from_le_bytes(required).to_string(),
                    _ => format!("present:{}", String::from_utf8_lossy(&bytes)),
                },
            };
            result = result.and(cases.observe(id, observation));
        }
        result
    }
}

pub(crate) fn capture(root: &ScenarioRoot<'_>, selected: bool) -> Result<Probe> {
    let directory = root.fresh_run()?;
    let description = root.suite.description(false)?;
    require(
        description.builtins.is_empty(),
        "feature-off host advertised synthetic providers",
    )?;
    let target = &description.target;
    let installed = root.object(ID)?;
    let id = if selected { "extent-selected" } else { "empty" };
    let mut roots = BTreeMap::new();
    if selected {
        roots.insert(ID, installed.manifest.plugin.version.as_str());
    }
    let profile = write_profile(
        &directory,
        id,
        &target.host,
        &roots,
        &BTreeMap::new(),
        &Default::default(),
    )?;
    let manifest = read_manifest(&profile).explain("reading witness profile")?;
    // Both resolvers see the same installed candidate. An empty lock permits no execution grant.
    let candidate =
        Candidate::installed(installed).explain("pinning installed witness candidate")?;
    let lock = resolve(&manifest, target, &[candidate]).explain("resolving witness profile")?;
    let path = directory.join("sco.lock.json");
    lock.write_new(&path)
        .explain("writing canonical witness lock")?;
    let admission = selected.then_some(installed.digest.as_str());
    let report = root.launch_report(
        root.suite.neutral_host()?,
        &directory,
        ProfileInput { path: &profile, id },
        GraphFile::Lock(path),
        admission.as_slice(),
        &[],
    )?;
    Ok(Probe {
        lock,
        report,
        directory,
    })
}

/// A passing negative requires a real selected DLL to demonstrate both positive probes and
/// to refuse at host-table negotiation, not on package, trust, ID or major-version checks.
pub(crate) fn selected_control(root: &ScenarioRoot<'_>, cases: &mut Subcases) -> Result<()> {
    let installed = root.object(ID)?;
    let run = capture(root, true)?;
    let markers = run.markers(
        cases,
        [SELECTED_MAP.0, SELECTED_QUERY.0, SELECTED_LIFECYCLE.0],
    );
    let row = extension_row(&run.report, ID)?;
    let refusal = cases.verify_extension(SIZE_REFUSAL.0, row.result, row, || {
        refused_before_lifecycle(&run.report, row, VERSION_INCOMPATIBLE)?;
        require(
            run.lock.roots == [ID]
                && run.lock.packages.len() == 1
                && run.lock.packages[0].sha256.as_ref() == Some(&installed.digest)
                && run.report.extensions.len() == 1
                && run.report.providers.is_empty()
                && row.execution_authorized
                && row.digest == installed.digest
                && row.version == installed.manifest.plugin.version
                && row.stage == "query"
                && row.unloaded,
            format_args!(
                "expected the pinned, admitted {ID} to reach query and unload; got {row:?}"
            ),
        )?;
        mapped_entry(row, installed)?;
        diagnostic(row, "host table")
    });
    markers.and(refusal)
}
