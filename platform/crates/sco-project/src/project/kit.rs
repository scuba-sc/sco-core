// SPDX-License-Identifier: GPL-3.0-only
//! Materialize and replay the matched Rust source closure without a Cargo workspace dependency.

use crate::files::{canonical, copy_file, read_json, read_toml, write_file, FileId};
use crate::{Code, Diagnostic, Result, SDK_VERSION};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use toml::{Table, Value};

pub(super) const DIR: &str = "sco-sdk-source";
pub(super) const SDK: &str = "sco-sdk-source/sco-sdk";
pub(super) const RECEIPT: &str = "sco-sdk-source/source.json";
const CRATES: [(&str, &[&str]); 3] = [
    ("sco-sdk", &["sco-abi", "sco-contracts"]),
    ("sco-abi", &["sco-contracts"]),
    ("sco-contracts", &[]),
];
const STAGE: &str = "sdk source kit";

#[derive(Deserialize, Serialize)]
struct Source {
    schema: u32,
    version: String,
    files: BTreeMap<PathBuf, FileId>,
}

fn mismatch(message: impl ToString) -> Diagnostic {
    Diagnostic::new(Code::Mismatch, STAGE, message)
}

fn inherited(value: &Value) -> bool {
    value.as_table().is_some_and(|table| {
        table.len() == 1 && table.get("workspace") == Some(&Value::Boolean(true))
    })
}

fn manifest(
    parent: &Path,
    workspace: Option<&Value>,
    name: &str,
    dependencies: &[&str],
) -> Result<String> {
    let path = parent.join(name).join("Cargo.toml");
    let fail = |detail: &str| mismatch(format_args!("{}: {detail}", path.display()));
    let mut manifest: Table = read_toml(&path, STAGE)?;
    if manifest
        .keys()
        .any(|key| !matches!(key.as_str(), "package" | "dependencies"))
        || path.with_file_name("build.rs").exists()
    {
        return Err(fail("not a supported source-only SDK crate"));
    }
    let package = manifest
        .get_mut("package")
        .and_then(Value::as_table_mut)
        .ok_or_else(|| fail("missing package table"))?;
    if package.get("name").and_then(Value::as_str) != Some(name) {
        return Err(fail("wrong package name"));
    }
    for (key, value) in package.iter_mut().filter(|(_, value)| inherited(value)) {
        *value = workspace
            .and_then(|w| w.get("package"))
            .and_then(|p| p.get(key))
            .ok_or_else(|| fail("unresolved workspace package metadata"))?
            .clone();
    }
    for (key, expected) in [
        ("version", SDK_VERSION),
        ("edition", "2021"),
        ("rust-version", env!("CARGO_PKG_RUST_VERSION")),
        ("license", "GPL-3.0-only"),
    ] {
        if package.get(key).and_then(Value::as_str) != Some(expected) {
            return Err(mismatch(format_args!(
                "{}: expected {key} = {expected:?}",
                path.display()
            )));
        }
    }
    package.insert("publish".into(), Value::Boolean(false));
    let mut actual = manifest
        .get_mut("dependencies")
        .and_then(Value::as_table_mut);
    if actual.as_deref().map_or(0, Table::len) != dependencies.len() {
        return Err(fail("unexpected dependency set"));
    }
    for dep in dependencies {
        let entry = actual
            .as_mut()
            .and_then(|table| table.get_mut(*dep))
            .ok_or_else(|| fail("missing sibling crate dependency"))?;
        let relative = format!("../{dep}");
        if inherited(entry) {
            let expected = format!("platform/crates/{dep}");
            let selected = workspace
                .and_then(|w| w.get("dependencies"))
                .and_then(|d| d.get(*dep))
                .and_then(Value::as_table)
                .filter(|d| d.len() == 1)
                .and_then(|d| d.get("path"))
                .and_then(Value::as_str);
            if selected != Some(expected.as_str()) {
                return Err(fail(
                    "workspace dependency does not select the matched sibling",
                ));
            }
            *entry = Value::Table(Table::from_iter([("path".into(), Value::String(relative))]));
        } else if !entry.as_table().is_some_and(|d| {
            d.len() == 1 && d.get("path").and_then(Value::as_str) == Some(&relative)
        }) {
            return Err(fail("dependency does not select the matched sibling"));
        }
    }
    let text =
        toml::to_string_pretty(&manifest).map_err(|e| Diagnostic::new(Code::Receipt, STAGE, e))?;
    Ok(format!("# SPDX-License-Identifier: GPL-3.0-only\n{text}"))
}

