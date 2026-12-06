// SPDX-License-Identifier: GPL-3.0-only
mod kit;
mod starter;
pub(super) use starter::scaffold;

use super::files::{canonical, existing_file, read_json, read_toml, work_area, Scratch};
use super::{process, Code, Diagnostic, Result, Run, MANIFEST, SDK_VERSION, TARGET, TRIPLE};
use sco_contracts::{Contract, INVENTORY, KV};
use sco_package::{interface_matches, platform_matches, read_manifest, Kind, Manifest};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

pub(super) fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| {
        let built_with = env!("CARGO");
        OsString::from(if Path::new(built_with).is_file() {
            built_with
        } else {
            "cargo"
        })
    }))
}
fn sdk_dir(path: &Path) -> Result<PathBuf> {
    // An explicit path can name the crate directly, a staged SDK, or the source checkout.
    for rel in [
        "sco-sdk",
        kit::SDK,
        "",
        "rust/sco-sdk",
        "crates/sco-sdk",
        "platform/crates/sco-sdk",
    ] {
        let dir = path.join(rel);
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file() {
            let cargo: toml::Table = read_toml(&manifest, "sdk")?;
            if cargo
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                == Some("sco-sdk")
            {
                existing_file(&dir.join("src/lib.rs"), "sdk")?;
                return canonical(&dir, "sdk");
            }
        }
    }
    Err(Diagnostic::new(
        Code::Missing,
        "sdk",
        format_args!(
            "no Rust sco-sdk crate at {}; pass --sdk <crate-or-kit>",
            path.display()
        ),
    ))
}
fn select_sdk(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return sdk_dir(path);
    }
    if let Some(path) = env::var_os("SCO_SDK") {
        return sdk_dir(Path::new(&path));
    }
    let exe = env::current_exe().map_err(|e| Diagnostic::new(Code::Io, "sdk", e))?;
    if let Some(kit) = exe
        .parent()
        .filter(|kit| kit.join("rust/sco-sdk/Cargo.toml").is_file())
    {
        return sdk_dir(kit);
    }
    // Development default; the source is copied into each generated project.
    sdk_dir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .with_file_name("sco-sdk")
            .as_path(),
    )
}
fn contract(id: &str, range: &str) -> Result<&'static Contract> {
    [&KV, &INVENTORY]
        .into_iter()
        .find(|c| c.id == id && interface_matches(range, c.major, c.minor))
        .ok_or_else(|| {
            Diagnostic::new(
                Code::Invalid,
                "contract",
                format_args!("{id}@{range} has no matching contract in the selected pilot SDK"),
            )
        })
}

