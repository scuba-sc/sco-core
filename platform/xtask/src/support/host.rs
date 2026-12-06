// SPDX-License-Identifier: GPL-3.0-only

pub(crate) mod extent;

use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use sco_contracts::{ResultCode, INVENTORY, KV, OK};
use sco_package::{read_manifest, resolve, sha256_file, Candidate, HostDescription, Installed};
use sco_runtime::{ExtensionReport, RunReport, StatusKind};
use serde_json::json;

use super::{require, successful, Explain, Failure, Result, ScenarioRoot};
use crate::receipt::Subcases;

pub(crate) const KV_ONLY: &[(&str, &str)] = &[("sco.kv", "standard-kv")];
pub(crate) const FIXTURE: &[(&str, &str)] = &[
    ("sco.kv", "standard-kv"),
    ("game.inventory.read", "sim-fixture"),
];
pub(crate) const SEEDED: &[(&str, &str)] = &[
    ("sco.kv", "standard-kv"),
    ("game.inventory.read", "sim-seeded"),
];

#[derive(Default)]
pub(crate) struct Controls<'a> {
    pub(crate) seed: Option<u64>,
    pub(crate) retire_after_ready: &'a [&'a str],
    pub(crate) deny: &'a [(&'a str, &'a str)],
}

/// Recorded before any synthetic selection is written or native host is started.
pub(crate) const RESOLVER_REFUSAL: &str = "resolver-refusal";

const LOCK_FILE: &str = "sco.lock.json";
const PROFILE_FILE: &str = "sco-extension.toml";

enum GraphFile {
    Lock(PathBuf),
    LabSelection(PathBuf),
}

struct ProfileInput<'a> {
    path: &'a Path,
    id: &'a str,
}

pub(super) fn describe_host(path: &Path) -> Result<HostDescription> {
    let output = Command::new(path)
        .arg("--describe-target")
        .stdin(Stdio::null())
        .output()
        .explain("starting sco-host --describe-target")?;
    let output = successful(output, "sco-host --describe-target")?;
    let description: HostDescription =
        serde_json::from_slice(&output.stdout).explain("decoding host target and built-ins")?;
    require(
        description.target.host_sha256 == sco_package::sha256_file(path).explain("hashing host")?,
        format_args!("target receipt is not for {}", path.display()),
    )?;
    Ok(description)
}

pub(crate) fn write_profile(
    directory: &Path,
    id: &str,
    host: &str,
    dependencies: &BTreeMap<&str, &str>,
    providers: &BTreeMap<&str, &str>,
    controls: &Controls<'_>,
) -> Result<PathBuf> {
    let mut profile = json!({
        "schema": 1,
        "plugin": {"id": id, "name": id, "version": "1.0.0", "kind": "profile", "license": "GPL-3.0-only"},
        "platform": {"sdk": ">=3.0, <4.0", "target": "any"},
        "profile": {"host": host},
    });
    if !dependencies.is_empty() {
        profile["dependencies"] = json!(dependencies);
    }
    if !providers.is_empty() {
        profile["profile"]["providers"] = json!(providers);
    }
    if let Some(seed) = controls.seed {
        profile["profile"]["config"] = json!({"sim-seeded": {"seed": seed.to_string()}});
    }
    if !controls.retire_after_ready.is_empty() {
        profile["profile"]["host_config"] =
            json!({"retire_after_ready": controls.retire_after_ready});
    }
    let path = directory.join(PROFILE_FILE);
    fs::write(
        &path,
        toml::to_string(&profile).explain("encoding scenario profile")?,
    )
    .explain("writing scenario profile")?;
    Ok(path)
}

