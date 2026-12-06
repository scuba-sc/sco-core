// SPDX-License-Identifier: GPL-3.0-only
use super::files::{canonical, read_json, work_area, write_file, Artifact, FileId, Scratch};
use super::project::{cargo, Project};
use super::{
    process, Code, Diagnostic, Result, Run, MANIFEST, OUTPUT, SDK_VERSION, TARGET, TRIPLE,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

const RECEIPT_SCHEMA: u32 = 2;

#[derive(Deserialize, Serialize)]
pub(super) struct Receipt {
    schema: u32,
    id: String,
    version: String,
    stage: String,
    entry: String,
    sdk: PathBuf,
    sdk_version: String,
    target: String,
    rust_target: String,
    profile: String,
    cargo: String,
    #[serde(default)]
    pub(super) cargo_target: PathBuf,
    #[serde(default)]
    pub(super) cargo_outputs: [PathBuf; 2],
    cargo_artifact: PathBuf,
    inputs: BTreeMap<PathBuf, FileId>,
    compiler_inputs: BTreeMap<PathBuf, FileId>,
    pub(super) artifact: FileId,
}

impl Receipt {
    pub(super) fn manifest_id(&self, project: &Project) -> &FileId {
        self.inputs
            .get(&project.root.join(MANIFEST))
            .expect("verified current manifest")
    }
}

fn inputs(project: &Project) -> Result<BTreeMap<PathBuf, FileId>> {
    // Cargo selects the manifests/entry points; compiler_inputs supplies the transitive list
    // actually read by rustc. Uncompiled tests or unrelated files in src/ are not inputs.
    let mut paths = BTreeSet::new();
    paths.insert(project.root.join(MANIFEST));
    paths.insert(project.cargo_lock.clone());
    paths.extend(project.sdk_source_receipt.iter().cloned());
    for pkg in &project.locals {
        paths.insert(canonical(&pkg.manifest_path, "source identity")?);
        for target in pkg.targets.iter().filter(|t| t.build_input()) {
            paths.insert(canonical(&target.src_path, "source identity")?);
        }
    }
    paths
        .into_iter()
        .map(|path| {
            let id = FileId::read(&path, "source identity")?;
            Ok((path, id))
        })
        .collect()
}

// The compiler is the authority on which extra files mattered, but not on when to read
// them. Capture candidates before Cargo runs; only files named in dep-info enter the receipt.
fn compiler_snapshot(
    project: &Project,
    known: &BTreeMap<PathBuf, FileId>,
    cache: &Path,
) -> Result<BTreeMap<PathBuf, FileId>> {
    let mut exclude = vec![canonical(&project.root.join(OUTPUT), "build output")?];
    for path in project
        .cargo_outputs
        .iter()
        .map(PathBuf::as_path)
        .chain(std::iter::once(cache))
    {
        match fs::canonicalize(path) {
            Ok(path) => exclude.push(path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Diagnostic::io("cargo output", path, e)),
        }
    }
    let roots: BTreeSet<_> = project
        .locals
        .iter()
        .map(|package| {
            canonical(
                package
                    .manifest_path
                    .parent()
                    .expect("Cargo package directory"),
                "compiler input snapshot",
            )
        })
        .collect::<Result<_>>()?;
    let mut directories: Vec<_> = roots
        .iter()
        .filter(|root| !root.ancestors().skip(1).any(|p| roots.contains(p)))
        .cloned()
        .collect();
    let mut snapshot = BTreeMap::new();
    while let Some(directory) = directories.pop() {
        let dir = fs::read_dir(&directory)
            .map_err(|e| Diagnostic::io("compiler input snapshot", &directory, e))?;
        for member in dir {
            let member =
                member.map_err(|e| Diagnostic::new(Code::Io, "compiler input snapshot", e))?;
            let path = member.path();
            let kind = member
                .file_type()
                .map_err(|e| Diagnostic::io("compiler input snapshot", &path, e))?;
            if kind.is_dir() && member.file_name() != ".git" && !exclude.contains(&path) {
                directories.push(path);
            } else if kind.is_file() && !known.contains_key(&path) {
                // An unreadable candidate need not fail an unrelated build; if rustc
                // reports it, it will have no attributable earlier identity.
                if let Ok(id) = FileId::read(&path, "compiler input snapshot") {
                    snapshot.insert(path, id);
                }
            }
        }
    }
    Ok(snapshot)
}

fn unattributed_input(path: &Path, stage: &'static str, problem: &str) -> Diagnostic {
    Diagnostic::new(
        Code::Mismatch,
        stage,
        format_args!(
            "compiler input {} {problem}; run sco build again",
            path.display()
        ),
    )
}

fn verify_compiler_input(path: &Path, id: &FileId, stage: &'static str) -> Result<()> {
    if !FileId::read(path, "cargo input").is_ok_and(|current| current == *id) {
        return Err(unattributed_input(path, stage, "changed or disappeared"));
    }
    Ok(())
}

fn compiler_path(path: &Path) -> Result<PathBuf> {
    const STAGE: &str = "cargo dep-info";
    // A path that can be retargeted is not evidence that rustc opened the same
    // file as the post-build check, even if both possible targets were in the snapshot.
    for component in path.ancestors() {
        let meta = fs::symlink_metadata(component).map_err(|_| {
            unattributed_input(path, STAGE, "could not be identified after Cargo ran")
        })?;
        if meta.file_type().is_symlink() {
            return Err(unattributed_input(path, STAGE, "uses a linked source path"));
        }
    }
    fs::canonicalize(path)
        .map_err(|_| unattributed_input(path, STAGE, "could not be identified after Cargo ran"))
}

// Cargo emits a Make-style .d beside the requested cdylib. In particular, include_bytes!
// inputs need not live in src/. Windows drive colons and path separators are not delimiters.
fn compiler_inputs(
    root: &Path,
    library: &Path,
    known: &BTreeMap<PathBuf, FileId>,
    snapshot: &BTreeMap<PathBuf, FileId>,
) -> Result<BTreeMap<PathBuf, FileId>> {
    let path = library.with_extension("d");
    let dep_info =
        fs::read_to_string(&path).map_err(|e| Diagnostic::io("cargo dep-info", &path, e))?;
    let (_, dependencies) = dep_info.trim_end().split_once(": ").ok_or_else(|| {
        Diagnostic::new(
            Code::Receipt,
            "cargo dep-info",
            format_args!("missing dependency rule in {}", path.display()),
        )
    })?;
    let mut extra = BTreeMap::new();
    let mut word = String::new();
    let mut chars = dependencies.chars().chain(std::iter::once(' ')).peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.next_if_eq(&' ').is_some() {
            word.push(' ');
        } else if c.is_ascii_whitespace() {
            if !word.is_empty() {
                let path = compiler_path(&root.join(&word))?;
                if !known.contains_key(&path) && !extra.contains_key(&path) {
                    let id = snapshot.get(&path).ok_or_else(|| {
                        unattributed_input(
                            &path,
                            "cargo dep-info",
                            "had no identity captured before Cargo ran",
                        )
                    })?;
                    verify_compiler_input(&path, id, "cargo dep-info")?;
                    extra.insert(path, id.clone());
                }
                word.clear();
            }
        } else {
            word.push(c);
        }
    }
    Ok(extra)
}

