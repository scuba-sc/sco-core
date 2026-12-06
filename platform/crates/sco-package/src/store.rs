// SPDX-License-Identifier: GPL-3.0-only

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    archive, fs_guard, inventory, Manifest, PackageError, PackagePin, INVALID_INVENTORY,
    INVALID_OBJECT, MISSING_OBJECT,
};

#[derive(Debug, Clone)]
pub struct Installed {
    pub digest: String,
    pub root: PathBuf,
    pub manifest: Manifest,
    pub entry: Option<PathBuf>,
    /// Present only for a schema-1 distribution object, never for a legacy directory receipt.
    pub pin: Option<PackagePin>,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Directory-stage identity is SHA-256(canonical package.json), not a prospective ZIP hash.
    pub fn install_directory(&self, source: &Path) -> Result<Installed, PackageError> {
        let source = fs_guard::absolute(source)?;
        fs_guard::directory(&source, false, INVALID_INVENTORY)?;
        let root = fs_guard::absolute(&self.root)?;
        let staging = root.join("staging");
        if staging.starts_with(&source) {
            return Err(PackageError::at(
                INVALID_INVENTORY,
                &source,
                "staging must be outside the source tree",
            ));
        }
        let objects = root.join("store").join("sha256");
        fs_guard::directory(&objects, true, INVALID_OBJECT)?;
        fs_guard::directory(&staging, true, INVALID_OBJECT)?;
        let stage = Stage::new(&staging)?;
        inventory::copy_tree(&source, &stage.path)?;
        let mut verified = inventory::inspect(&stage.path, None)?;
        if let Some(bytes) = verified.inventory_to_write.take() {
            let path = stage.path.join(inventory::FILENAME);
            let mut file = File::create_new(&path)
                .map_err(|e| PackageError::io("create staged inventory", &path, e))?;
            file.write_all(&bytes)
                .map_err(|e| PackageError::io("write staged inventory", &path, e))?;
        }
        self.publish(stage, &objects, verified.digest, verified.manifest, None)
    }

    /// Authenticate on one opened handle before creating any object or executing any code.
    pub fn install_archive(
        &self,
        archive_path: &Path,
        pin: &PackagePin,
    ) -> Result<Installed, PackageError> {
        let input = archive::pinned_input(archive_path, pin)?;
        let root = fs_guard::absolute(&self.root)?;
        let staging = root.join("staging");
        let objects = root.join("store").join("sha256");
        fs_guard::directory(&objects, true, INVALID_OBJECT)?;
        fs_guard::directory(&staging, true, INVALID_OBJECT)?;
        let stage = Stage::new(&staging)?;
        let manifest = archive::extract(input, archive_path, &stage.path, pin)?;
        self.publish(
            stage,
            &objects,
            pin.sha256.clone(),
            manifest,
            Some(pin.clone()),
        )
    }

    fn publish(
        &self,
        mut stage: Stage,
        objects: &Path,
        digest: String,
        manifest: Manifest,
        pin: Option<PackagePin>,
    ) -> Result<Installed, PackageError> {
        let dest = objects.join(&digest);
        match fs_guard::rename_new(&stage.path, &dest) {
            Ok(()) => {
                stage.published = true;
                Ok(Self::installed(dest, digest, manifest, pin))
            }
            // Windows may report ACCESS_DENIED rather than ALREADY_EXISTS for a directory. The
            // no-replace operation failed; never remove or repair the destination. Verify it.
            Err(e) => match fs::symlink_metadata(&dest) {
                Ok(_) => {
                    let installed = self.open(&digest)?;
                    if installed.pin != pin {
                        return Err(PackageError::at(
                            INVALID_OBJECT,
                            &dest,
                            "existing object has a different transport pin",
                        ));
                    }
                    Ok(installed)
                }
                Err(probe) if probe.kind() == io::ErrorKind::NotFound => {
                    Err(PackageError::io("publish staged directory", &dest, e))
                }
                Err(probe) => Err(PackageError::io(
                    "inspect publish destination",
                    &dest,
                    probe,
                )),
            },
        }
    }

    /// Resolve only the caller's exact digest. Recheck the full tree, not just the primary entry:
    /// an unlisted or changed package-local native dependency must not reach the loader.
    pub fn open(&self, digest: &str) -> Result<Installed, PackageError> {
        if !inventory::digest_ok(digest) {
            return Err(PackageError::new(
                INVALID_OBJECT,
                "object key must be 64 lowercase SHA-256 hex digits".into(),
            ));
        }
        let root = fs_guard::absolute(&self.root)?
            .join("store")
            .join("sha256")
            .join(digest);
        fs_guard::directory(&root, false, INVALID_OBJECT).map_err(|e| {
            if e.source
                .as_ref()
                .is_some_and(|source| source.kind() == io::ErrorKind::NotFound)
            {
                PackageError::at(
                    MISSING_OBJECT,
                    &root,
                    "pinned directory object not installed",
                )
            } else {
                e
            }
        })?;
        let inv = root.join(inventory::FILENAME);
        let raw = fs_guard::read_small(&inv, inventory::MAX_INVENTORY_BYTES, INVALID_OBJECT)
            .map_err(|e| {
                if e.source
                    .as_ref()
                    .is_some_and(|s| s.kind() == io::ErrorKind::NotFound)
                {
                    PackageError::at(INVALID_OBJECT, &inv, "missing pinned inventory")
                } else {
                    e
                }
            })?;
        // Existing directory-only API uses an inventory digest. Archive addresses bind the
        // entire canonical wire image; re-emitting to a hash verifies it without a second ZIP.
        if inventory::hash(&raw) == digest {
            let verified = inventory::inspect(&root, Some(digest))?;
            return Ok(Self::installed(
                root,
                verified.digest,
                verified.manifest,
                None,
            ));
        }
        let tree = archive::Prepared::tree(&root, true).map_err(|mut e| {
            if e.code != crate::IO_ERROR {
                e.code = INVALID_OBJECT;
            }
            e
        })?;
        let pin = tree.emit(&root, io::sink(), INVALID_OBJECT)?;
        if pin.sha256 != digest {
            return Err(PackageError::at(
                INVALID_OBJECT,
                &root,
                format_args!("expected archive {digest}, reconstructed {}", pin.sha256),
            ));
        }
        Ok(Self::installed(
            root,
            digest.to_owned(),
            tree.manifest,
            Some(pin),
        ))
    }

    fn installed(
        root: PathBuf,
        digest: String,
        manifest: Manifest,
        pin: Option<PackagePin>,
    ) -> Installed {
        let entry = manifest.plugin.entry.as_ref().map(|p| root.join(p));
        Installed {
            root,
            digest,
            manifest,
            pin,
            entry,
        }
    }
}

struct Stage {
    path: PathBuf,
    published: bool,
}

impl Stage {
    fn new(parent: &Path) -> Result<Self, PackageError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("sco-{}-{serial}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        published: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(PackageError::io(
                        "create private staging directory",
                        &path,
                        e,
                    ));
                }
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
