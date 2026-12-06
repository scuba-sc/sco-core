// SPDX-License-Identifier: GPL-3.0-only
//! A first-load test is an assertion about one installed object in one real host process.
//! The author tool consumes the host's wire report; it neither links nor impersonates a host.

use super::files::{
    canonical, existing_file, new_directory, read_json, read_toml, write_file, Artifact, FileId,
    Scratch,
};
use super::process::child;
use super::project::Project;
use super::{
    build, Cause, Code, Diagnostic, Result, Run, CASE, MANIFEST, OUTPUT, SDK_VERSION, TARGET,
};
use sco_contracts::{Handle, ResultCode, OK};
use sco_package::{
    pack, read_manifest, resolve, Candidate, HostDescription, Installed, Lock, PackageError, Store,
};
use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

const SUITE: &str = "first-load";
const HOST: &str = "sco-host";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    schema: u32,
    name: String,
    status: String,
    #[serde(default)]
    observation: Option<String>,
    #[serde(default)]
    providers: BTreeMap<String, String>,
    #[serde(default)]
    config: BTreeMap<String, toml::Table>,
}

impl Case {
    fn read(project: &Project) -> Result<Self> {
        let path = project.root.join(CASE);
        let case: Self = read_toml(&path, "test selection").map_err(|e| {
            if e.code == Code::Missing.id() {
                Diagnostic::new(
                    Code::NoCase,
                    "test selection",
                    format!("no {SUITE} case at {}", path.display()),
                )
            } else {
                e
            }
        })?;
        if case.schema != 1 {
            return Err(Diagnostic::new(
                Code::Mismatch,
                "test selection",
                format!(
                    "{}: unsupported case schema {}",
                    path.display(),
                    case.schema
                ),
            ));
        }
        if case.name != SUITE
            || case.status.trim().is_empty()
            || case
                .observation
                .as_ref()
                .is_some_and(|text| text.trim().is_empty())
        {
            return Err(Diagnostic::new(
                Code::NoCase,
                "test selection",
                format!(
                    "{} must select {SUITE} with a nonempty status and, if specified, a nonempty observation",
                    path.display()
                ),
            ));
        }
        Ok(case)
    }
}

// Serde's derived struct visitor also accepts positional arrays. These wire records are
// named JSON objects. Restrict the shape without buffering a generic Value or losing
// duplicate-field detection before the typed visitor gets to see the fields.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        struct Fields<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object with named fields")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(Fields(PhantomData))
    }
}

// Project only the fields used to judge the case. New, unrelated host fields are not an error.
#[derive(Deserialize)]
struct Report {
    schema: u32,
    profile: String,
    state: String,
    extensions: Vec<Object<Extension>>,
    providers: Vec<Object<Provider>>,
    phase_trace: Vec<String>,
    diagnostics: Vec<String>,
}