#[derive(Deserialize)]
struct Message {
    reason: String,
    manifest_path: Option<PathBuf>,
    target: Option<Target>,
    #[serde(default)]
    filenames: Vec<PathBuf>,
}
#[derive(Deserialize)]
struct Target {
    name: String,
    crate_types: Vec<String>,
}

fn cargo_output(project: &Project, messages: &Path) -> Result<PathBuf> {
    let manifest = project.root.join("Cargo.toml");
    let file = File::open(messages).map_err(|e| Diagnostic::io("cargo artifact", messages, e))?;
    let mut input = BufReader::new(file);
    let mut line = Vec::new();
    let mut found = None;
    while input
        .read_until(b'\n', &mut line)
        .map_err(|e| Diagnostic::io("cargo artifact", messages, e))?
        != 0
    {
        let msg: Message = serde_json::from_slice(&line)
            .map_err(|e| Diagnostic::new(Code::Receipt, "cargo artifact", e))?;
        line.clear();
        let (Some(target), Some(path)) = (msg.target, msg.manifest_path) else {
            continue;
        };
        if msg.reason != "compiler-artifact"
            || target.name != project.lib
            || !target.crate_types.iter().any(|kind| kind == "cdylib")
            || canonical(&path, "cargo artifact")? != manifest
        {
            continue;
        }
        for path in msg
            .filenames
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")))
        {
            if found.replace(path).is_some() {
                return Err(Diagnostic::new(
                    Code::Artifact,
                    "cargo artifact",
                    "Cargo reported multiple matching DLLs",
                ));
            }
        }
    }
    found.ok_or_else(|| {
        Diagnostic::new(
            Code::Artifact,
            "cargo artifact",
            format_args!(
                "Cargo did not report a DLL for {} in {}",
                project.lib,
                manifest.display()
            ),
        )
    })
}

