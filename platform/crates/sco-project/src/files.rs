// SPDX-License-Identifier: GPL-3.0-only
use super::{Code, Diagnostic, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileId {
    pub bytes: u64,
    pub sha256: String,
}
impl FileId {
    pub(super) fn read(path: &Path, stage: &'static str) -> Result<Self> {
        let hash = || -> io::Result<Self> {
            let mut file = BufReader::new(File::open(path)?);
            let mut hash = Sha256::new();
            let bytes = io::copy(&mut file, &mut hash)?;
            Ok(Self {
                bytes,
                sha256: format!("{:x}", hash.finalize()),
            })
        };
        hash().map_err(|error| Diagnostic::io(stage, path, error))
    }
}
#[derive(Debug, Serialize)]
pub struct Artifact {
    pub role: &'static str,
    pub path: PathBuf,
    #[serde(flatten)]
    pub identity: FileId,
}
impl Artifact {
    pub(super) fn read(role: &'static str, path: PathBuf, stage: &'static str) -> Result<Self> {
        let identity = FileId::read(&path, stage)?;
        Ok(Self {
            role,
            path,
            identity,
        })
    }
}
pub(super) fn write_file(path: &Path, bytes: impl AsRef<[u8]>, stage: &'static str) -> Result<()> {
    create_new(path, stage)?
        .write_all(bytes.as_ref())
        .map_err(|error| Diagnostic::io(stage, path, error))
}
pub(super) fn copy_file(from: &Path, to: &Path, stage: &'static str) -> Result<()> {
    let mut source = File::open(from).map_err(|error| Diagnostic::io(stage, from, error))?;
    let mut dest = create_new(to, stage)?;
    io::copy(&mut source, &mut dest)
        .map(|_| ())
        .map_err(|error| Diagnostic::io(stage, to, error))
}
fn create_new(path: &Path, stage: &'static str) -> Result<File> {
    File::create_new(path).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            Diagnostic::new(
                Code::Collision,
                stage,
                format_args!("{} already exists", path.display()),
            )
        } else {
            Diagnostic::io(stage, path, error)
        }
    })
}
pub(super) fn existing_file(path: &Path, stage: &'static str) -> Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(Diagnostic::new(
            Code::Invalid,
            stage,
            format_args!("{} is not a file", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Diagnostic::new(
            Code::Missing,
            stage,
            format_args!("{} is missing", path.display()),
        )),
        Err(error) => Err(Diagnostic::io(stage, path, error)),
    }
}
pub(super) fn canonical(path: &Path, stage: &'static str) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(|error| Diagnostic::io(stage, path, error))
}
pub(super) fn read_toml<T: serde::de::DeserializeOwned>(
    path: &Path,
    stage: &'static str,
) -> Result<T> {
    existing_file(path, stage)?;
    let text = fs::read_to_string(path).map_err(|e| Diagnostic::io(stage, path, e))?;
    toml::from_str(&text).map_err(|e| {
        Diagnostic::new(
            Code::Invalid,
            stage,
            format_args!("{}: {e}", path.display()),
        )
    })
}
pub(super) fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    stage: &'static str,
) -> Result<T> {
    let file = File::open(path).map_err(|e| Diagnostic::io(stage, path, e))?;
    serde_json::from_reader(BufReader::new(file)).map_err(|e| {
        Diagnostic::new(
            Code::Receipt,
            stage,
            format_args!("{}: {e}", path.display()),
        )
    })
}
pub(super) fn new_directory(parent: &Path, stem: &str, stage: &'static str) -> Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(parent).map_err(|e| Diagnostic::io(stage, parent, e))?;
    loop {
        let path = parent.join(format!(
            "{stem}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(Diagnostic::io(stage, &path, e)),
        }
    }
}
pub(super) struct Scratch(Option<PathBuf>);
impl Scratch {
    pub(super) fn new(parent: &Path, stem: &str, stage: &'static str) -> Result<Self> {
        Ok(Self(Some(new_directory(parent, stem, stage)?)))
    }
    pub(super) fn path(&self) -> &Path {
        self.0.as_deref().expect("live scratch")
    }
    pub(super) fn persist(mut self) {
        self.0.take();
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            if let Err(e) = fs::remove_dir_all(&path) {
                eprintln!("sco: could not remove {}: {e}", path.display());
            }
        }
    }
}
pub(super) fn work_area() -> Result<PathBuf> {
    let base = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let base =
        std::path::absolute(&base).map_err(|e| Diagnostic::io("work directory", &base, e))?;
    Ok(base.join("sco-project-work"))
}