#[derive(Deserialize)]
struct Extension {
    id: String,
    version: String,
    digest: String,
    execution_authorized: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    owner: Option<Handle>,
    #[serde(deserialize_with = "Option::deserialize")]
    loaded_path: Option<PathBuf>,
    #[serde(deserialize_with = "Option::deserialize")]
    entry_sha256: Option<String>,
    initialised: bool,
    activated: bool,
    degraded: bool,
    state: String,
    stage: String,
    result: ResultCode,
    diagnostics: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    status: Option<Object<Status>>,
    observations: Vec<String>,
    retirement: String,
    remaining_entries: usize,
    in_flight: usize,
    unloaded: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Status {
    kind: StatusKind,
    text: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum StatusKind {
    Status,
    Degraded,
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    interface: String,
    major: u16,
    minor: u16,
    #[serde(deserialize_with = "Option::deserialize")]
    owner: Option<Handle>,
    state: String,
}

#[derive(Debug, Serialize)]
pub struct Witness {
    pub suite: &'static str,
    pub case: String,
    pub run: u32,
    pub passed: u32,
    pub failed: u32,
    /// The host started but gave no conclusive case result (for example a missing report).
    pub inconclusive: u32,
    pub skipped: u32,
    pub host_pid: u32,
    pub host_exit: Option<i32>,
    pub host_status: &'static str,
    pub host_state: Option<String>,
    pub host_sha256: String,
    pub profile: String,
    pub lock_sha256: String,
    pub id: String,
    pub version: String,
    pub package_sha256: String,
    /// At execution time; the private install root is removed after the case.
    pub installed_entry: PathBuf,
    pub binary_sha256: String,
    pub mapped_entry_sha256: Option<String>,
    pub expected_status: String,
    pub status: Option<Status>,
    pub expected_observation: Option<String>,
    pub observation: Option<String>,
    /// Opaque and local to host_pid; a decimal string avoids JSON's 53-bit numeric limit.
    pub owner: Option<String>,
    pub result: Option<ResultCode>,
    pub retirement: Option<String>,
    pub providers: BTreeMap<String, String>,
}

fn package(stage: &'static str, error: PackageError) -> Diagnostic {
    let code = match error.code() {
        "PKG-015" => Code::Missing,
        "PKG-016" | "PKG-017" | "PKG-018" | "PKG-019" => Code::Artifact,
        "PKG-020" => Code::Io,
        _ => Code::Invalid,
    };
    Diagnostic::package(stage, code, error)
}

fn host_path(explicit: Option<&Path>) -> Result<PathBuf> {
    let selected = match explicit
        .map(Path::to_owned)
        .or_else(|| env::var_os("SCO_HOST").map(PathBuf::from))
    {
        Some(path) => path,
        None => env::current_exe()
            .map_err(|e| Diagnostic::new(Code::Missing, "host selection", e))?
            .with_file_name(format!("{HOST}{}", env::consts::EXE_SUFFIX)),
    };
    existing_file(&selected, "host selection")?;
    canonical(&selected, "host selection")
}

fn report_destination(path: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(Diagnostic::new(
                Code::Collision,
                "report destination",
                format!(
                    "{} already exists; select a new report file",
                    path.display()
                ),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(Diagnostic::io("report destination", path, e)),
    }
    let name = path.file_name().ok_or_else(|| {
        Diagnostic::new(
            Code::Arguments,
            "report destination",
            "--report needs a file name",
        )
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(canonical(parent, "report destination")?.join(name))
}

fn install(
    project: &Project,
    stage: &Path,
    temp: &Path,
    receipt: &build::Receipt,
) -> Result<Installed> {
    // Never pack an unreceipted DLL dropped next to the entry after build::current. Only the
    // manifest and entry are products of this build recipe, even if the DLL has other imports.
    let copy = temp.join("stage");
    let entry = copy.join(project.entry());
    let parent = entry.parent().expect("validated payload path");
    fs::create_dir_all(parent).map_err(|e| Diagnostic::io("pack first-load", parent, e))?;
    for rel in [MANIFEST, project.entry()] {
        let src = stage.join(rel);
        fs::copy(&src, copy.join(rel)).map_err(|e| Diagnostic::io("pack first-load", &src, e))?;
    }
    if &FileId::read(&copy.join(MANIFEST), "verify manifest")? != receipt.manifest_id(project) {
        return Err(Diagnostic::new(
            Code::Artifact,
            "verify manifest",
            "manifest changed after checking the build; rebuild",
        ));
    }
    let archive = temp.join("extension.sco");
    let pin = pack(&copy, &archive).map_err(|e| package("pack first-load", e))?;
    let store = Store::new(temp.join("install"));
    store
        .install_archive(&archive, &pin)
        .map_err(|e| package("install first-load", e))?;
    let object = store
        .open(&pin.sha256)
        .map_err(|e| package("verify first-load", e))?;
    let entry = object.entry.as_ref().ok_or_else(|| {
        Diagnostic::new(
            Code::Artifact,
            "verify first-load",
            "installed native object lacks an entry",
        )
    })?;
    if object.pin.as_ref() != Some(&pin)
        || FileId::read(entry, "verify first-load")? != receipt.artifact
    {
        return Err(Diagnostic::new(
            Code::Artifact,
            "verify first-load",
            format!(
                "installed archive or entry {} differs from the current build; rebuild",
                entry.display()
            ),
        ));
    }
    fs::remove_file(&archive).map_err(|e| Diagnostic::io("remove working archive", &archive, e))?;
    fs::remove_dir_all(&copy).map_err(|e| Diagnostic::io("remove working stage", &copy, e))?;
    Ok(object)
}

fn install_scratch(project: &Project, receipt: &build::Receipt, stage: &Path) -> Result<Scratch> {
    let mut excluded = vec![
        canonical(stage, SUITE)?,
        canonical(&project.root.join(OUTPUT), SUITE)?,
    ];
    for root in project
        .cargo_outputs
        .iter()
        .chain(&receipt.cargo_outputs)
        .chain(std::iter::once(&receipt.cargo_target))
    {
        match fs::canonicalize(root) {
            Ok(root) => excluded.push(root),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Diagnostic::io(SUITE, root, e)),
        }
    }
    for parent in [env::temp_dir(), project.root.clone()] {
        let parent = canonical(&parent, SUITE)?;
        if !excluded.iter().any(|root| parent.starts_with(root)) {
            return Scratch::new(&parent, "sco-first-load", SUITE);
        }
    }
    Err(Diagnostic::new(
        Code::Mismatch,
        SUITE,
        "no private install location outside the Cargo and build roots",
    ))
}

fn describe(run: &mut Run, host: &Path, work: &Path) -> Result<HostDescription> {
    let mut probe = Command::new(host);
    probe.current_dir(work).arg("--describe-target");
    let stdout = child(run, "describe-target", probe, work)?;
    let description: HostDescription = read_json(&stdout, "describe-target")?;
    let target = &description.target;
    if target.host != HOST
        || target.target != TARGET
        || target.sdk != SDK_VERSION
        || target.game_build.is_some()
    {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "describe-target",
            format!(
                "expected headless {HOST} SDK {SDK_VERSION} on {TARGET}; received {} SDK {} on {} game {:?}",
                target.host, target.sdk, target.target, target.game_build
            ),
        ));
    }
    if FileId::read(host, "describe-target")?.sha256 != target.host_sha256 {
        return Err(Diagnostic::new(
            Code::Artifact,
            "describe-target",
            format!(
                "{} does not match its reported executable SHA-256",
                host.display()
            ),
        ));
    }
    Ok(description)
}

fn lock_profile(
    dir: &Path,
    case: &Case,
    installed: &Installed,
    description: HostDescription,
) -> Result<Lock> {
    let plugin = &installed.manifest.plugin;
    let mut roots = BTreeMap::from([(plugin.id.as_str(), plugin.version.as_str())]);
    for id in case.providers.values() {
        // Select a named built-in from the actual host description. The lock pins its exact
        // target, descriptor and version; first-load does not invent a host release number.
        roots.entry(id).or_insert(">=0.0.0");
    }
    let input = json!({
        "schema": 1,
        "plugin": {"id": format!("first-load-{}", &installed.digest[..16]), "name": "First load", "kind": "profile", "license": "GPL-3.0-only", "version": "1.0.0"},
        "platform": {"sdk": SDK_VERSION, "target": TARGET},
        "dependencies": roots,
        "profile": {"host": HOST, "providers": &case.providers, "config": &case.config}
    });
    let path = dir.join(MANIFEST);
    let text = toml::to_string(&input)
        .map_err(|e| Diagnostic::new(Code::Receipt, "first-load profile", e))?;
    write_file(&path, text, "first-load profile")?;
    let profile = read_manifest(&path).map_err(|e| package("first-load profile", e))?;
    let mut candidates: Vec<_> = description
        .builtins
        .into_iter()
        .map(|manifest| Candidate {
            manifest,
            pin: None,
        })
        .collect();
    candidates.push(Candidate::installed(installed).map_err(|e| package("resolve first-load", e))?);
    let lock = resolve(&profile, &description.target, &candidates)
        .map_err(|e| package("resolve first-load", e))?;
    lock.write_new(&dir.join("sco.lock.json"))
        .map_err(|e| package("lock first-load", e))?;
    Ok(lock)
}

fn mismatch(message: impl ToString) -> Diagnostic {
    Diagnostic::new(Code::Observation, SUITE, message)
}

fn observe(w: &mut Witness, report: Report, case: &Case, lock: &Lock) -> Result<()> {
    if report.schema != 1 {
        return Err(Diagnostic::new(
            Code::Receipt,
            SUITE,
            format!("unsupported host report schema {}", report.schema),
        ));
    }
    w.host_state = Some(report.state.clone());
    if report.profile != w.profile {
        return Err(mismatch(format!(
            "expected profile {}, observed {:?}; host diagnostics: {:?}",
            w.profile, report.profile, report.diagnostics
        )));
    }
    let [Object(row)] = report.extensions.as_slice() else {
        return Err(mismatch(format!(
            "expected exactly the installed extension {}, host reported {} rows; diagnostics: {:?}",
            w.id,
            report.extensions.len(),
            report.diagnostics
        )));
    };
    if row.id != w.id || row.version != w.version || row.digest != w.package_sha256 {
        return Err(mismatch(format!(
            "expected {}@{} {}, observed {}@{} {}",
            w.id, w.version, w.package_sha256, row.id, row.version, row.digest
        )));
    }
    // Core reports the canonical OS-mapped path. Compare it to our own canonical store entry;
    // never resolve or read an arbitrary path supplied by a report (including a network path).
    if let Some(path) = row
        .loaded_path
        .as_ref()
        .filter(|path| *path != &w.installed_entry)
    {
        return Err(mismatch(format!(
            "{} mapped {}, not the verified entry {}",
            w.id,
            path.display(),
            w.installed_entry.display()
        )));
    }
    w.result = Some(row.result);
    w.owner = row.owner.map(|owner| owner.to_string());
    w.retirement = Some(row.retirement.clone());
    w.mapped_entry_sha256.clone_from(&row.entry_sha256);
    w.status = row.status.as_ref().map(|Object(status)| status.clone());
    if row.result != OK {
        return Err(Diagnostic {
            cause: Some(Cause::Abi(row.result)),
            ..mismatch(format!(
                "{} at {}: expected ABI {OK}, observed {}; owner {:?}; diagnostics: {:?}",
                row.id, row.stage, row.result, w.owner, row.diagnostics
            ))
        });
    }
    if report.state != "stopped"
        || !row.execution_authorized
        || row.loaded_path.is_none()
        || !row.initialised
        || !row.activated
        || row.degraded
        || row.state != "retired"
        || row.stage != "retire"
        || row.retirement != "retired"
        || !row.unloaded
        || row.remaining_entries != 0
        || row.in_flight != 0
    {
        return Err(mismatch(format!(
            "{}: host {}, owner {:?}, extension {}/{}, admitted {}, initialised {}, activated {}, degraded {}, loaded {:?}, retirement {}, unloaded {}, {} remaining entries and {} in flight; diagnostics: {:?}",
            row.id,
            report.state,
            row.owner,
            row.state,
            row.stage,
            row.execution_authorized,
            row.initialised,
            row.activated,
            row.degraded,
            row.loaded_path,
            row.retirement,
            row.unloaded,
            row.remaining_entries,
            row.in_flight,
            report.diagnostics
        )));
    }
    if row.entry_sha256.as_deref() != Some(w.binary_sha256.as_str()) {
        return Err(mismatch(format!(
            "{}: host reported entry SHA-256 {:?}, expected {}",
            row.id, row.entry_sha256, w.binary_sha256
        )));
    }
    let owner = row
        .owner
        .filter(|&owner| owner != 0)
        .ok_or_else(|| mismatch("the activated extension has no host-assigned owner"))?;
    let expected: BTreeMap<_, _> = lock
        .providers
        .iter()
        .map(|p| {
            (
                (p.interface.as_str(), p.version.as_str()),
                p.provider.as_str(),
            )
        })
        .collect();
    if report.providers.len() != expected.len() {
        return Err(mismatch(format!(
            "expected {} locked publications, observed {}",
            expected.len(),
            report.providers.len()
        )));
    }
    for Object(p) in &report.providers {
        let version = format!("{}.{}", p.major, p.minor);
        if expected
            .get(&(p.interface.as_str(), version.as_str()))
            .copied()
            != Some(p.id.as_str())
            || p.state != "retired"
            || !p.owner.is_some_and(|id| id != 0 && id != owner)
            || w.providers
                .insert(format!("{}@{}", p.interface, p.major), p.id.clone())
                .is_some()
        {
            return Err(mismatch(format!(
                "unexpected or duplicate host binding {} -> {} {}.{} ({}, owner {:?})",
                p.interface, p.id, p.major, p.minor, p.state, p.owner
            )));
        }
    }
    let mut trace = report.phase_trace.iter().map(String::as_str);
    let phases = ["preparing", "starting"]
        .into_iter()
        .all(|s| trace.by_ref().any(|p| p == s))
        && lock.activation_order.iter().all(|id| {
            trace
                .by_ref()
                .any(|p| p.strip_prefix("activate:") == Some(id.as_str()))
        })
        && ["running", "stopping", "closing"]
            .into_iter()
            .all(|s| trace.by_ref().any(|p| p == s))
        && lock.activation_order.iter().rev().all(|id| {
            trace
                .by_ref()
                .any(|p| p.strip_prefix("retire:") == Some(id.as_str()))
        })
        && trace.next_back() == Some("stopped");
    if !phases {
        return Err(mismatch(format!(
            "host did not activate/retire the locked graph in order: {:?}",
            report.phase_trace
        )));
    }
    if !w
        .status
        .as_ref()
        .is_some_and(|status| status.kind == StatusKind::Status && status.text == case.status)
    {
        return Err(mismatch(format!(
            "{} owner {owner}: case expected status {:?}, observed {:?}",
            row.id, case.status, w.status
        )));
    }
    if let Some(expected) = &case.observation {
        if !row.observations.contains(expected) {
            return Err(mismatch(format!(
                "{} owner {owner}: case expected observation {:?}, observed {:?}",
                row.id, expected, row.observations
            )));
        }
        w.observation = Some(expected.clone());
    }
    Ok(())
}

fn report_bytes(path: &Path) -> Result<Vec<u8>> {
    let malformed = |reason: &str| {
        Diagnostic::new(
            Code::Receipt,
            "host report",
            format!("{}: {reason}", path.display()),
        )
    };
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            malformed("host did not write a fresh report")
        } else {
            Diagnostic::io("host report", path, e)
        }
    })?;
    if !meta.is_file() {
        return Err(malformed("expected a regular host report"));
    }
    fs::read(path).map_err(|e| Diagnostic::io("host report", path, e))
}