fn windows_x64_dll(path: &Path) -> Result<()> {
    let header = || -> io::Result<bool> {
        let mut file = File::open(path)?;
        let mut dos = [0u8; 64];
        file.read_exact(&mut dos)?;
        if &dos[..2] != b"MZ" {
            return Ok(false);
        }
        let offset = u32::from_le_bytes(dos[60..].try_into().expect("four bytes"));
        file.seek(SeekFrom::Start(u64::from(offset)))?;
        let mut pe = [0u8; 26];
        file.read_exact(&mut pe)?;
        Ok(&pe[..4] == b"PE\0\0"
            && u16::from_le_bytes([pe[4], pe[5]]) == 0x8664
            && u16::from_le_bytes([pe[20], pe[21]]) >= 2
            && u16::from_le_bytes([pe[22], pe[23]]) & 0x2000 != 0
            && u16::from_le_bytes([pe[24], pe[25]]) == 0x20b)
    };
    match header() {
        Ok(true) => Ok(()),
        Ok(false) => Err(Diagnostic::new(
            Code::Artifact,
            "static target",
            format_args!("{} is not a PE32+ x86-64 DLL", path.display()),
        )),
        Err(e) => Err(Diagnostic::new(
            Code::Artifact,
            "static target",
            format_args!("{}: {e}", path.display()),
        )),
    }
}

