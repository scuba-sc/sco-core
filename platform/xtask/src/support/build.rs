// SPDX-License-Identifier: GPL-3.0-only

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use serde::Deserialize;

use super::{require, successful, workspace_root, Explain, Failure, Result};

pub(crate) fn example_directory(id: &str) -> PathBuf {
    let examples = workspace_root().join("platform/examples");
    if id == "hello-rust" {
        examples.join(id)
    } else {
        examples.join("fixtures").join(id)
    }
}

pub(crate) fn cargo() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into())
}

pub(crate) struct Builds {
    target: PathBuf,
    synthetic_host: OnceCell<Result<PathBuf>>,
    neutral_host: OnceCell<Result<PathBuf>>,
    examples: RefCell<HashMap<&'static str, Result<PathBuf>>>,
}

impl Builds {
    pub(crate) fn new() -> Result<Self> {
        let target = match env::var_os("CARGO_TARGET_DIR") {
            Some(dir) => std::path::absolute(dir).explain("resolving CARGO_TARGET_DIR")?,
            None => workspace_root().join("target"),
        };
        Ok(Self {
            target,
            synthetic_host: OnceCell::new(),
            neutral_host: OnceCell::new(),
            examples: RefCell::new(HashMap::new()),
        })
    }

    pub(crate) fn target_dir(&self) -> &Path {
        &self.target
    }

    pub(crate) fn host(&self, scratch: &Path, synthetic: bool) -> Result<&Path> {
        let (slot, product, name) = if synthetic {
            (
                &self.synthetic_host,
                Product::SyntheticHost,
                "sco-host-synthetic.exe",
            )
        } else {
            (
                &self.neutral_host,
                Product::NeutralHost,
                "sco-host-neutral.exe",
            )
        };
        slot.get_or_init(|| {
            let built = self.artifact(
                &workspace_root().join("platform/crates/sco-host-headless/Cargo.toml"),
                "sco-host",
                product,
            )?;
            // Cargo publishes both feature selections at the same top-level path.
            // Keep the exact executable used by each description and subsequent lock.
            let path = scratch.join(name);
            fs::copy(built, &path).explain(format_args!("retaining {}", path.display()))?;
            Ok(path)
        })
        .as_deref()
        .map_err(Clone::clone)
    }

    pub(crate) fn cli(&self) -> Result<PathBuf> {
        self.artifact(
            &workspace_root().join("platform/crates/sco-cli/Cargo.toml"),
            "sco",
            Product::Cli,
        )
    }

    pub(crate) fn example(&self, id: &'static str, directory: &Path) -> Result<PathBuf> {
        self.examples
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| {
                let manifest = directory.join("Cargo.toml");
                if id == "hello-rust" {
                    super::architecture::standalone_sdk_only(&manifest)?;
                }
                self.artifact(&manifest, &id.replace('-', "_"), Product::Dll)
            })
            .clone()
    }

    fn artifact(&self, manifest: &Path, name: &str, product: Product) -> Result<PathBuf> {
        let expected_manifest =
            fs::canonicalize(manifest).explain("resolving requested manifest")?;
        let mut command = Command::new(cargo());
        command
            .current_dir(workspace_root())
            .env("CARGO_TARGET_DIR", &self.target)
            .args(["build", "--manifest-path"])
            .arg(manifest)
            .arg("--message-format=json-render-diagnostics");
        match product {
            Product::SyntheticHost => {
                command.args([
                    "--locked",
                    "--no-default-features",
                    "--features",
                    "synthetic",
                    "--bin",
                    name,
                ]);
            }
            Product::NeutralHost => {
                command.args(["--locked", "--no-default-features", "--bin", name]);
            }
            Product::Cli => {
                command.args(["--locked", "--bin", name]);
            }
            Product::Dll => {
                command.args(["--locked", "--lib"]);
            }
        }
        let output = command
            .output()
            .explain(format_args!("building {}", manifest.display()))?;
        let output = successful(output, &format!("cargo build {}", manifest.display()))?;
        let mut found = None;
        for line in output
            .stdout
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
        {
            let msg: Message =
                serde_json::from_slice(line).explain("decoding Cargo build message")?;
            if msg.reason != "compiler-artifact" {
                continue;
            }
            let Some(target) = msg.target else { continue };
            if target.name != name || !target.kind.iter().any(|k| k == product.kind()) {
                continue;
            }
            let built_manifest = msg
                .manifest_path
                .ok_or_else(|| Failure::new("Cargo omitted artifact manifest_path"))?;
            if fs::canonicalize(built_manifest).explain("resolving artifact manifest")?
                != expected_manifest
            {
                continue;
            }
            let path = match product {
                Product::SyntheticHost | Product::NeutralHost | Product::Cli => {
                    msg.executable.ok_or_else(|| {
                        Failure::new(format_args!("Cargo did not name executable {name}"))
                    })?
                }
                Product::Dll => {
                    let dll = format!("{name}.dll");
                    let mut matches = msg
                        .filenames
                        .into_iter()
                        .filter(|p| p.file_name() == Some(OsStr::new(&dll)));
                    let path = matches.next().ok_or_else(|| {
                        Failure::new(format_args!("no {dll} in Cargo's cdylib artifact"))
                    })?;
                    require(
                        matches.next().is_none(),
                        format_args!("ambiguous cdylib {dll}"),
                    )?;
                    path
                }
            };
            require(
                path.is_file(),
                format_args!("missing Cargo artifact {}", path.display()),
            )?;
            require(
                found.is_none(),
                format_args!("multiple Cargo artifacts for {name}"),
            )?;
            found = Some(path);
        }
        found.ok_or_else(|| {
            Failure::new(format_args!(
                "Cargo built no {} for {name} from {}",
                product.kind(),
                manifest.display()
            ))
        })
    }
}

#[derive(Clone, Copy)]
enum Product {
    SyntheticHost,
    NeutralHost,
    Cli,
    Dll,
}

impl Product {
    fn kind(self) -> &'static str {
        match self {
            Self::SyntheticHost | Self::NeutralHost | Self::Cli => "bin",
            Self::Dll => "cdylib",
        }
    }
}

#[derive(Deserialize)]
struct Message {
    reason: String,
    manifest_path: Option<PathBuf>,
    target: Option<Target>,
    #[serde(default)]
    filenames: Vec<PathBuf>,
    executable: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}