fn source_files(directory: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let path = directory.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|e| Diagnostic::io(STAGE, &path, e))?;
    if metadata.is_dir() {
        for entry in fs::read_dir(&path).map_err(|e| Diagnostic::io(STAGE, &path, e))? {
            let entry = entry.map_err(|e| Diagnostic::io(STAGE, &path, e))?;
            source_files(directory, &relative.join(entry.file_name()), files)?;
        }
    } else if metadata.is_file() {
        files.push(relative.to_owned());
    } else {
        return Err(mismatch(format_args!(
            "{} is neither a real directory nor a regular file",
            path.display()
        )));
    }
    Ok(())
}

fn files_in(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    source_files(root, Path::new(DIR), &mut files)?;
    files.retain(|path| path != Path::new(RECEIPT));
    Ok(files)
}

fn identify(root: &Path) -> Result<BTreeMap<PathBuf, FileId>> {
    files_in(root)?
        .into_iter()
        .map(|path| {
            let identity = FileId::read(&root.join(&path), STAGE)?;
            Ok((path, identity))
        })
        .collect()
}

pub(super) fn stage(sdk: &Path, root: &Path) -> Result<()> {
    let parent = sdk.parent().expect("SDK crate has a parent");
    if sdk != parent.join("sco-sdk") {
        return Err(mismatch("the SDK directory must be named sco-sdk"));
    }
    // Only this known checkout layout has workspace-relative inheritance. A standalone
    // source kit always supplies its own package metadata and sibling dependency paths.
    let workspace = if parent.ends_with(Path::new("platform/crates")) {
        let checkout = parent
            .parent()
            .and_then(Path::parent)
            .expect("platform/crates parent");
        let mut root: Table = read_toml(&checkout.join("Cargo.toml"), STAGE)?;
        root.remove("workspace")
    } else {
        None
    };
    for (name, dependencies) in CRATES {
        let source = parent.join(name);
        if canonical(&source, STAGE)? != source || !source.join("src/lib.rs").is_file() {
            return Err(mismatch(format_args!(
                "{} is not a matched SDK crate",
                source.display()
            )));
        }
        let target = root.join(DIR).join(name);
        fs::create_dir_all(&target).map_err(|e| Diagnostic::io(STAGE, &target, e))?;
        write_file(
            &target.join("Cargo.toml"),
            manifest(parent, workspace.as_ref(), name, dependencies)?,
            STAGE,
        )?;
        let mut files = Vec::new();
        source_files(&source, Path::new("src"), &mut files)?;
        for path in files {
            let dst = target.join(&path);
            let parent = dst.parent().expect("source directory");
            fs::create_dir_all(parent).map_err(|e| Diagnostic::io(STAGE, parent, e))?;
            copy_file(&source.join(path), &dst, STAGE)?;
        }
    }
    let receipt = Source {
        schema: 1,
        version: SDK_VERSION.into(),
        files: identify(root)?,
    };
    let bytes = serde_json::to_vec_pretty(&receipt)
        .map_err(|e| Diagnostic::new(Code::Receipt, STAGE, e))?;
    write_file(&root.join(RECEIPT), bytes, STAGE)
}

pub(super) fn publish(stage: &Path, dest: &Path) -> Result<()> {
    let kit = dest.join(DIR);
    fs::create_dir(&kit).map_err(|e| Diagnostic::io(STAGE, &kit, e))?;
    for path in files_in(stage)?.into_iter().chain([RECEIPT.into()]) {
        let to = dest.join(&path);
        let parent = to.parent().expect("kit path has a parent");
        fs::create_dir_all(parent).map_err(|e| Diagnostic::io(STAGE, parent, e))?;
        copy_file(&stage.join(path), &to, STAGE)?;
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<()> {
    let path = root.join(RECEIPT);
    let receipt: Source = read_json(&path, STAGE).map_err(mismatch)?;
    if receipt.schema != 1 || receipt.version != SDK_VERSION || identify(root)? != receipt.files {
        return Err(mismatch(
            "the local SDK source kit differs from its scaffold receipt",
        ));
    }
    Ok(())
}