fn merge(error: &mut Option<Diagnostic>, next: Diagnostic) {
    if let Some(first) = error {
        first.message.push_str(&format!("; {next}"));
        if first.cause.is_none() {
            first.cause = next.cause;
        }
    } else {
        *error = Some(next);
    }
}

pub(super) fn test(
    run: &mut Run,
    project: Project,
    explicit_host: Option<&Path>,
    report: Option<&Path>,
) -> Result<()> {
    let case = Case::read(&project)?;
    let (receipt, stage) = build::current(&project)?;
    let destination = report.map(report_destination).transpose()?;
    if destination.as_ref().is_some_and(|p| p.starts_with(&stage)) {
        return Err(Diagnostic::new(
            Code::Invalid,
            "report destination",
            "a report may not add files to the verified build stage",
        ));
    }
    let host = host_path(explicit_host)?;
    let dir = new_directory(&project.root.join(OUTPUT).join("runs"), SUITE, SUITE)?;
    let temp = install_scratch(&project, &receipt, &stage)?;
    let object = install(&project, &stage, temp.path(), &receipt)?;
    let entry = canonical(
        object.entry.as_deref().expect("verified native entry"),
        SUITE,
    )?;
    let description = describe(run, &host, &dir)?;
    let lock = lock_profile(&dir, &case, &object, description)?;
    let lock_path = dir.join("sco.lock.json");
    let lock_file = Artifact::read("first-load-lock", lock_path.clone(), SUITE)?;
    let lock_sha256 = lock_file.identity.sha256.clone();
    run.outcome.artifacts.push(lock_file);
    let local = dir.join("host-report.json");
    let mut command = Command::new(&host);
    command
        .current_dir(&dir)
        .arg("--profile")
        .arg(dir.join(MANIFEST))
        .arg("--install-root")
        .arg(temp.path().join("install"))
        .arg("--lock")
        .arg(lock_path)
        .arg("--admit-native")
        .arg(&object.digest)
        .arg("--report")
        .arg(&local);
    let mut error = child(run, SUITE, command, &dir).err();
    let step = run.outcome.steps.last().filter(|s| s.stage == SUITE);
    let Some((step, pid)) = step.and_then(|s| s.pid.map(|pid| (s, pid))) else {
        return Err(error
            .unwrap_or_else(|| Diagnostic::new(Code::Receipt, SUITE, "missing host child step")));
    };
    let normal = error
        .as_ref()
        .is_none_or(|e| e.code == Code::ChildFailed.id());
    if step.state == "unknown" && step.termination.is_none() {
        if let Some(reason) = &mut error {
            reason.message.push_str(&format!(
                "; private install retained at {}",
                temp.path().display()
            ));
        }
        temp.persist();
    }
    let mut witness = Witness {
        suite: SUITE,
        case: case.name.clone(),
        run: 1,
        passed: 0,
        failed: 0,
        inconclusive: 0,
        skipped: 0,
        host_pid: pid,
        host_exit: step.exit_code,
        host_status: step.state,
        host_state: None,
        host_sha256: lock.target.host_sha256.clone(),
        profile: lock.profile.id.clone(),
        lock_sha256,
        id: object.manifest.plugin.id,
        version: object.manifest.plugin.version,
        package_sha256: object.digest,
        installed_entry: entry,
        binary_sha256: receipt.artifact.sha256.clone(),
        mapped_entry_sha256: None,
        expected_status: case.status.clone(),
        status: None,
        expected_observation: case.observation.clone(),
        observation: None,
        owner: None,
        result: None,
        retirement: None,
        providers: BTreeMap::new(),
    };
    let mut delivery_error = None;
    match report_bytes(&local) {
        Ok(bytes) => {
            let mut artifact = Artifact {
                role: "host-report",
                path: local,
                identity: FileId {
                    bytes: bytes.len() as u64,
                    sha256: format!("{:x}", Sha256::digest(&bytes)),
                },
            };
            if normal {
                let observed = serde_json::from_slice::<Object<Report>>(&bytes)
                    .map_err(|e| {
                        Diagnostic::new(
                            Code::Receipt,
                            "host report",
                            format!("{}: {e}", artifact.path.display()),
                        )
                    })
                    .and_then(|Object(report)| observe(&mut witness, report, &case, &lock));
                if let Err(e) = observed {
                    merge(&mut error, e);
                }
            }
            if let Some(path) = destination {
                // The host saw only its private new path. create_new, not an existence check
                // followed by overwrite, decides any race at the requested destination.
                match write_file(&path, &bytes, "publish host report") {
                    Ok(()) => artifact.path = path,
                    Err(e) => delivery_error = Some(e),
                }
            }
            run.outcome.artifacts.push(artifact);
        }
        Err(e) => merge(&mut error, e),
    }
    if error.is_none() {
        match FileId::read(&witness.installed_entry, "post-run entry") {
            Ok(id) if id != receipt.artifact => merge(
                &mut error,
                Diagnostic::new(
                    Code::Artifact,
                    "post-run entry",
                    "installed entry changed during the host run",
                ),
            ),
            Ok(_) => {}
            Err(e) => merge(&mut error, e),
        }
    }
    witness.passed = u32::from(error.is_none());
    witness.failed = u32::from(
        error
            .as_ref()
            .is_some_and(|e| e.code == Code::Observation.id() || e.code == Code::ChildFailed.id()),
    );
    witness.inconclusive = witness.run - witness.passed - witness.failed;
    run.outcome.first_load = Some(witness);
    if let Some(e) = delivery_error {
        merge(&mut error, e);
    }
    if let Some(e) = error {
        return Err(e);
    }
    run.outcome
        .evidence
        .extend(["tests-executed", "synthetic-observed"]);
    Ok(())
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[test]
#[ignore = "requires SCO_HOST pointing to a built sco-host.exe"]
fn installed_first_load_replays_after_fixture_stage_removal() {
    use crate::{Action, Execution, NewProject, Outcome, ProjectRequest};
    use std::time::Instant;

    let fixture = Scratch::new(&env::temp_dir(), "sco-native-replay", SUITE).unwrap();
    let root = fixture.path().join("author-replay");
    let new = crate::new_project(NewProject {
        dest: root.clone(),
        id: None,
        sdk: Some(Path::new(env!("CARGO_MANIFEST_DIR")).with_file_name("sco-sdk")),
        capabilities: vec![],
        execution: Execution::default(),
    });
    assert!(new.ok, "{:?}", new.diagnostics);
    let built = crate::build(ProjectRequest {
        project: root.clone(),
        sdk: None,
        execution: Execution::default(),
    });
    assert!(built.ok, "{:?}", built.diagnostics);
    let execution = Execution::default();
    let mut run = Run {
        deadline: Instant::now() + std::time::Duration::from_secs(execution.timeout_secs),
        outcome: Outcome::new(Action::Test, root, None, execution),
    };
    let project = crate::project::inspect(&mut run).unwrap();
    let (receipt, built_stage) = build::current(&project).unwrap();

    // Only this second source stage is disposable. The real build stage is not a
    // prerequisite of the replay, nor are the private copies used to pack the archive.
    let staged_fixture = fixture.path().join("replay stage");
    let staged_entry = staged_fixture.join(project.entry());
    fs::create_dir_all(staged_entry.parent().unwrap()).unwrap();
    fs::copy(built_stage.join(MANIFEST), staged_fixture.join(MANIFEST)).unwrap();
    fs::copy(built_stage.join(project.entry()), &staged_entry).unwrap();
    let temp = install_scratch(&project, &receipt, &built_stage).unwrap();
    let installed = install(&project, &staged_fixture, temp.path(), &receipt).unwrap();
    let entry = canonical(installed.entry.as_deref().unwrap(), SUITE).unwrap();
    fs::remove_dir_all(&staged_fixture).unwrap();
    assert!(!staged_entry.exists());
    assert!(!temp.path().join("stage").exists());
    assert!(!temp.path().join("extension.sco").exists());
    assert!(!entry.starts_with(&receipt.cargo_target));
    assert!(!entry.starts_with(canonical(&project.root.join(OUTPUT), SUITE).unwrap()));
    assert!(built_stage.join(project.entry()).is_file());

    let host = host_path(Some(Path::new(&env::var_os("SCO_HOST").unwrap()))).unwrap();
    let dir = new_directory(fixture.path(), "host", SUITE).unwrap();
    let case = Case::read(&project).unwrap();
    let description = describe(&mut run, &host, &dir).unwrap();
    lock_profile(&dir, &case, &installed, description).unwrap();
    let report_path = dir.join("independent-host-report.json");
    let result = Command::new(&host)
        .current_dir(&dir)
        .arg("--profile")
        .arg(dir.join(MANIFEST))
        .arg("--install-root")
        .arg(temp.path().join("install"))
        .arg("--lock")
        .arg(dir.join("sco.lock.json"))
        .arg("--admit-native")
        .arg(&installed.digest)
        .arg("--report")
        .arg(&report_path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = read_json(&report_path, SUITE).unwrap();
    let row = &report["extensions"][0];
    assert_eq!(report["state"], "stopped");
    assert_eq!(row["digest"], installed.digest);
    assert_eq!(row["entry_sha256"], receipt.artifact.sha256);
    assert_eq!(Path::new(row["loaded_path"].as_str().unwrap()), entry);
    assert_eq!(row["status"]["text"], "hello.ready=ready");
    assert_eq!(row["retirement"], "retired");
    assert_eq!(row["unloaded"], true);
}
