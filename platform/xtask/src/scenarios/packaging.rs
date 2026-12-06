// SPDX-License-Identifier: GPL-3.0-only

use crate::receipt::Subcases;
use crate::support::{
    build::cargo, host, install::stage_built, require, successful, workspace_root, Explain,
    Failure, Result, Suite,
};
use sco_package::{pack, read_manifest, resolve, sha256_file, Candidate, Store};
use std::collections::BTreeMap;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const CASES: &[(&str, &str)] = &[
    ("archive-bytes-identical", "true"),
    ("tampered-archive", "PKG-016"),
    ("tamper-published-object", "false"),
    ("missing-locked-object", "PKG-015"),
    ("remaining-build-outputs", "0"),
    ("installed-load-path", "payload/hello_rust.dll"),
    ("cargo-directory-containing-load", "none"),
];

struct OriginalBuild(PathBuf);
impl OriginalBuild {
    fn remove(mut self) -> Result<PathBuf> {
        let path = std::mem::take(&mut self.0);
        fs::remove_dir_all(&path).explain("removing original Cargo output before launch")?;
        Ok(path)
    }
}
impl Drop for OriginalBuild {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// The suite shares its usual build artifacts. This case needs a *real* Cargo target that can
/// be removed altogether before launch without interfering with later cases or concurrent pilots.
fn original_build(suite: &Suite, project: &Path) -> Result<(OriginalBuild, PathBuf)> {
    let target = (0_u32..)
        .find_map(|n| {
            let path = suite
                .builds
                .target_dir()
                .join(format!("package-original-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => Some(Ok(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .ok_or_else(|| Failure::new("no private Cargo output directory"))?
        .explain("creating private Cargo output")?;
    let target = OriginalBuild(fs::canonicalize(target).explain("resolving private Cargo output")?);
    let output = Command::new(cargo())
        .current_dir(project)
        .env("CARGO_TARGET_DIR", &target.0)
        .env("CARGO_BUILD_BUILD_DIR", &target.0)
        .args([
            "build",
            "--locked",
            "--lib",
            "--message-format=json-render-diagnostics",
        ])
        .output()
        .explain("starting private extension build")?;
    let output = successful(output, "private cargo build --locked --lib")?;
    let mut library = None;
    for line in output
        .stdout
        .split(|&b| b == b'\n')
        .filter(|s| !s.is_empty())
    {
        let row: serde_json::Value =
            serde_json::from_slice(line).explain("reading private Cargo artifact message")?;
        if row["reason"] != "compiler-artifact" || row["target"]["name"] != "hello_rust" {
            continue;
        }
        for name in row["filenames"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str())
        {
            let p = Path::new(name);
            if p.file_name().is_some_and(|n| n == "hello_rust.dll") {
                let dll = fs::canonicalize(p).explain("resolving private DLL")?;
                require(
                    dll.starts_with(&target.0) && library.replace(dll).is_none(),
                    "private build did not yield a unique DLL in its target directory",
                )?;
            }
        }
    }
    Ok((
        target,
        library.ok_or_else(|| Failure::new("private Cargo build reported no hello_rust.dll"))?,
    ))
}

fn identical(first: &Path, second: &Path) -> Result<bool> {
    let mut a = File::open(first).explain("opening first archive")?;
    let mut b = File::open(second).explain("opening second archive")?;
    let mut left = a.metadata().explain("sizing first archive")?.len();
    if left != b.metadata().explain("sizing second archive")?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = ([0; 8192], [0; 8192]);
    while left != 0 {
        let n = left.min(x.len() as u64) as usize;
        a.read_exact(&mut x[..n]).explain("reading first archive")?;
        b.read_exact(&mut y[..n])
            .explain("reading second archive")?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}

/// Cargo can put the host's intermediate artifacts outside its target directory. Ask Cargo
/// for the effective paths, including any build-dir template expanded for this workspace.
fn host_build_roots(suite: &Suite) -> Result<(PathBuf, Option<PathBuf>)> {
    #[derive(serde::Deserialize)]
    struct Directories {
        target_directory: PathBuf,
        build_directory: PathBuf,
    }
    let output = Command::new(cargo())
        .current_dir(workspace_root())
        .env("CARGO_TARGET_DIR", suite.builds.target_dir())
        .args([
            "metadata",
            "--locked",
            "--no-deps",
            "--format-version=1",
            "--manifest-path",
            "platform/crates/sco-host-headless/Cargo.toml",
        ])
        .output()
        .explain("querying host Cargo build directories")?;
    let output = successful(output, "cargo metadata for the host")?;
    let dirs: Directories =
        serde_json::from_slice(&output.stdout).explain("reading Cargo build directories")?;
    let separate = (dirs.build_directory != dirs.target_directory)
        .then(|| {
            fs::canonicalize(dirs.build_directory)
                .explain("resolving separate Cargo build directory")
        })
        .transpose()?;
    Ok((
        fs::canonicalize(dirs.target_directory).explain("resolving Cargo target directory")?,
        separate,
    ))
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let root = suite.scenario("packaging")?;
    let project = workspace_root().join("platform/examples/hello-rust");
    let (original, library) = original_build(suite, &project)?;
    let stage = root.directory().join("author-stage");
    let manifest = stage_built(&stage, &project, &library)?;
    let first = root.directory().join("first.sco.zip");
    let second = root.directory().join("second.sco.zip");
    let pin = pack(&stage, &first).explain("first archive build")?;
    let other = pack(&stage, &second).explain("second archive build")?;
    cases.verify(
        "archive-bytes-identical",
        identical(&first, &second)?,
        || {
            require(
                pin == other
                    && sha256_file(&first).explain("hashing first archive")? == pin.sha256
                    && sha256_file(&second).explain("hashing second archive")? == pin.sha256,
                "rebuilt archive did not match both independent SHA-256 measurements",
            )
        },
    )?;

    // Change one byte without changing length. A length-only verifier must not pass.
    let mut changed = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&second)
        .explain("opening alternate archive for corruption test")?;
    changed
        .seek(SeekFrom::End(-1))
        .explain("seeking to trailer")?;
    let mut byte = [0];
    changed
        .read_exact(&mut byte)
        .explain("reading trailer byte")?;
    changed
        .seek(SeekFrom::End(-1))
        .explain("seeking to changed byte")?;
    changed
        .write_all(&[byte[0] ^ 1])
        .explain("changing archive after build")?;
    drop(changed);
    let store = Store::new(root.install_root());
    let rejected_install = store.install_archive(&second, &pin);
    let install_code = rejected_install
        .as_ref()
        .map_or_else(|e| e.code(), |_| "installed");
    let tamper = cases.observe("tampered-archive", install_code);
    let objects = root.install_root().join("store/sha256");
    let published = objects.try_exists().explain("checking object directory")?
        && fs::read_dir(&objects)
            .explain("checking published objects")?
            .next()
            .transpose()
            .explain("reading published object entry")?
            .is_some();
    tamper.and(cases.observe("tamper-published-object", published))?;

    let profile_path = host::write_profile(
        root.directory(),
        "packaging",
        "sco-host",
        &BTreeMap::from([
            ("hello-rust", "1.0.0"),
            ("sim-fixture", "1.0.0"),
            ("standard-kv", "1.0.0"),
        ]),
        &host::FIXTURE.iter().copied().collect(),
        &Default::default(),
    )?;
    let profile = read_manifest(&profile_path).explain("parsing profile")?;
    let executable = suite.host()?;
    let desc = suite.description(true)?;
    let mut candidates: Vec<_> = desc
        .builtins
        .iter()
        .cloned()
        .map(|manifest| Candidate {
            manifest,
            pin: None,
        })
        .collect();
    candidates.push(Candidate {
        manifest,
        pin: Some(pin.clone()),
    });
    let lock = root.directory().join("sco.lock.json");
    resolve(&profile, &desc.target, &candidates)
        .explain("resolving exact launch inputs")?
        .write_new(&lock)
        .explain("writing canonical lock")?;
    let failed_path = root.directory().join("before-install.json");
    let mut rejected = Command::new(executable);
    rejected
        .current_dir(root.directory())
        .arg("--profile")
        .arg(&profile_path)
        .arg("--lock")
        .arg(&lock)
        .arg("--install-root")
        .arg(root.install_root())
        .arg("--admit-native")
        .arg(&pin.sha256)
        .arg("--report")
        .arg(&failed_path);
    let rejected_exit = host::launch(rejected, root.directory())?;
    let report: Result<sco_runtime::RunReport> = File::open(&failed_path)
        .explain("opening refusal report")
        .and_then(|file| serde_json::from_reader(file).explain("reading refusal report"));
    // PackageError is rendered as "code: message" in the child's diagnostic. The exit code
    // is checked independently and never becomes a fabricated package observation.
    let diagnostic = report.as_ref().ok().and_then(|r| r.diagnostics.first());
    let host_code = diagnostic
        .map(|text| {
            text.split_once(": ")
                .map_or(text.as_str(), |(code, _)| code)
        })
        .unwrap_or("not observed")
        .to_owned();
    let names_pin = diagnostic.is_some_and(|message| message.contains(&pin.sha256));
    cases.verify("missing-locked-object", &host_code, || {
        let report = report?;
        require(
            rejected_exit.code() == Some(1)
                && report.schema == 1
                && report.profile == profile.plugin.id
                && report.state == "failed"
                && report.extensions.is_empty()
                && report.providers.is_empty()
                && report.phase_trace == ["preparing", "failed"]
                && names_pin,
            format_args!(
                "host did not refuse the missing pinned object before loading: status {}, diagnostics {:?}",
                rejected_exit, report.diagnostics
            ),
        )
    })?;

    let installed = store
        .install_archive(&first, &pin)
        .explain("installing authentic archive")?;
    let original_path = original.remove()?;
    fs::remove_dir_all(&stage).explain("removing all staged DLLs before launch")?;
    let unpack = root.install_root().join("staging");
    if unpack.try_exists().explain("checking installer staging")? {
        fs::remove_dir_all(&unpack).explain("removing installer staging before launch")?;
    }
    fs::remove_file(&first).explain("removing original transport before replay")?;
    fs::remove_file(&second).explain("removing rejected transport")?;
    let mut remaining = 0;
    for path in [&original_path, &library, &stage, &unpack, &first, &second] {
        remaining += usize::from(
            path.try_exists()
                .explain(format_args!("checking removal of {}", path.display()))?,
        );
    }
    cases.observe("remaining-build-outputs", remaining)?;
    let object =
        fs::canonicalize(objects.join(&pin.sha256)).explain("resolving pinned store object")?;
    let (cargo, separate_build) = host_build_roots(suite)?;
    let positive = root.run_locked(&profile_path, &lock, &[&pin.sha256])?;
    let row = host::hello(&positive)?;
    let actual = row
        .loaded_path
        .as_deref()
        .ok_or_else(|| Failure::new("host omitted loaded path"))?;
    let entry = actual
        .strip_prefix(&object)
        .unwrap_or(actual)
        .to_string_lossy()
        .replace('\\', "/");
    let load = cases.verify_extension("installed-load-path", entry, row, || {
        host::mapped_entry(row, &installed)?;
        require(
            row.digest == pin.sha256,
            "host reported the wrong locked object digest",
        )
    });
    let containing = [&original_path, &cargo]
        .into_iter()
        .chain(separate_build.as_ref())
        .find(|dir| actual.starts_with(dir));
    let outside = cases.observe(
        "cargo-directory-containing-load",
        containing.map_or_else(|| "none".to_owned(), |dir| dir.display().to_string()),
    );
    load.and(outside)?;
    Ok(format!(
        "Two builds produced {} identical archive bytes (SHA-256 {}); the tampered archive returned {install_code} without publishing an object, the child returned {host_code} without loading an extension, and after removing the build and staging outputs the locked host loaded {} (entry SHA-256 {}) and retired hello-rust.",
        pin.bytes,
        pin.sha256,
        actual.display(),
        row.entry_sha256.as_deref().ok_or_else(|| Failure::new("host omitted the mapped entry digest"))?
    ))
}
