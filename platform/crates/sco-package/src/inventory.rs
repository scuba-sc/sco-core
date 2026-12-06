// SPDX-License-Identifier: GPL-3.0-only

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    fs_guard, manifest, Kind, Manifest, PackageError, INVALID_INVENTORY, INVALID_LAYOUT,
    INVALID_OBJECT,
};

pub(crate) const FILENAME: &str = "package.json";
pub(crate) const MAX_FILES: usize = 4096;
pub(crate) const MAX_BYTES: u64 = 2_147_483_647;
// A canonical row with a 240-byte portable path, digest and length fits in 384 bytes.
pub(crate) const MAX_INVENTORY_BYTES: u64 = (MAX_FILES * 384) as u64;

// Field declarations follow JCS key order. All keys, paths and digests are ASCII and integers are
// bounded by MAX_BYTES, so compact serde_json output + LF is JCS for this closed schema.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    pub files: Vec<Member>,
    pub schema: u32,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Member {
    pub bytes: u64,
    pub path: String,
    pub sha256: String,
}

pub(crate) struct Verified {
    pub manifest: Manifest,
    pub digest: String,
    pub inventory_to_write: Option<Vec<u8>>,
}

pub(crate) fn digest_ok(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn visit(
    root: &Path,
    code: &'static str,
    pack_input: bool,
    mut file: impl FnMut(&str, &Path, u64) -> Result<(), PackageError>,
) -> Result<u64, PackageError> {
    struct Count {
        content: usize,
        bytes: u64,
    }
    fn walk(
        dir: &Path,
        relative: &str,
        code: &'static str,
        pack_input: bool,
        count: &mut Count,
        streams: &impl Fn(&Path) -> Result<(), PackageError>,
        file: &mut impl FnMut(&str, &Path, u64) -> Result<(), PackageError>,
    ) -> Result<(), PackageError> {
        streams(dir)?;
        let mut seen = BTreeSet::new();
        for entry in fs::read_dir(dir).map_err(|e| PackageError::io("list directory", dir, e))? {
            let entry = entry.map_err(|e| PackageError::io("read directory entry", dir, e))?;
            let path = entry.path();
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| PackageError::at(code, &path, "non-ASCII member name"))?;
            let member = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            if !fs_guard::member_path(&member) {
                return Err(PackageError::at(
                    code,
                    &path,
                    "invalid portable member path",
                ));
            }
            if !seen.insert(name.to_ascii_lowercase()) {
                return Err(PackageError::at(code, &path, "case-folded path collision"));
            }
            let metadata = entry
                .metadata()
                .map_err(|e| PackageError::io("inspect member", &path, e))?;
            if !fs_guard::ordinary(&metadata) {
                return Err(PackageError::at(
                    code,
                    &path,
                    "link, reparse point or special member",
                ));
            }
            if relative.is_empty() {
                let allowed = if metadata.is_dir() {
                    matches!(name.as_str(), "payload" | "notices")
                } else {
                    name == manifest::FILENAME || (!pack_input && name == FILENAME)
                };
                if !allowed {
                    return Err(PackageError::at(
                        code,
                        &path,
                        "unexpected root member or type",
                    ));
                }
            }
            if metadata.is_dir() {
                walk(&path, &member, code, pack_input, count, streams, file)?;
            } else {
                let len = metadata.len();
                if member != FILENAME {
                    // Reserve one file slot for the generated inventory even when not supplied.
                    count.content += 1;
                    if count.content >= MAX_FILES || len > MAX_BYTES - count.bytes {
                        return Err(PackageError::at(
                            code,
                            &path,
                            "package file count/byte limit exceeded",
                        ));
                    }
                    count.bytes += len;
                }
                if (member == FILENAME && len > MAX_INVENTORY_BYTES)
                    || (member == manifest::FILENAME && len > manifest::MAX_BYTES)
                {
                    return Err(PackageError::at(code, &path, "metadata file too large"));
                }
                // Extra streams are part of certifying a package tree, not of parsing the
                // default stream of a loose author manifest on a developer filesystem.
                streams(&path)?;
                file(&member, &path, len)?;
            }
        }
        if !pack_input && seen.is_empty() && !relative.is_empty() {
            return Err(PackageError::at(
                code,
                dir,
                "empty directory is not an inventory member",
            ));
        }
        Ok(())
    }
    let mut count = Count {
        content: 0,
        bytes: 0,
    };
    let streams = fs_guard::stream_check(root, code)?;
    walk(root, "", code, pack_input, &mut count, &streams, &mut file)?;
    Ok(count.bytes)
}