impl ScenarioRoot<'_> {
    /// The profile selects packages and providers. Local policy admits only these harness-built
    /// objects, separately by digest; a profile or an object merely being installed is not trust.
    pub(crate) fn run(
        &self,
        id: &str,
        providers: &[(&str, &str)],
        controls: Controls<'_>,
    ) -> Result<RunReport> {
        self.run_fixture(&self.fresh_run()?, id, providers, &controls, None)
    }

    /// Replay the same immutable profile and lock with the same admissions in a fresh child.
    pub(crate) fn run_repeated(
        &self,
        id: &str,
        providers: &[(&str, &str)],
        controls: Controls<'_>,
    ) -> Result<(RunReport, RunReport)> {
        let original = self.fresh_run()?;
        let first = self.run_fixture(&original, id, providers, &controls, None)?;
        let replay = self.launch_report(
            self.suite.host()?,
            &self.fresh_run()?,
            ProfileInput {
                path: &original.join(PROFILE_FILE),
                id,
            },
            GraphFile::Lock(original.join(LOCK_FILE)),
            &self.admitted_digests(),
            controls.deny,
        )?;
        Ok((first, replay))
    }

    /// A live ABI refusal is not a successful solve. Require the named structural refusal
    /// before explicitly opting into the host's separate lab input.
    pub(crate) fn run_lab(
        &self,
        id: &str,
        providers: &[(&str, &str)],
        controls: Controls<'_>,
        cases: &mut Subcases,
    ) -> Result<RunReport> {
        self.run_fixture(&self.fresh_run()?, id, providers, &controls, Some(cases))
    }

    fn run_fixture(
        &self,
        dir: &Path,
        id: &str,
        providers: &[(&str, &str)],
        controls: &Controls<'_>,
        lab: Option<&mut Subcases>,
    ) -> Result<RunReport> {
        let description = self.suite.description(true)?;
        let mut dependencies: BTreeMap<_, _> = self
            .installed
            .iter()
            .map(|(id, o)| (*id, o.manifest.plugin.version.as_str()))
            .collect();
        let selections: BTreeMap<_, _> = providers.iter().copied().collect();
        require(
            selections.len() == providers.len(),
            "duplicate provider selector",
        )?;
        for &provider in selections.values() {
            if let Entry::Vacant(entry) = dependencies.entry(provider) {
                let descriptor = description
                    .builtins
                    .iter()
                    .find(|m| m.plugin.id == provider)
                    .ok_or_else(|| {
                        Failure::new(format_args!("no candidate for provider {provider}"))
                    })?;
                entry.insert(descriptor.plugin.version.as_str());
            }
        }
        let profile_path = write_profile(
            dir,
            id,
            &description.target.host,
            &dependencies,
            &selections,
            controls,
        )?;
        let manifest = read_manifest(&profile_path).explain("reading scenario profile")?;
        let mut candidates = Vec::with_capacity(self.installed.len() + description.builtins.len());
        for object in self.installed.values() {
            candidates.push(Candidate::installed(object).explain("pinning installed candidate")?);
        }
        candidates.extend(
            description
                .builtins
                .iter()
                .cloned()
                .map(|manifest| Candidate {
                    manifest,
                    pin: None,
                }),
        );
        let solved = resolve(&manifest, &description.target, &candidates);
        let graph = match lab {
            None => {
                let path = dir.join(LOCK_FILE);
                solved
                    .explain("resolving scenario profile")?
                    .write_new(&path)
                    .explain("writing fresh canonical lock")?;
                GraphFile::Lock(path)
            }
            Some(cases) => {
                let observed = match &solved {
                    Err(error) => error.code(),
                    Ok(_) => "resolved",
                };
                cases.verify(RESOLVER_REFUSAL, observed, || {
                    require(
                        solved.is_err(),
                        "lab selection unexpectedly resolved; use a canonical lock",
                    )
                })?;
                let objects: BTreeMap<_, _> = self
                    .installed
                    .iter()
                    .map(|(&id, object)| (id, &object.digest))
                    .collect();
                let path = dir.join("lab-selection.json");
                serde_json::to_writer(
                    File::create_new(&path).explain("creating explicit lab selection")?,
                    &json!({"schema": 1, "objects": objects}),
                )
                .explain("writing explicit lab selection")?;
                GraphFile::LabSelection(path)
            }
        };
        let report = self.launch_report(
            self.suite.host()?,
            dir,
            ProfileInput {
                path: &profile_path,
                id,
            },
            graph,
            &self.admitted_digests(),
            controls.deny,
        )?;
        require(
            report.extensions.len() == self.installed.len(),
            format_args!(
                "profile {id}: selected {} extensions, host reported {}",
                self.installed.len(),
                report.extensions.len()
            ),
        )?;
        for (extension, object) in &self.installed {
            let row = extension_row(&report, extension)?;
            require(
                row.digest == object.digest && row.version == object.manifest.plugin.version,
                format_args!(
                    "{extension}: host selected version {} digest {}, expected {} {}",
                    row.version, row.digest, object.manifest.plugin.version, object.digest
                ),
            )?;
            if row.loaded_path.is_some() {
                mapped_entry(row, object)?;
            }
        }
        let mut seen = BTreeSet::new();
        for row in &report.providers {
            require(
                selections.get(row.interface.as_str()).copied() == Some(row.id.as_str()),
                format_args!("unexpected binding {} -> {}", row.interface, row.id),
            )?;
            require(
                seen.insert(row.interface.as_str()),
                format_args!("duplicate binding {}", row.interface),
            )?;
            let contract = match row.interface.as_str() {
                s if s == KV.id => &KV,
                s if s == INVENTORY.id => &INVENTORY,
                other => return Err(Failure::new(format_args!("no pilot contract for {other}"))),
            };
            require(
                (row.major, row.minor) == (contract.major, contract.minor)
                    && row.state == "retired"
                    && row.owner.is_some_and(|owner| owner != 0),
                format_args!(
                    "{} reported {}.{} {}",
                    row.id, row.major, row.minor, row.state
                ),
            )?;
            if let (true, Some(seed)) = (row.id == "sim-seeded", controls.seed) {
                require(
                    row.configuration.get("seed") == Some(&seed.to_string()),
                    format_args!("seeded provider did not report configured seed {seed}"),
                )?;
            }
        }
        require(
            seen.len() == selections.len(),
            format_args!("missing provider for profile {id}; observed {seen:?}"),
        )?;
        Ok(report)
    }

    fn admitted_digests(&self) -> Vec<&str> {
        self.installed
            .values()
            .map(|object| object.digest.as_str())
            .collect()
    }

    fn fresh_run(&self) -> Result<PathBuf> {
        let number = self.runs.get();
        self.runs.set(number + 1);
        let directory = self.directory().join(format!("run-{number}"));
        fs::create_dir(&directory).explain(format_args!(
            "creating fresh run directory {}",
            directory.display()
        ))?;
        Ok(directory)
    }

    /// Use the caller's exact lock and independent native admissions. Do not resolve, enumerate
    /// the store, add fixture roots, or assume every installed package appears in the report.
    pub(crate) fn run_locked(
        &self,
        profile_path: &Path,
        lock_path: &Path,
        admits: &[&str],
    ) -> Result<RunReport> {
        let profile = std::path::absolute(profile_path).explain("locating supplied profile")?;
        let lock = std::path::absolute(lock_path).explain("locating supplied lock")?;
        let manifest = read_manifest(&profile).explain("reading supplied profile")?;
        self.launch_report(
            self.suite.host()?,
            &self.fresh_run()?,
            ProfileInput {
                path: &profile,
                id: &manifest.plugin.id,
            },
            GraphFile::Lock(lock),
            admits,
            &[],
        )
    }

    fn launch_report(
        &self,
        executable: &Path,
        dir: &Path,
        profile: ProfileInput<'_>,
        graph: GraphFile,
        admits: &[&str],
        denied: &[(&str, &str)],
    ) -> Result<RunReport> {
        let report_path = dir.join("report.json");
        let (flag, path) = match graph {
            GraphFile::Lock(path) => ("--lock", path),
            GraphFile::LabSelection(path) => ("--lab-selection", path),
        };
        let mut child = Command::new(executable);
        child
            .current_dir(dir)
            .arg("--profile")
            .arg(profile.path)
            .arg("--install-root")
            .arg(self.install_root())
            .arg(flag)
            .arg(path)
            .arg("--report")
            .arg(&report_path);
        for digest in admits {
            child.arg("--admit-native").arg(digest);
        }
        for &(owner, interface) in denied {
            child
                .arg("--deny-capability")
                .arg(format!("{owner}:{interface}"));
        }
        let exit = launch(child, dir)?;
        if !exit.success() {
            let stdout = fs::read_to_string(dir.join("stdout.log")).unwrap_or_default();
            let stderr = fs::read_to_string(dir.join("stderr.log")).unwrap_or_default();
            return Err(Failure::new(format_args!(
                "sco-host exited {exit}; stdout: {stdout}; stderr: {stderr}"
            )));
        }
        let report: RunReport =
            serde_json::from_reader(BufReader::new(File::open(&report_path).explain(
                format_args!("opening child report {}", report_path.display()),
            )?))
            .explain("decoding versioned host report")?;
        let id = profile.id;
        require(
            report.schema == 1 && report.profile == id && report.state == "stopped",
            format_args!(
                "expected stopped schema-1 profile {id}; got schema {} profile {:?} state {:?}",
                report.schema, report.profile, report.state
            ),
        )?;
        ordered_trace(
            &report,
            &["preparing", "starting", "running", "stopping", "stopped"],
        )?;
        for row in &report.extensions {
            require(
                row.execution_authorized == admits.contains(&row.digest.as_str())
                    && row.loaded_path.is_some() == row.entry_sha256.is_some()
                    && (row.loaded_path.is_none() || (row.execution_authorized && row.unloaded)),
                format_args!(
                    "{}: admission or unloading disagrees with native mapping",
                    row.id
                ),
            )?;
            require(
                row.remaining_entries == 0 && row.in_flight == 0,
                format_args!(
                    "{} still owns {} entries and {} in-flight calls",
                    row.id, row.remaining_entries, row.in_flight
                ),
            )?;
        }
        Ok(report)
    }
}

