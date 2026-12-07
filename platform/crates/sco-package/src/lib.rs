// SPDX-License-Identifier: GPL-3.0-only

mod archive;
mod canonical;
mod fs_guard;
mod inventory;
mod lock;
mod manifest;
mod resolve;
mod store;
mod version;
pub mod wasm_bundle;

use std::{error::Error, fmt, io, path::Path};

pub use archive::{pack, sha256_file, PackagePin};
pub use lock::{
    Binding, Candidate, Dependency, HostDescription, Lock, LockedPackage, LockedProfile, Origin,
    Publication, TargetReceipt,
};
pub use resolve::resolve;

pub use manifest::{
    read_manifest, External, Kind, Manifest, Permissions, Platform, Plugin, Profile,
};
pub use store::{Installed, Store};
pub use version::{interface_matches, interface_version, package_matches, platform_matches};

pub fn sha256_bytes(bytes: &[u8]) -> String {
    inventory::hash(bytes)
}

const INVALID_MANIFEST: &str = "PKG-001";
const MISSING_OBJECT: &str = "PKG-015";
const ARCHIVE_MISMATCH: &str = "PKG-016";
const INVALID_INVENTORY: &str = "PKG-017";
const INVALID_LAYOUT: &str = "PKG-018";
const INVALID_OBJECT: &str = "PKG-019";
const IO_ERROR: &str = "PKG-020";

#[derive(Debug)]
pub struct PackageError {
    code: &'static str,
    message: String,
    source: Option<io::Error>,
}

impl PackageError {
    pub fn code(&self) -> &'static str {
        self.code
    }

    fn new(code: &'static str, message: String) -> Self {
        Self {
            code,
            message,
            source: None,
        }
    }

    fn at(code: &'static str, path: &Path, message: impl fmt::Display) -> Self {
        Self::new(code, format!("{}: {message}", path.display()))
    }

    fn io(context: &str, path: &Path, source: io::Error) -> Self {
        Self {
            code: IO_ERROR,
            message: format!("{context} {}", path.display()),
            source: Some(source),
        }
    }
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(source) = &self.source {
            write!(f, ": {source}")?;
        }
        Ok(())
    }
}

impl Error for PackageError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_ref().map(|err| err as &dyn Error)
    }
}
