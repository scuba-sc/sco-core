// SPDX-License-Identifier: GPL-3.0-only

use std::fs;
use std::path::Path;

use sco_package::{pack, read_manifest, Installed, Manifest, Store};

use super::{require, Explain, Failure, Result};

/// Write distribution inputs, not a copy of the source project or the Cargo output tree.
pub(crate) fn stage_built(stage: &Path, example: &Path, library: &Path) -> Result<Manifest> {
    let manifest_path = example.join("sco-extension.toml");
    let manifest = read_manifest(&manifest_path)
        .explain(format_args!("reading {}", manifest_path.display()))?;
    let entry = manifest
        .plugin
        .entry
        .as_deref()
        .ok_or_else(|| Failure::new("example has no entry"))?;
    let entry = Path::new(entry);
    require(
        entry.file_name() == library.file_name(),
        format_args!(
            "manifest entry {} does not name Cargo artifact {}",
            entry.display(),
            library.display()
        ),
    )?;
    fs::create_dir(stage).explain(format_args!("creating package stage {}", stage.display()))?;
    let destination = stage.join(entry);
    fs::create_dir_all(
        destination
            .parent()
            .ok_or_else(|| Failure::new("entry lacks parent"))?,
    )
    .explain("creating package payload directory")?;
    fs::copy(&manifest_path, stage.join("sco-extension.toml"))
        .explain("staging authored manifest")?;
    fs::copy(library, &destination).explain("staging built extension payload")?;
    Ok(manifest)
}

/// Stage a built example, seal it as a real archive, and return the verified installed object.
pub(crate) fn install(
    store: &Path,
    stage: &Path,
    example: &Path,
    library: &Path,
) -> Result<Installed> {
    let manifest = stage_built(stage, example, library)?;
    let archive = stage.with_file_name(format!(
        "{}-{}-{}.sco.zip",
        manifest.plugin.id, manifest.plugin.version, manifest.platform.target
    ));
    let pin = pack(stage, &archive).explain("building deterministic package archive")?;

    let package_store = Store::new(store);
    let installed = package_store
        .install_archive(&archive, &pin)
        .explain(format_args!("installing {}", manifest.plugin.id))?;
    let verified = package_store
        .open(&installed.digest)
        .explain("opening verified installed object")?;
    let entry = Path::new(
        manifest
            .plugin
            .entry
            .as_deref()
            .ok_or_else(|| Failure::new("example has no entry"))?,
    );
    let installed_path = verified
        .entry
        .as_deref()
        .ok_or_else(|| Failure::new("store object has no verified entry"))?;
    let expected_path =
        fs::canonicalize(verified.root.join(entry)).explain("canonicalizing installed payload")?;
    require(
        expected_path.starts_with(fs::canonicalize(store).explain("canonicalizing install root")?)
            && fs::canonicalize(installed_path).explain("canonicalizing verified entry")?
                == expected_path,
        format_args!("store entry {installed_path:?} is not the installed payload"),
    )?;
    Ok(verified)
}