pub(super) fn build(run: &mut Run, project: Project) -> Result<()> {
    let before = inputs(&project)?;
    let output = project.root.join(OUTPUT);
    let path = output.join("build.json");
    if path
        .try_exists()
        .map_err(|e| Diagnostic::io("build receipt", &path, e))?
        && !read_json::<Receipt>(&path, "build receipt")
            .is_ok_and(|r| matches!(r.schema, 1 | RECEIPT_SCHEMA))
    {
        return Err(Diagnostic::new(
            Code::Collision,
            "build receipt",
            format_args!(
                "{} is not a build receipt; move it before building",
                path.display()
            ),
        ));
    }
    let work = Scratch::new(&output, "build", "build generation")?;
    let temp = work.path();
    let mut version = cargo();
    version.current_dir(&project.root).arg("--version");
    let version = process::child(run, "cargo-version", version, temp)?;
    let version =
        fs::read_to_string(&version).map_err(|e| Diagnostic::io("cargo version", &version, e))?;
    // Unrelated projects may use the same Cargo target name. Give each source root its own
    // output inside the caller's build directory instead of selecting a pre-existing DLL by name.
    let external_cache = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => !project
            .root
            .starts_with(canonical(Path::new(&dir), "cargo target directory")?),
        None => false,
    };
    let cache = if external_cache {
        let root_key = Sha256::digest(project.root.as_os_str().as_encoded_bytes());
        work_area()?.join(format!("{root_key:x}"))
    } else {
        output.join("cargo")
    };
    let snapshot = compiler_snapshot(&project, &before, &cache)?;
    let mut command = cargo();
    command
        .current_dir(&project.root)
        .args([
            "build",
            "--locked",
            "--offline",
            "--release",
            "--lib",
            "--target",
            TRIPLE,
            "--message-format=json-render-diagnostics",
            "--target-dir",
        ])
        .arg(&cache)
        .arg("--manifest-path")
        .arg(project.root.join("Cargo.toml"));
    let stdout = process::child(run, "cargo-build", command, temp)?;
    let library = cargo_output(&project, &stdout)?;
    let compiler_inputs = compiler_inputs(&project.root, &library, &before, &snapshot)?;
    let stage = temp.join("stage");
    let entry = stage.join(project.entry());
    let parent = entry.parent().expect("validated payload entry");
    fs::create_dir_all(parent).map_err(|e| Diagnostic::io("build stage", parent, e))?;
    let manifest = stage.join(MANIFEST);
    fs::copy(project.root.join(MANIFEST), &manifest)
        .map_err(|e| Diagnostic::io("build stage", &manifest, e))?;
    fs::copy(&library, &entry).map_err(|e| {
        Diagnostic::new(
            Code::Artifact,
            "cargo artifact",
            format_args!("staging {}: {e}", library.display()),
        )
    })?;
    windows_x64_dll(&entry)?;
    if inputs(&project)? != before
        || before.get(&project.root.join(MANIFEST))
            != Some(&FileId::read(&manifest, "build stage")?)
    {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "build receipt",
            "project inputs changed during build; run sco build again",
        ));
    }
    let binary = Artifact::read("native-entry", entry, "build stage")?;
    if FileId::read(&library, "cargo artifact")? != binary.identity {
        return Err(Diagnostic::new(
            Code::Artifact,
            "build stage",
            "staged DLL differs from Cargo's selected output",
        ));
    }
    let receipt = Receipt {
        compiler_inputs,
        schema: RECEIPT_SCHEMA,
        id: project.manifest.plugin.id.clone(),
        version: project.manifest.plugin.version.clone(),
        stage: temp
            .file_name()
            .expect("generated directory")
            .to_str()
            .expect("ASCII generation")
            .into(),
        entry: project.entry().into(),
        sdk: project.sdk,
        sdk_version: SDK_VERSION.into(),
        target: TARGET.into(),
        rust_target: TRIPLE.into(),
        profile: "release".into(),
        cargo: version.trim().into(),
        cargo_target: canonical(&cache, "cargo target")?,
        cargo_outputs: project.cargo_outputs,
        cargo_artifact: library,
        inputs: before,
        artifact: binary.identity.clone(),
    };
    let encoded = serde_json::to_vec_pretty(&receipt)
        .map_err(|e| Diagnostic::new(Code::Receipt, "build receipt", e))?;
    let pending = temp.join("pending-receipt.json");
    write_file(&pending, encoded, "build receipt")?;
    fs::rename(&pending, &path)
        .map_err(|e| Diagnostic::io("publishing build receipt", &path, e))?;
    // Readers holding an older receipt retain a valid generation. No in-place mutation of its DLL.
    work.persist();
    run.outcome.artifacts.push(binary);
    run.outcome
        .artifacts
        .push(Artifact::read("staged-manifest", manifest, "build stage")?);
    run.outcome
        .artifacts
        .push(Artifact::read("build-receipt", path, "build receipt")?);
    run.outcome.evidence.push("artifact-built");
    Ok(())
}