/// Copies only ordinary files into a fresh private stage. Do not use fs::copy: on Windows that
/// may copy filesystem metadata or extra streams. Neither source nor installed input is mutated.
pub(crate) fn copy_tree(source: &Path, stage: &Path) -> Result<(), PackageError> {
    visit(
        source,
        INVALID_INVENTORY,
        false,
        |member, path, expected| {
            let (input, len) = fs_guard::file(path, INVALID_INVENTORY)?;
            if len != expected {
                return Err(PackageError::at(
                    INVALID_INVENTORY,
                    path,
                    "file changed before copying",
                ));
            }
            let dest = stage.join(member);
            let parent = dest.parent().expect("member has stage parent");
            fs::create_dir_all(parent)
                .map_err(|e| PackageError::io("create staged directory", parent, e))?;
            let mut out = File::create_new(&dest)
                .map_err(|e| PackageError::io("create staged file", &dest, e))?;
            let copied = io::copy(&mut input.take(len + 1), &mut out)
                .map_err(|e| PackageError::io("stage file", &dest, e))?;
            if copied != len {
                return Err(PackageError::at(
                    INVALID_INVENTORY,
                    path,
                    "file changed size while copying",
                ));
            }
            Ok(())
        },
    )?;
    Ok(())
}

/// Rebuild the inventory from every byte of the tree. Untrusted inventory paths are never opened.
pub(crate) fn inspect(root: &Path, pin: Option<&str>) -> Result<Verified, PackageError> {
    let code = if pin.is_some() {
        INVALID_OBJECT
    } else {
        INVALID_INVENTORY
    };
    let layout_code = if pin.is_some() {
        INVALID_OBJECT
    } else {
        INVALID_LAYOUT
    };
    let inventory_path = root.join(FILENAME);
    let mut supplied = if let Some(expected) = pin {
        let bytes =
            fs_guard::read_small(&inventory_path, MAX_INVENTORY_BYTES, code).map_err(|e| {
                if e.source
                    .as_ref()
                    .is_some_and(|io| io.kind() == io::ErrorKind::NotFound)
                {
                    PackageError::at(code, &inventory_path, "missing pinned inventory")
                } else {
                    e
                }
            })?;
        let observed = hash(&bytes);
        if observed != expected {
            return Err(PackageError::at(
                code,
                &inventory_path,
                format_args!("expected digest {expected}, observed {observed}"),
            ));
        }
        Some(bytes)
    } else {
        None
    };
    let mut manifest_bytes = None;
    let mut inventory = Inventory {
        files: Vec::new(),
        schema: 1,
    };
    let content_size = visit(root, code, false, |member, path, expected| {
        let (bytes, sha256) = match member {
            FILENAME => {
                if supplied.is_none() {
                    supplied = Some(fs_guard::read_small(path, MAX_INVENTORY_BYTES, code)?);
                }
                return Ok(());
            }
            manifest::FILENAME => {
                let content = fs_guard::read_small(path, manifest::MAX_BYTES, code)?;
                let row = (content.len() as u64, hash(&content));
                manifest_bytes = Some(content);
                row
            }
            _ => {
                let (input, len) = fs_guard::file(path, code)?;
                if len != expected {
                    return Err(PackageError::at(
                        code,
                        path,
                        "file changed before verification",
                    ));
                }
                let mut sha = Sha256::new();
                let size = io::copy(&mut input.take(len + 1), &mut sha)
                    .map_err(|e| PackageError::io("hash file", path, e))?;
                (size, format!("{:x}", sha.finalize()))
            }
        };
        if bytes != expected {
            return Err(PackageError::at(
                code,
                path,
                "file changed size during verification",
            ));
        }
        inventory.files.push(Member {
            bytes,
            path: member.into(),
            sha256,
        });
        Ok(())
    })?;
    inventory.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let manifest_path = root.join(manifest::FILENAME);
    let raw = manifest_bytes
        .ok_or_else(|| PackageError::at(layout_code, &manifest_path, "missing manifest"))?;
    let canonical = inventory.canonical_bytes(&inventory_path, code)?;
    if canonical.len() as u64 > MAX_BYTES - content_size {
        return Err(PackageError::at(
            code,
            &inventory_path,
            "package byte limit exceeded",
        ));
    }
    let digest = pin.map_or_else(|| hash(&canonical), str::to_owned);
    if let Some(bytes) = supplied.as_ref().filter(|bytes| *bytes != &canonical) {
        // Only decode on a mismatch, for diagnostics: equality with canonical bytes already checks
        // every key, shape, order, length and digest, including duplicates and the trailing LF.
        let declared: Inventory = serde_json::from_slice(bytes)
            .map_err(|e| PackageError::at(code, &inventory_path, e))?;
        if declared.files.iter().any(|row| {
            !fs_guard::member_path(&row.path) || !digest_ok(&row.sha256) || row.bytes > MAX_BYTES
        }) {
            return Err(PackageError::at(
                code,
                &inventory_path,
                "invalid inventory file record",
            ));
        }
        let mut declared = declared.files.iter();
        let mut actual = inventory.files.iter();
        loop {
            match (declared.next(), actual.next()) {
                (Some(a), Some(b)) if a == b => continue,
                (None, None) => {
                    return Err(PackageError::at(
                        code,
                        &inventory_path,
                        "wrong schema or noncanonical inventory bytes",
                    ));
                }
                (a, b) => {
                    return Err(PackageError::at(
                        code,
                        &inventory_path,
                        format_args!("inventory mismatch: declared {a:?}, observed {b:?}"),
                    ));
                }
            }
        }
    }
    let (manifest, notices) = manifest::parse(&raw, &manifest_path)?;
    inventory.validate_layout(&manifest, notices, &manifest_path, layout_code)?;
    Ok(Verified {
        manifest,
        digest,
        inventory_to_write: supplied.is_none().then_some(canonical),
    })
}