pub(super) struct Project {
    pub(super) root: PathBuf,
    pub(super) cargo_lock: PathBuf,
    pub(super) cargo_outputs: [PathBuf; 2],
    pub(super) manifest: Manifest,
    pub(super) sdk: PathBuf,
    pub(super) sdk_source_receipt: Option<PathBuf>,
    pub(super) lib: String,
    pub(super) locals: Vec<Package>,
}
impl Project {
    pub(super) fn entry(&self) -> &str {
        self.manifest
            .plugin
            .entry
            .as_deref()
            .expect("checked native entry")
    }
}
#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    build_directory: PathBuf,
    packages: Vec<Package>,
    resolve: Graph,
}
#[derive(Deserialize)]
struct Graph {
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Edge>,
}
#[derive(Deserialize)]
struct Edge {
    pkg: String,
    dep_kinds: Vec<EdgeKind>,
}
#[derive(Deserialize)]
struct EdgeKind {
    kind: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct Package {
    pub(super) id: String,
    name: String,
    version: String,
    source: Option<String>,
    pub(super) manifest_path: PathBuf,
    pub(super) targets: Vec<Product>,
}
#[derive(Deserialize)]
pub(super) struct Product {
    name: String,
    crate_types: Vec<String>,
    kind: Vec<String>,
    pub(super) src_path: PathBuf,
}
impl Product {
    pub(super) fn build_input(&self) -> bool {
        self.kind.iter().any(|k| k == "custom-build")
            || self.crate_types.iter().any(|k| {
                matches!(
                    k.as_str(),
                    "lib" | "rlib" | "dylib" | "cdylib" | "proc-macro" | "staticlib"
                )
            })
    }
}

pub(super) fn inspect(run: &mut Run) -> Result<Project> {
    let requested = &run.outcome.inputs.project;
    if !requested.is_dir() {
        return Err(Diagnostic::new(
            Code::Selection,
            "project",
            format_args!("{} is not a project directory", requested.display()),
        ));
    }
    let root = canonical(requested, "project")?;
    run.outcome.inputs.project.clone_from(&root);
    let path = root.join(MANIFEST);
    existing_file(&path, "manifest")?;
    let manifest =
        read_manifest(&path).map_err(|e| Diagnostic::package("manifest", Code::Invalid, e))?;
    if manifest.plugin.kind != Kind::Native
        || !manifest.plugin.entry.as_deref().is_some_and(|s| {
            Path::new(s)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
        })
    {
        return Err(Diagnostic::new(
            Code::Invalid,
            "manifest",
            "this Rust recipe requires a native plugin with a DLL entry",
        ));
    }
    if manifest.platform.target != TARGET
        || manifest.platform.abi.as_deref() != Some("2.0")
        || !platform_matches(&manifest.platform.sdk, SDK_VERSION)
    {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "manifest",
            format_args!(
                "{} does not select SDK {SDK_VERSION}, ABI 2.0, target {TARGET}",
                path.display()
            ),
        ));
    }
    for (id, version) in manifest.requires.iter().chain(&manifest.optional) {
        contract(id, version)?;
    }
    let cargo_manifest = root.join("Cargo.toml");
    existing_file(&cargo_manifest, "cargo project")?;
    let kit_dir = root.join(kit::DIR);
    let sdk_source_receipt = if kit_dir
        .try_exists()
        .map_err(|e| Diagnostic::io("sdk", &kit_dir, e))?
    {
        kit::verify(&root)?;
        Some(root.join(kit::RECEIPT))
    } else {
        None
    };
    let work = Scratch::new(&work_area()?, "metadata", "cargo project")?;
    let mut command = cargo();
    command
        .current_dir(&root)
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            TRIPLE,
            "--manifest-path",
        ])
        .arg(&cargo_manifest);
    let stdout = process::child(run, "cargo-metadata", command, work.path()).map_err(|e| {
        if e.code == Code::ChildFailed.id() {
            Diagnostic::new(Code::Invalid, "cargo project", e.message)
        } else {
            e
        }
    })?;
    let metadata: Metadata = read_json(&stdout, "cargo metadata")?;
    let cargo_lock = canonical(&metadata.workspace_root.join("Cargo.lock"), "cargo project")?;
    let root_package = metadata
        .packages
        .iter()
        .find(|p| fs::canonicalize(&p.manifest_path).is_ok_and(|path| path == cargo_manifest))
        .ok_or_else(|| {
            Diagnostic::new(
                Code::Selection,
                "cargo project",
                "Cargo did not select a package at --project",
            )
        })?;
    if root_package.version != manifest.plugin.version {
        return Err(Diagnostic::new(
            Code::Invalid,
            "cargo project",
            "Cargo package version disagrees with plugin.version",
        ));
    }
    let mut libs = root_package
        .targets
        .iter()
        .filter(|t| t.crate_types.iter().any(|ty| ty == "cdylib"));
    let Some(lib) = libs.next() else {
        return Err(Diagnostic::new(
            Code::Invalid,
            "cargo project",
            "declare a [lib] with crate-type = [\"cdylib\"]",
        ));
    };
    if libs.next().is_some() {
        return Err(Diagnostic::new(
            Code::Selection,
            "cargo project",
            "more than one cdylib target",
        ));
    }
    existing_file(&lib.src_path, "cargo project")?;
    let lib = lib.name.clone();
    let edges = metadata
        .resolve
        .nodes
        .iter()
        .find(|n| n.id == root_package.id)
        .ok_or_else(|| {
            Diagnostic::new(Code::Receipt, "cargo metadata", "root has no resolve node")
        })?;
    let mut sdks = metadata.packages.iter().filter(|p| {
        p.name == "sco-sdk"
            && edges
                .deps
                .iter()
                .any(|e| e.pkg == p.id && e.dep_kinds.iter().any(|kind| kind.kind.is_none()))
    });
    let Some(sdk) = sdks.next() else {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "sdk",
            "project lacks a direct sco-sdk dependency",
        ));
    };
    if sdks.next().is_some() || sdk.version != SDK_VERSION || sdk.source.is_some() {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "sdk",
            format_args!("expected a single local sco-sdk {SDK_VERSION} dependency"),
        ));
    }
    let declared = canonical(
        sdk.manifest_path.parent().expect("Cargo package directory"),
        "sdk",
    )?;
    if sdk_source_receipt.is_some() && declared != root.join(kit::SDK) {
        return Err(Diagnostic::new(
            Code::Mismatch,
            "sdk",
            "Cargo did not select the verified project-local SDK source kit",
        ));
    }
    if let Some(selected) = run.outcome.inputs.sdk.as_deref().map(sdk_dir).transpose()? {
        if selected != declared {
            return Err(Diagnostic::new(
                Code::Mismatch,
                "sdk",
                format_args!(
                    "project depends on {}, selected SDK is {}",
                    declared.display(),
                    selected.display()
                ),
            ));
        }
    }
    run.outcome.inputs.sdk = Some(declared.clone());
    // Metadata may also describe sibling workspace members and dev dependencies. Neither
    // their files nor an unrelated plugin should become prerequisites of this package's DLL.
    let by_id: BTreeMap<_, _> = metadata
        .resolve
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();
    let mut live = BTreeSet::new();
    let mut queue = vec![edges.id.as_str()];
    while let Some(id) = queue.pop() {
        if !live.insert(id) {
            continue;
        }
        if let Some(node) = by_id.get(id) {
            queue.extend(
                node.deps
                    .iter()
                    .filter(|e| e.dep_kinds.iter().any(|k| k.kind.as_deref() != Some("dev")))
                    .map(|e| e.pkg.as_str()),
            );
        }
    }
    let locals = metadata
        .packages
        .into_iter()
        .filter(|p| p.source.is_none() && live.contains(p.id.as_str()))
        .collect();
    Ok(Project {
        root,
        cargo_lock,
        manifest,
        cargo_outputs: [metadata.target_directory, metadata.build_directory],
        sdk: declared,
        sdk_source_receipt,
        lib,
        locals,
    })
}