// Verify the *set* of emitted members as well as their identities: an extra payload must
// not silently become part of the archive merely because the main DLL still matches.
fn verified_members(
    directory: &Path,
    relative: &Path,
    expected: &mut BTreeMap<PathBuf, &FileId>,
) -> Result<()> {
    let fail = |message: &dyn std::fmt::Display| {
        Diagnostic::new(
            Code::Artifact,
            "staged output",
            format_args!("{}: {message}", directory.display()),
        )
    };
    for member in fs::read_dir(directory).map_err(|e| fail(&e))? {
        let member = member.map_err(|e| fail(&e))?;
        let rel = relative.join(member.file_name());
        let ty = member.file_type().map_err(|e| fail(&e))?;
        if ty.is_dir()
            && expected
                .keys()
                .any(|path| path.starts_with(&rel) && path != &rel)
        {
            verified_members(&member.path(), &rel, expected)?;
        } else if let Some(identity) = ty.is_file().then(|| expected.remove(&rel)).flatten() {
            if FileId::read(&member.path(), "staged output").map_err(|e| fail(&e))? != *identity {
                return Err(fail(&format_args!(
                    "{} differs from the build receipt",
                    rel.display()
                )));
            }
        } else {
            return Err(fail(&format_args!(
                "unexpected staged member {}",
                rel.display()
            )));
        }
    }
    Ok(())
}

pub(super) fn current(project: &Project) -> Result<(Receipt, PathBuf)> {
    let output = project.root.join(OUTPUT);
    let path = output.join("build.json");
    if !path
        .try_exists()
        .map_err(|e| Diagnostic::io("build receipt", &path, e))?
    {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "build receipt",
            format_args!("no current build at {}; run sco build", path.display()),
        ));
    }
    let r: Receipt = read_json(&path, "build receipt")?;
    if r.schema != RECEIPT_SCHEMA
        || r.id != project.manifest.plugin.id
        || r.version != project.manifest.plugin.version
        || r.entry != project.entry()
        || r.sdk != project.sdk
        || r.sdk_version != SDK_VERSION
        || r.target != TARGET
        || r.rust_target != TRIPLE
        || r.profile != "release"
        || !r.cargo_target.is_absolute()
        || r.cargo_outputs.iter().any(|path| !path.is_absolute())
        || r.inputs != inputs(project)?
    {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "build receipt",
            "build no longer matches project, SDK or target; run sco build",
        ));
    }
    for (path, expected) in &r.compiler_inputs {
        verify_compiler_input(path, expected, "build receipt")?;
    }
    let mut components = Path::new(&r.stage).components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return Err(Diagnostic::new(
            Code::Receipt,
            "build receipt",
            "invalid relative build generation",
        ));
    }
    let stage = output.join(&r.stage).join("stage");
    let manifest = r
        .inputs
        .get(&project.root.join(MANIFEST))
        .expect("checked current inputs");
    let mut members = BTreeMap::from([
        (PathBuf::from(MANIFEST), manifest),
        (PathBuf::from(&r.entry), &r.artifact),
    ]);
    verified_members(&stage, Path::new(""), &mut members)?;
    if let Some(missing) = members.keys().next() {
        return Err(Diagnostic::new(
            Code::Artifact,
            "staged output",
            format_args!("missing {}; rebuild", stage.join(missing).display()),
        ));
    }
    Ok((r, stage))
}

pub(super) fn check(run: &mut Run, project: Project, built: bool) -> Result<()> {
    if built {
        let (receipt, stage) = current(&project)?;
        let path = stage.join(&receipt.entry);
        windows_x64_dll(&path)?;
        run.outcome.artifacts.push(Artifact {
            role: "checked-native-entry",
            path,
            identity: receipt.artifact,
        });
    }
    run.outcome.artifacts.push(Artifact::read(
        "source-manifest",
        project.root.join(MANIFEST),
        "static check",
    )?);
    run.outcome.artifacts.push(Artifact::read(
        "cargo-lock",
        project.cargo_lock,
        "static check",
    )?);
    run.outcome.evidence.push("static-checked");
    Ok(())
}
