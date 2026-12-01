// SPDX-License-Identifier: GPL-3.0-only
use std::borrow::Cow;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use sco_discovery::core::{example_parts, DiskRoot, RootFs};
use sco_discovery::registry::{CatalogueSource, Discovery, Options};
use sco_discovery::tools;

const CATALOGUE_ENV: &str = "SCO_EMBED_CATALOGUE";
const WORKFLOWS_ENV: &str = "SCO_EMBED_WORKFLOWS";
const ROOT_ENV: &str = "SCO_EMBED_ROOT";
const ASSETS: &str = "sco-data";
const GENERATED: &str = "sco_embedded.rs";
const HEADER: &str = "// SPDX-License-Identifier: GPL-3.0-only\n";

fn main() -> ExitCode {
    match generate() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sco embedding: {error}");
            ExitCode::FAILURE
        }
    }
}

fn generate() -> Result<(), String> {
    let paths = [CATALOGUE_ENV, WORKFLOWS_ENV, ROOT_ENV].map(|name| {
        println!("cargo:rerun-if-env-changed={name}");
        env::var_os(name).map(PathBuf::from)
    });
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not supply OUT_DIR")?);
    match paths {
        [None, None, None] => write_output(fs::write(
            out_dir.join(GENERATED),
            concat!(
                "// SPDX-License-Identifier: GPL-3.0-only\n",
                "pub(super) static DATA: Option<Embedded> = None;\n",
            ),
        )),
        [Some(catalogue), Some(workflows), Some(root)] => {
            embed(&out_dir, &catalogue, &workflows, &root)
        }
        _ => Err(format!(
            "{CATALOGUE_ENV}, {WORKFLOWS_ENV}, and {ROOT_ENV} must all be set to embed SDK data"
        )),
    }
}

fn embed(out_dir: &Path, catalogue: &Path, workflows: &Path, root: &Path) -> Result<(), String> {
    let catalogue = read_input(CATALOGUE_ENV, catalogue)?;
    let workflows = read_input(WORKFLOWS_ENV, workflows)?;
    if root.as_os_str().is_empty() {
        return Err(format!("{ROOT_ENV} must name a directory"));
    }
    let root_error = |error: io::Error| format!("{ROOT_ENV}: {error}");
    let root: Arc<dyn RootFs> = Arc::new(DiskRoot::new(root).map_err(root_error)?);
    // This RootFs is a DiskRoot, which always exposes its configured absolute path.
    let root_path = root.path().expect("DiskRoot has a path");
    if !root_path.metadata().map_err(root_error)?.is_dir() {
        return Err(format!("{ROOT_ENV} must name a directory"));
    }

    let assets = out_dir.join(ASSETS);
    write_output(fs::create_dir_all(&assets))?;
    write_output(fs::write(assets.join("sdk-catalogue.json"), &catalogue))?;
    write_output(fs::write(assets.join("sdk-workflows.json"), &workflows))?;
    let options = Options {
        catalogue: CatalogueSource::Bytes {
            catalogue: Cow::Owned(catalogue),
            workflows: Some(Cow::Owned(workflows)),
            guides: None,
        },
        root: Some(Arc::clone(&root)),
        minimal_tools: false,
        workflows: None,
        guides: None,
    };
    let discovery = Discovery::open(options, &mut |line| eprintln!("{line}"))
        .map_err(|error| format!("{CATALOGUE_ENV} refused: {error}"))?;
    let mut table = BufWriter::new(write_output(File::create(out_dir.join(GENERATED)))?);
    write_output(writeln!(
        table,
        concat!(
            "{}pub(super) static DATA: Option<Embedded> = Some(Embedded {{\n",
            "    catalogue: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{assets}/sdk-catalogue.json\")),\n",
            "    workflows: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{assets}/sdk-workflows.json\")),\n",
            "    sdk_version: {:?},\n",
            "    source_sha: {:?},\n",
            "    root_files: &[",
        ),
        HEADER,
        discovery.catalogue().sdk_version(),
        discovery.catalogue().source_sha(),
        assets = ASSETS,
    ))?;

    let inputs = tools::root_inputs(&discovery);
    drop(discovery);
    for (index, name) in inputs.into_iter().enumerate() {
        let parts =
            example_parts(&name).map_err(|error| format!("root input {name:?}: {error}"))?;
        let relative = parts.join("/");
        rerun_if_changed(&root_path.join(&relative));
        // Tool reads enforce their own size limits at runtime, not while embedding.
        let bytes = match root.read_bytes(&parts, usize::MAX) {
            Ok(bytes) => bytes,
            Err(error) if error.is_not_found() => continue,
            Err(error) => return Err(format!("root input {name:?}: {error}")),
        };
        write_output(fs::write(assets.join(index.to_string()), bytes))?;
        write_output(writeln!(
            table,
            "        ({relative:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{ASSETS}/{index}\"))),",
        ))?;
    }
    write_output(writeln!(table, "    ],\n}});"))?;
    write_output(table.flush())
}

fn read_input(variable: &str, path: &Path) -> Result<Vec<u8>, String> {
    rerun_if_changed(path);
    let read_error = |error: io::Error| format!("{variable}: cannot read input file: {error}");
    if !path.metadata().map_err(read_error)?.is_file() {
        return Err(format!("{variable} must name a regular file"));
    }
    fs::read(path).map_err(read_error)
}

fn rerun_if_changed(path: &Path) {
    // Cargo's directives are UTF-8 lines. Watch an enclosing directory if a name cannot fit.
    let watch = path
        .ancestors()
        .filter_map(Path::to_str)
        .find(|text| !text.is_empty() && !text.contains(['\r', '\n']))
        .unwrap_or(".");
    println!("cargo:rerun-if-changed={watch}");
}

fn write_output<T>(result: io::Result<T>) -> Result<T, String> {
    result.map_err(|error| format!("could not write embedded data in OUT_DIR: {error}"))
}