pub(crate) fn launch(mut command: Command, dir: &Path) -> Result<ExitStatus> {
    let stdout = dir.join("stdout.log");
    let stderr = dir.join("stderr.log");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(File::create(&stdout).explain("opening host stdout")?)
        .stderr(File::create(&stderr).explain("opening host stderr")?)
        .spawn()
        .explain("starting sco-host")?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().explain("waiting for sco-host")? {
            return Ok(status);
        }
        if start.elapsed() >= Duration::from_secs(30) {
            child.kill().explain("terminating timed-out sco-host")?;
            child.wait().explain("reaping timed-out sco-host")?;
            return Err(Failure::new("sco-host did not finish within 30 seconds"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn ordered_trace(report: &RunReport, expected: &[&str]) -> Result<()> {
    let mut trace = report.phase_trace.iter();
    for &phase in expected {
        require(
            trace.any(|s| s == phase),
            format_args!("missing/out-of-order {phase} in {:?}", report.phase_trace),
        )?;
    }
    Ok(())
}

pub(crate) fn extension_row<'a>(report: &'a RunReport, id: &str) -> Result<&'a ExtensionReport> {
    report
        .extensions
        .iter()
        .find(|row| row.id == id)
        .ok_or_else(|| Failure::new(format_args!("no host outcome for {id}")))
}

pub(crate) fn mapped_entry(row: &ExtensionReport, object: &Installed) -> Result<()> {
    let entry = object
        .entry
        .as_deref()
        .ok_or_else(|| Failure::new("selected object has no verified entry"))?;
    let expected = fs::canonicalize(entry).explain("resolving verified store entry")?;
    let sha256 = sha256_file(&expected).explain("hashing verified store entry")?;
    // The loader reports the OS-mapped canonical path; do not open the reported path itself.
    require(
        row.digest == object.digest
            && row.version == object.manifest.plugin.version
            && row.loaded_path.as_deref() == Some(expected.as_path())
            && row.entry_sha256.as_deref() == Some(sha256.as_str()),
        format_args!(
            "{}: expected installed {} ({}) entry {} ({sha256}); got version {} ({}) entry {:?} ({:?})",
            row.id,
            object.manifest.plugin.version,
            object.digest,
            expected.display(),
            row.version,
            row.digest,
            row.loaded_path,
            row.entry_sha256
        ),
    )
}

pub(crate) fn code(row: &ExtensionReport, expected: ResultCode) -> Result<()> {
    if row.result == expected {
        return Ok(());
    }
    Err(Failure {
        code: Some(row.result),
        detail: format!(
            "{} at {}: expected ABI result {expected}, got {} ({:?})",
            row.id, row.stage, row.result, row.diagnostics
        ),
    })
}

pub(crate) fn observation(row: &ExtensionReport, text: &str) -> Result<()> {
    require(
        row.observations.iter().any(|s| s == text),
        format_args!(
            "{} did not report {text:?}; observed {:?}",
            row.id, row.observations
        ),
    )
}

pub(crate) fn status(row: &ExtensionReport, kind: StatusKind, text: &str) -> Result<()> {
    require(
        row.status
            .as_ref()
            .is_some_and(|report| report.kind == kind && report.text == text),
        format_args!(
            "{} expected typed status {kind:?} {text:?}; observed {:?}",
            row.id, row.status
        ),
    )
}

pub(crate) fn diagnostic(row: &ExtensionReport, text: &str) -> Result<()> {
    require(
        row.diagnostics.iter().any(|s| s.contains(text)),
        format_args!(
            "{} did not diagnose {text:?}; diagnostics {:?}",
            row.id, row.diagnostics
        ),
    )
}

pub(crate) fn retired(row: &ExtensionReport, degraded: bool) -> Result<()> {
    code(row, OK)?;
    require(
        row.state == "retired"
            && row.stage == "retire"
            && row.initialised
            && row.owner.is_some_and(|owner| owner != 0)
            && row.retirement == "retired"
            && row.activated
            && row.degraded == degraded
            && row.loaded_path.is_some()
            && row.unloaded,
        format_args!(
            "{} did not activate and retire cleanly (state {}, stage {}, activated {}, degraded {}, unloaded {})",
            row.id, row.state, row.stage, row.activated, row.degraded, row.unloaded
        ),
    )
}

pub(crate) fn hello(report: &RunReport) -> Result<&ExtensionReport> {
    let row = extension_row(report, "hello-rust")?;
    retired(row, false)?;
    require(
        row.diagnostics.is_empty(),
        format_args!(
            "healthy hello-rust reported diagnostics {:?}",
            row.diagnostics
        ),
    )?;
    observation(row, "hello:kv=ready;inventory=amber,flint")?;
    observation(row, "hello:tick")?;
    require(
        row.resources_disposed > 0,
        "hello-rust never disposed a real inventory resource",
    )?;
    Ok(row)
}

pub(crate) fn refused(row: &ExtensionReport, expected: ResultCode) -> Result<()> {
    code(row, expected)?;
    require(
        (row.state == "refused" || (row.state == "failed" && row.stage == "query"))
            && !row.initialised
            && !row.activated
            && row.observations.is_empty()
            && row.status.is_none(),
        format_args!(
            "{} was not refused before activation (state {}, activated {}, observations {:?})",
            row.id, row.state, row.activated, row.observations
        ),
    )?;
    require(
        row.loaded_path.is_none() || row.unloaded,
        format_args!("{} retained its refused module", row.id),
    )
}

pub(crate) fn refused_before_lifecycle(
    report: &RunReport,
    row: &ExtensionReport,
    expected: ResultCode,
) -> Result<()> {
    refused(row, expected)?;
    require(
        row.owner.is_none()
            && !report
                .phase_trace
                .iter()
                .any(|step| step.split_once(':').is_some_and(|(_, id)| id == row.id)),
        format_args!(
            "{} had owner {:?} or a lifecycle trace before refusal: {:?}",
            row.id, row.owner, report.phase_trace
        ),
    )
}
