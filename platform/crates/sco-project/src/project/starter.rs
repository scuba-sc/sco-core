// SPDX-License-Identifier: GPL-3.0-only
use super::{cargo, contract, kit, select_sdk};
use crate::files::{canonical, copy_file, work_area, write_file, Artifact, Scratch};
use crate::{process, Code, Diagnostic, Result, Run, CASE, MANIFEST, SDK_VERSION, TARGET};
use sco_contracts::{INVENTORY, KV};
use sco_package::read_manifest;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

const STATUS: &str = "hello.ready=ready";
const KV_BODY: &str = r#"        let kv = host.kv()?;
        kv.set(host, "hello.ready", b"ready")?;
        let mut ready = [0; 5];
        if kv.get_into(host, "hello.ready", &mut ready)? != Some(&b"ready"[..]) {
            return Err(Error::failure("sco.kv readback did not equal ready"));
        }
        kv.release(host)?;
"#;

const INVENTORY_BODY: &str = r#"        let inventory = host.acquire::<Inventory>()?;
        let mut container = Snapshot::open(&inventory, host, "starter")?;
        let mut item = [0; 5];
        if container.count(host)? != 2
            || container.read_into(host, 0, &mut item)? != "amber"
            || container.read_into(host, 1, &mut item)? != "flint"
        {
            return Err(Error::failure("starter inventory did not match amber,flint"));
        }
        container.close(host)?;
        inventory.release(host)?;