impl Inventory {
    pub(crate) fn canonical_bytes(
        &self,
        path: &Path,
        code: &'static str,
    ) -> Result<Vec<u8>, PackageError> {
        let mut bytes = serde_json::to_vec(self).map_err(|e| PackageError::at(code, path, e))?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    pub(crate) fn validate_layout(
        &self,
        manifest: &Manifest,
        notices: Vec<String>,
        manifest_path: &Path,
        layout_code: &'static str,
    ) -> Result<(), PackageError> {
        let contains = |path: &str| {
            self.files
                .binary_search_by(|r| r.path.as_str().cmp(path))
                .is_ok()
        };
        if let Some(entry) = manifest
            .plugin
            .entry
            .as_ref()
            .filter(|entry| !contains(entry))
        {
            return Err(PackageError::at(
                layout_code,
                manifest_path,
                format_args!("plugin.entry {entry:?} is not an exact inventory file"),
            ));
        }
        for notice in notices {
            if !contains(&notice) {
                return Err(PackageError::at(
                    layout_code,
                    manifest_path,
                    format_args!("plugin.license requires {notice}"),
                ));
            }
        }
        let payload = self.files.iter().any(|f| f.path.starts_with("payload/"));
        if (manifest.plugin.kind == Kind::Profile && payload)
            || (manifest.plugin.kind == Kind::Data && !payload)
        {
            return Err(PackageError::at(
                layout_code,
                manifest_path,
                "payload inconsistent with plugin.kind",
            ));
        }
        Ok(())
    }
}
