// SPDX-License-Identifier: GPL-3.0-only

pub(crate) mod architecture;
pub(crate) mod build;
pub(crate) mod host;
pub(crate) mod install;

use std::cell::{Cell, OnceCell};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::{env, fs, io};

use sco_contracts::ResultCode;
use sco_package::{HostDescription, Installed};

use build::Builds;

pub(crate) type Result<T, E = Failure> = std::result::Result<T, E>;

#[derive(Clone, Debug)]
pub(crate) struct Failure {
    pub(crate) code: Option<ResultCode>,
    pub(crate) detail: String,
}

impl Failure {
    pub(crate) fn new(detail: impl ToString) -> Self {
        Self {
            code: None,
            detail: detail.to_string(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.detail.fmt(f)
    }
}

pub(crate) trait Explain<T> {
    fn explain(self, context: impl fmt::Display) -> Result<T>;
}

impl<T, E: fmt::Display> Explain<T> for std::result::Result<T, E> {
    fn explain(self, context: impl fmt::Display) -> Result<T> {
        self.map_err(|e| Failure::new(format_args!("{context}: {e}")))
    }
}

pub(crate) fn require(ok: bool, message: impl fmt::Display) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Failure::new(message))
    }
}

pub(crate) fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("platform/xtask")
}

pub(crate) fn successful(output: Output, command: &str) -> Result<Output> {
    if output.status.success() {
        return Ok(output);
    }
    // Cargo compiler artifacts can fill stdout; prioritize the rendered diagnostics on stderr.
    let bytes = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    let tail = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(8192)..]);
    Err(Failure::new(format_args!(
        "{command} exited {}: {}",
        output.status,
        tail.trim()
    )))
}

pub(crate) struct Suite {
    pub(crate) builds: Builds,
    synthetic_description: OnceCell<Result<HostDescription>>,
    neutral_description: OnceCell<Result<HostDescription>>,
    scratch: PathBuf,
}

impl Suite {
    pub(crate) fn new() -> Result<Self> {
        let builds = Builds::new()?;
        // Keep transient work out of both the checkout and Cargo output by default.
        // An override selects a parent, not a reusable or caller-owned run directory.
        let target = builds.target_dir();
        let leaf = target
            .file_name()
            .ok_or_else(|| Failure::new("Cargo target must have a directory name"))?;
        let parent = match env::var_os("SCO_PILOT_SCRATCH") {
            Some(dir) if !dir.is_empty() => {
                std::path::absolute(dir).explain("locating pilot scratch parent")?
            }
            Some(_) => return Err(Failure::new("SCO_PILOT_SCRATCH must not be empty")),
            None if target.starts_with(workspace_root()) => env::temp_dir(),
            None => target.parent().expect("target has a leaf").to_owned(),
        };
        fs::create_dir_all(&parent).explain(format_args!("creating {}", parent.display()))?;
        if target.try_exists().explain("checking Cargo target")? {
            let target = fs::canonicalize(target).explain("resolving Cargo target")?;
            let real_parent =
                fs::canonicalize(&parent).explain("resolving pilot scratch parent")?;
            require(
                !real_parent.starts_with(&target),
                "pilot scratch must be outside the Cargo target",
            )?;
        }
        for suffix in 0u32.. {
            let mut name = leaf.to_owned();
            name.push(format!("-pilot-{}-{suffix}", std::process::id()));
            let scratch = parent.join(name);
            match fs::create_dir(&scratch) {
                Ok(()) => {
                    return Ok(Self {
                        builds,
                        synthetic_description: OnceCell::new(),
                        neutral_description: OnceCell::new(),
                        scratch,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).explain(format_args!("creating {}", scratch.display())),
            }
        }
        Err(Failure::new("no unique pilot scratch directory available"))
    }

    pub(crate) fn host(&self) -> Result<&Path> {
        self.builds.host(&self.scratch, true)
    }

    fn neutral_host(&self) -> Result<&Path> {
        self.builds.host(&self.scratch, false)
    }

    pub(crate) fn description(&self, synthetic: bool) -> Result<&HostDescription> {
        let slot = if synthetic {
            &self.synthetic_description
        } else {
            &self.neutral_description
        };
        slot.get_or_init(|| host::describe_host(self.builds.host(&self.scratch, synthetic)?))
            .as_ref()
            .map_err(Clone::clone)
    }

    pub(crate) fn scenario(&self, id: &str) -> Result<ScenarioRoot<'_>> {
        let root = self.scratch.join(id);
        let store = root.join("install");
        fs::create_dir(&root)
            .explain(format_args!("creating fresh scenario {}", root.display()))?;
        fs::create_dir(&store)
            .explain(format_args!("creating install root {}", store.display()))?;
        Ok(ScenarioRoot {
            suite: self,
            root,
            store,
            installed: BTreeMap::new(),
            runs: Cell::new(0),
        })
    }
}

impl Drop for Suite {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.scratch) {
            eprintln!(
                "xtask: could not remove {}: {error}",
                self.scratch.display()
            );
        }
    }
}

pub(crate) struct ScenarioRoot<'a> {
    suite: &'a Suite,
    root: PathBuf,
    store: PathBuf,
    installed: BTreeMap<&'static str, Installed>,
    runs: Cell<usize>,
}

impl ScenarioRoot<'_> {
    pub(crate) fn directory(&self) -> &Path {
        &self.root
    }

    pub(crate) fn install_root(&self) -> &Path {
        &self.store
    }

    pub(crate) fn install(&mut self, id: &'static str) -> Result<()> {
        let example = build::example_directory(id);
        let library = self.suite.builds.example(id, &example)?;
        self.install_built(id, &example, &library)
    }

    pub(crate) fn install_built(
        &mut self,
        id: &'static str,
        example: &Path,
        library: &Path,
    ) -> Result<()> {
        require(
            !self.installed.contains_key(id),
            format_args!("duplicate install {id}"),
        )?;
        let installed = install::install(
            self.install_root(),
            &self.directory().join(id),
            example,
            library,
        )?;
        require(
            installed.manifest.plugin.id == id,
            format_args!("installed package is not {id}"),
        )?;
        self.installed.insert(id, installed);
        Ok(())
    }

    pub(crate) fn object(&self, id: &str) -> Result<&Installed> {
        self.installed
            .get(id)
            .ok_or_else(|| Failure::new(format_args!("{id} not installed")))
    }
}