"#;
fn empty_directory(path: &Path) -> Result<()> {
    let mut entries = fs::read_dir(path).map_err(|e| Diagnostic::io("destination", path, e))?;
    if entries
        .next()
        .transpose()
        .map_err(|e| Diagnostic::io("destination", path, e))?
        .is_some()
    {
        return Err(Diagnostic::new(
            Code::Collision,
            "destination",
            format_args!("{} is not empty; choose an empty directory", path.display()),
        ));
    }
    Ok(())
}
fn toml(value: &serde_json::Value) -> Result<String> {
    let text =
        toml::to_string_pretty(value).map_err(|e| Diagnostic::new(Code::Receipt, "template", e))?;
    Ok(format!("# SPDX-License-Identifier: GPL-3.0-only\n{text}"))
}
pub(crate) fn scaffold(
    run: &mut Run,
    explicit_id: Option<&str>,
    capabilities: &[String],
) -> Result<()> {
    let dest = &run.outcome.inputs.project;
    match fs::symlink_metadata(dest) {
        Ok(m) if m.is_dir() && !m.is_symlink() => empty_directory(dest)?,
        Ok(_) => {
            return Err(Diagnostic::new(
                Code::Collision,
                "destination",
                format_args!("{} is not an empty directory", dest.display()),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dest).map_err(|e| Diagnostic::io("destination", dest, e))?
        }
        Err(e) => return Err(Diagnostic::io("destination", dest, e)),
    }
    let dest = canonical(dest, "destination")?;
    run.outcome.inputs.project.clone_from(&dest);
    let id = explicit_id
        .or_else(|| dest.file_name().and_then(|s| s.to_str()))
        .ok_or_else(|| {
            Diagnostic::new(
                Code::Selection,
                "project id",
                "pass --id when the destination has no UTF-8 basename",
            )
        })?;
    let sdk = select_sdk(run.outcome.inputs.sdk.as_deref())?;
    run.outcome.inputs.sdk = Some(sdk.clone());
    let mut requires = BTreeMap::new();
    for cap in capabilities {
        let (name, range) = cap.split_once('@').ok_or_else(|| {
            Diagnostic::new(
                Code::Arguments,
                "capability",
                format_args!("expected ID@RANGE, got {cap:?}"),
            )
        })?;
        contract(name, range)?;
        if requires.insert(name, range).is_some() {
            return Err(Diagnostic::new(
                Code::Arguments,
                "capability",
                format_args!("duplicate --cap {name}"),
            ));
        }
    }
    let mut providers = BTreeMap::new();
    let mut body = String::new();
    if requires.contains_key(KV.id) {
        providers.insert(KV.id, "standard-kv");
        body.push_str(KV_BODY);
    }
    if requires.contains_key(INVENTORY.id) {
        providers.insert(INVENTORY.id, "sim-fixture");
        body.push_str(INVENTORY_BODY);
    }
    let inventory = requires.contains_key(INVENTORY.id);
    let inventory_import = if inventory {
        "\nmod inventory;\nuse inventory::{Inventory, Snapshot};\n"
    } else {
        ""
    };
    let error_import = if body.is_empty() { "" } else { "Error, " };
    let work = Scratch::new(&work_area()?, "starter", "template")?;
    let stage = work.path();
    write_file(
        &stage.join(MANIFEST),
        toml(&json!({
            "schema":1, "plugin":{"id":id,"name":id,"version":"0.1.0","kind":"native","license":"GPL-3.0-only","entry":"payload/extension.dll"},
            "platform":{"sdk":">=3.0, <4.0","abi":"2.0","target":TARGET}, "requires":requires,
            "permissions":{"capabilities":requires.keys().collect::<Vec<_>>()}
        }))?,
        "template",
    )?;
    // Check the package owner's grammar before using id in Rust or writing any project member.
    read_manifest(&stage.join(MANIFEST))
        .map_err(|e| Diagnostic::package("template manifest", Code::Invalid, e))?;
    kit::stage(&sdk, stage)?;
    let src = stage.join("src");
    fs::create_dir(&src).map_err(|e| Diagnostic::io("template", &src, e))?;
    if inventory {
        write_file(
            &src.join("inventory.rs"),
            include_str!("../../../../examples/hello-rust/src/inventory.rs"),
            "template",
        )?;
    }
    write_file(
        &stage.join("Cargo.toml"),
        toml(&json!({
            "package":{"name":format!("sco-author-{}",id.replace('.', "-")),"version":"0.1.0","edition":"2021","rust-version":"1.99","license":"GPL-3.0-only","publish":false},
            "lib":{"name":"sco_extension","crate-type":["cdylib"]}, "dependencies":{"sco-sdk":{"version":format!("={SDK_VERSION}"),"path":kit::SDK}},
            "profile":{"release":{"panic":"unwind"}},"workspace":{"resolver":"2"}
        }))?,
        "template",
    )?;
    write_file(
        &src.join("lib.rs"),
        include_str!("starter.rs.in")
            .replace("{{ID}}", id)
            .replace("{{STATUS}}", STATUS)
            .replace("{{ERROR_IMPORT}}", error_import)
            .replace("{{INVENTORY_IMPORT}}", inventory_import)
            .replace("{{SERVICE_BODY}}", &body),
        "template",
    )?;
    write_file(
        &stage.join(CASE),
        toml(&json!({"schema":1,"name":"first-load","status":STATUS,"providers":providers}))?,
        "template",
    )?;
    let mut command = cargo();
    command
        .current_dir(stage)
        .args(["generate-lockfile", "--offline", "--manifest-path"])
        .arg(stage.join("Cargo.toml"));
    process::child(run, "cargo-lock", command, stage).map_err(|e| {
        if e.code == Code::ChildFailed.id() {
            Diagnostic::new(Code::Mismatch, "sdk dependency lock", e.message)
        } else {
            e
        }
    })?;
    empty_directory(&dest)?;
    let source_dir = dest.join("src");
    fs::create_dir(&source_dir).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            Diagnostic::new(
                Code::Collision,
                "publish starter",
                format_args!("{} appeared during creation", source_dir.display()),
            )
        } else {
            Diagnostic::io("publish starter", &source_dir, e)
        }
    })?;
    kit::publish(stage, &dest)?;
    run.outcome.artifacts.push(Artifact::read(
        "sdk-source-receipt",
        dest.join(kit::RECEIPT),
        "publish starter",
    )?);
    for (rel, role) in [
        (MANIFEST, "source-manifest"),
        ("Cargo.toml", "cargo-project"),
        ("Cargo.lock", "cargo-lock"),
        ("src/lib.rs", "rust-source"),
        (CASE, "first-load-case"),
    ]
    .into_iter()
    .chain(inventory.then_some(("src/inventory.rs", "rust-source")))
    {
        let path = dest.join(rel);
        copy_file(&stage.join(rel), &path, "publish starter")?;
        run.outcome
            .artifacts
            .push(Artifact::read(role, path, "publish starter")?);
    }
    run.outcome.evidence.push("project-created");
    Ok(())
}
