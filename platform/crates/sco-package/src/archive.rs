// SPDX-License-Identifier: GPL-3.0-only
//! The schema-1 ZIP subset is deliberately a single encoding. Installation checks its entire
//! local stream, central directory and trailer. Payloads are streamed, not collected in RAM.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    fs_guard,
    inventory::{self, Inventory, Member, MAX_BYTES, MAX_FILES},
    manifest, Kind, Manifest, PackageError, ARCHIVE_MISMATCH, INVALID_INVENTORY, INVALID_LAYOUT,
    INVALID_OBJECT, MISSING_OBJECT,
};

type Result<T, E = PackageError> = std::result::Result<T, E>;
const LOCAL: u32 = 0x04034b50;
const CENTRAL: u32 = 0x02014b50;
const END: u32 = 0x06054b50;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackagePin {
    pub id: String,
    pub version: String,
    pub target: String,
    pub manifest_sha256: String,
    pub sha256: String,
    pub bytes: u64,
    pub inventory_sha256: String,
}

impl std::fmt::Display for PackagePin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{} ({})", self.id, self.version, self.target)
    }
}

impl PackagePin {
    pub fn validate(&self) -> Result<()> {
        if !manifest::extension_id(&self.id)
            || crate::version::exact_package(&self.version).is_none()
            || !matches!(self.target.as_str(), "windows-x86_64" | "any")
            || !(22..=MAX_BYTES).contains(&self.bytes)
            || [&self.sha256, &self.inventory_sha256, &self.manifest_sha256]
                .iter()
                .any(|v| !inventory::digest_ok(v))
        {
            return Err(PackageError::new(
                INVALID_LAYOUT,
                format!(
                    "invalid coordinate, byte count or SHA-256 in archive pin for {}",
                    self.id
                ),
            ));
        }
        Ok(())
    }
    pub(crate) fn matches_manifest(&self, manifest: &Manifest) -> Result<()> {
        let hash = manifest.normalized_hash(false)?;
        if self.id != manifest.plugin.id
            || self.version != manifest.plugin.version
            || self.target != manifest.platform.target
            || self.manifest_sha256 != hash
        {
            return Err(PackageError::new(
                INVALID_LAYOUT,
                format!(
                    "pin {}/{}/{} manifest {} disagrees with {}/{}/{} manifest {hash}",
                    self.id,
                    self.version,
                    self.target,
                    self.manifest_sha256,
                    manifest.plugin.id,
                    manifest.plugin.version,
                    manifest.platform.target
                ),
            ));
        }
        self.validate()
    }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    // Host/Cargo binaries can have hard links; hashing a build receipt does not admit a store file.
    let mut input = File::open(path).map_err(|e| PackageError::io("open for SHA-256", path, e))?;
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash).map_err(|e| PackageError::io("hash", path, e))?;
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Default)]
struct Fingerprint {
    crc: crc32fast::Hasher,
    sha: Sha256,
}
impl Write for Fingerprint {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.crc.update(bytes);
        self.sha.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Fingerprint {
    fn finish(self) -> (u32, String) {
        (self.crc.finalize(), format!("{:x}", self.sha.finalize()))
    }
}
struct Tee<'a, A, B>(&'a mut A, &'a mut B);
impl<A: Write, B: Write> Write for Tee<'_, A, B> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_all(buf)?;
        self.1.write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()?;
        self.1.flush()
    }
}

#[derive(Debug)]
struct Entry {
    name: String,
    crc: u32,
    size: u32,
    offset: u32,
}
impl Entry {
    fn local(&self) -> [u8; 30] {
        let mut h = [0; 30];
        h[..4].copy_from_slice(&LOCAL.to_le_bytes());
        h[4..6].copy_from_slice(&20_u16.to_le_bytes());
        h[12..14].copy_from_slice(&33_u16.to_le_bytes());
        h[14..18].copy_from_slice(&self.crc.to_le_bytes());
        h[18..22].copy_from_slice(&self.size.to_le_bytes());
        h[22..26].copy_from_slice(&self.size.to_le_bytes());
        h[26..28].copy_from_slice(&(self.name.len() as u16).to_le_bytes());
        h
    }
    fn central(&self, executable: bool) -> [u8; 46] {
        let mut h = [0; 46];
        h[..4].copy_from_slice(&CENTRAL.to_le_bytes());
        h[4..6].copy_from_slice(&0x0314_u16.to_le_bytes());
        h[6..30].copy_from_slice(&self.local()[4..28]);
        let mode: u32 = if executable { 0o100755 } else { 0o100644 };
        h[38..42].copy_from_slice(&(mode << 16).to_le_bytes());
        h[42..46].copy_from_slice(&self.offset.to_le_bytes());
        h
    }
}
fn directory<'a>(
    entries: impl ExactSizeIterator<Item = &'a Entry>,
    offset: u32,
    manifest: &Manifest,
) -> Vec<u8> {
    let count = (entries.len() as u16).to_le_bytes();
    let mut bytes = Vec::new();
    for e in entries {
        let executable = manifest.plugin.kind == Kind::External
            && manifest.plugin.entry.as_deref() == Some(e.name.as_str());
        bytes.extend(e.central(executable));
        bytes.extend_from_slice(e.name.as_bytes());
    }
    let size = (bytes.len() as u32).to_le_bytes();
    bytes.extend(END.to_le_bytes());
    bytes.extend([0; 4]);
    bytes.extend(count);
    bytes.extend(count);
    bytes.extend(size);
    bytes.extend(offset.to_le_bytes());
    bytes.extend([0; 2]);
    bytes
}

enum Content {
    Inline(Vec<u8>),
    File(PathBuf),
}
struct PackedEntry {
    meta: Entry,
    content: Content,
    sha: String,
}
pub(crate) struct Prepared {
    pub manifest: Manifest,
    pub inventory_hash: String,
    entries: Vec<PackedEntry>,
    end: Vec<u8>,
    bytes: u64,
}

fn normalized_manifest(
    mut bytes: Vec<u8>,
    path: &Path,
    code: &'static str,
    installed: bool,
) -> Result<Vec<u8>> {
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        return Err(PackageError::at(code, path, "manifest has UTF-8 BOM"));
    }
    if bytes.contains(&b'\r') {
        if installed {
            return Err(PackageError::at(code, path, "archive manifest contains CR"));
        }
        let mut out = 0;
        for i in 0..bytes.len() {
            if bytes[i] == b'\r' {
                if bytes.get(i + 1) != Some(&b'\n') {
                    return Err(PackageError::at(code, path, "bare CR in manifest"));
                }
            } else {
                bytes[out] = bytes[i];
                out += 1;
            }
        }
        bytes.truncate(out);
    }
    if !bytes.ends_with(b"\n") {
        if installed {
            return Err(PackageError::at(
                code,
                path,
                "archive manifest lacks final LF",
            ));
        }
        bytes.push(b'\n');
    }
    Ok(bytes)
}

impl Prepared {
    pub(crate) fn tree(root: &Path, installed: bool) -> Result<Self> {
        let code = if installed {
            INVALID_OBJECT
        } else {
            INVALID_INVENTORY
        };
        let layout = if installed {
            INVALID_OBJECT
        } else {
            INVALID_LAYOUT
        };
        fs_guard::directory(root, false, code)?;
        let manifest_path = root.join(manifest::FILENAME);
        let inventory_path = root.join(inventory::FILENAME);
        let mut author = None;
        let mut supplied = None;
        let mut entries = Vec::new();
        inventory::visit(root, code, !installed, |name, path, len| {
            if name == inventory::FILENAME {
                supplied = Some(fs_guard::read_small(
                    path,
                    inventory::MAX_INVENTORY_BYTES,
                    code,
                )?);
                return Ok(());
            }
            let (content, size, crc, sha) = if name == manifest::FILENAME {
                let raw = normalized_manifest(
                    fs_guard::read_small(path, manifest::MAX_BYTES, code)?,
                    path,
                    code,
                    installed,
                )?;
                author = Some(manifest::parse(&raw, path)?);
                let size = raw.len() as u32;
                let crc = crc32fast::hash(&raw);
                let sha = inventory::hash(&raw);
                (Content::Inline(raw), size, crc, sha)
            } else {
                let (f, size) = fs_guard::file(path, code)?;
                let mut hashes = Fingerprint::default();
                let copied = io::copy(&mut f.take(len + 1), &mut hashes)
                    .map_err(|e| PackageError::io("fingerprint member", path, e))?;
                if size != len || copied != len {
                    return Err(PackageError::at(
                        code,
                        path,
                        "member changed during fingerprinting",
                    ));
                }
                let (crc, sha) = hashes.finish();
                (Content::File(path.into()), len as u32, crc, sha)
            };
            entries.push(PackedEntry {
                meta: Entry {
                    name: name.into(),
                    size,
                    crc,
                    offset: 0,
                },
                content,
                sha,
            });
            Ok(())
        })?;
        let (manifest, notices) =
            author.ok_or_else(|| PackageError::at(layout, &manifest_path, "missing manifest"))?;
        entries.sort_unstable_by(|a, b| a.meta.name.cmp(&b.meta.name));
        let inv = Inventory {
            schema: 1,
            files: entries
                .iter()
                .map(|e| Member {
                    bytes: e.meta.size.into(),
                    path: e.meta.name.clone(),
                    sha256: e.sha.clone(),
                })
                .collect(),
        };
        inv.validate_layout(&manifest, notices, &manifest_path, layout)?;
        let bytes = inv.canonical_bytes(&inventory_path, code)?;
        if installed && supplied.as_deref() != Some(bytes.as_slice()) {
            return Err(PackageError::at(
                code,
                &inventory_path,
                "missing or changed installed inventory",
            ));
        }
        let inventory_hash = inventory::hash(&bytes);
        let index = entries.partition_point(|e| e.meta.name.as_str() < inventory::FILENAME);
        entries.insert(
            index,
            PackedEntry {
                meta: Entry {
                    name: inventory::FILENAME.into(),
                    size: bytes.len() as u32,
                    crc: crc32fast::hash(&bytes),
                    offset: 0,
                },
                sha: inventory_hash.clone(),
                content: Content::Inline(bytes),
            },
        );
        let mut offset = 0_u64;
        for e in &mut entries {
            e.meta.offset = offset as u32;
            offset += 30 + e.meta.name.len() as u64 + u64::from(e.meta.size);
            if offset > MAX_BYTES {
                return Err(PackageError::at(code, root, "archive exceeds byte limit"));
            }
        }
        let end = directory(entries.iter().map(|e| &e.meta), offset as u32, &manifest);
        let bytes = offset + end.len() as u64;
        if bytes > MAX_BYTES {
            return Err(PackageError::at(code, root, "archive exceeds byte limit"));
        }
        Ok(Self {
            manifest,
            inventory_hash,
            entries,
            end,
            bytes,
        })
    }
    pub(crate) fn emit(
        &self,
        root: &Path,
        mut sink: impl Write,
        code: &'static str,
    ) -> Result<PackagePin> {
        let mut hash = Sha256::new();
        let mut output = Tee(&mut sink, &mut hash);
        let err = |e| PackageError::io("write canonical archive", root, e);
        for e in &self.entries {
            output.write_all(&e.meta.local()).map_err(err)?;
            output.write_all(e.meta.name.as_bytes()).map_err(err)?;
            match &e.content {
                Content::Inline(bytes) => output.write_all(bytes).map_err(err)?,
                Content::File(path) => {
                    let (f, len) = fs_guard::file(path, code)?;
                    let size = u64::from(e.meta.size);
                    let mut check = Sha256::new();
                    let copied = io::copy(&mut f.take(size + 1), &mut Tee(&mut output, &mut check))
                        .map_err(err)?;
                    if len != size || copied != size || format!("{:x}", check.finalize()) != e.sha {
                        return Err(PackageError::at(
                            code,
                            path,
                            "file changed during archive emission",
                        ));
                    }
                }
            }
        }
        output.write_all(&self.end).map_err(err)?;
        output.flush().map_err(err)?;
        Ok(PackagePin {
            id: self.manifest.plugin.id.clone(),
            version: self.manifest.plugin.version.clone(),
            target: self.manifest.platform.target.clone(),
            manifest_sha256: self.manifest.normalized_hash(false)?,
            sha256: format!("{:x}", hash.finalize()),
            bytes: self.bytes,
            inventory_sha256: self.inventory_hash.clone(),
        })
    }
}

/// Write a new, deterministic archive from an explicit payload/notice staging tree. Existing
/// output is never overwritten; on a write error only our incomplete output is removed.
pub fn pack(stage: &Path, output: &Path) -> Result<PackagePin> {
    let stage = fs_guard::absolute(stage)?;
    let output = fs_guard::absolute(output)?;
    if output.starts_with(&stage) {
        return Err(PackageError::at(
            INVALID_INVENTORY,
            &output,
            "archive output is inside staging input",
        ));
    }
    let prepared = Prepared::tree(&stage, false)?;
    fs_guard::directory(
        output
            .parent()
            .ok_or_else(|| PackageError::at(INVALID_LAYOUT, &output, "expected a file name"))?,
        false,
        INVALID_INVENTORY,
    )?;
    let file = File::create_new(&output)
        .map_err(|e| PackageError::io("create package archive", &output, e))?;
    let result = prepared.emit(&output, BufWriter::new(file), INVALID_INVENTORY);
    if result.is_err() {
        let _ = fs::remove_file(output);
    }
    result
}

/// Hash on the opened handle first; extraction uses that same handle, never a reopened pathname.
pub(crate) fn pinned_input(path: &Path, pin: &PackagePin) -> Result<BufReader<File>> {
    let path = fs_guard::absolute(path)?;
    let missing = |e: PackageError| {
        if e.source
            .as_ref()
            .is_some_and(|s| s.kind() == io::ErrorKind::NotFound)
        {
            PackageError::at(
                MISSING_OBJECT,
                &path,
                format_args!("{pin} missing archive {}", pin.sha256),
            )
        } else {
            e
        }
    };
    fs_guard::directory(
        path.parent()
            .ok_or_else(|| PackageError::at(INVALID_INVENTORY, &path, "expected archive file"))?,
        false,
        INVALID_INVENTORY,
    )
    .map_err(missing)?;
    let (mut file, len) = fs_guard::file(&path, INVALID_INVENTORY).map_err(missing)?;
    if len != pin.bytes {
        return Err(PackageError::at(
            ARCHIVE_MISMATCH,
            &path,
            format_args!("{pin} expected {} bytes, observed {len}", pin.bytes),
        ));
    }
    if len > MAX_BYTES {
        return Err(PackageError::at(
            INVALID_INVENTORY,
            &path,
            "archive exceeds byte limit",
        ));
    }
    let mut sha = Sha256::new();
    let actual = io::copy(&mut (&mut file).take(len + 1), &mut sha)
        .map_err(|e| PackageError::io("verify archive", &path, e))?;
    let digest = format!("{:x}", sha.finalize());
    if actual != len || digest != pin.sha256 {
        return Err(PackageError::at(
            ARCHIVE_MISMATCH,
            &path,
            format_args!(
                "{pin} expected {}/{} bytes, observed {digest}/{actual} bytes",
                pin.sha256, pin.bytes
            ),
        ));
    }
    file.rewind()
        .map_err(|e| PackageError::io("rewind verified archive", &path, e))?;
    Ok(BufReader::new(file))
}

fn exact(input: &mut impl Read, buf: &mut [u8], path: &Path) -> Result<()> {
    input.read_exact(buf).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            PackageError::at(INVALID_INVENTORY, path, "truncated ZIP record")
        } else {
            PackageError::io("read ZIP record", path, e)
        }
    })
}

/// Reject aliases and file/directory collisions at every segment, including on a case-sensitive host.
fn register_name(names: &mut BTreeMap<String, (String, bool)>, name: &str) -> bool {
    if !fs_guard::member_path(name)
        || !(name == inventory::FILENAME
            || name == manifest::FILENAME
            || name.starts_with("payload/")
            || name.starts_with("notices/"))
    {
        return false;
    }
    for (prefix, is_dir) in name
        .match_indices('/')
        .map(|(n, _)| (&name[..n], true))
        .chain(std::iter::once((name, false)))
    {
        match names.entry(prefix.to_ascii_lowercase()) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert((prefix.into(), is_dir));
            }
            std::collections::btree_map::Entry::Occupied(e)
                if is_dir && e.get().1 && e.get().0 == prefix => {}
            _ => return false,
        }
    }
    true
}

pub(crate) fn extract(
    mut input: BufReader<File>,
    path: &Path,
    stage: &Path,
    pin: &PackagePin,
) -> Result<Manifest> {
    let bad = |s: &str| PackageError::at(INVALID_INVENTORY, path, s);
    let mut entries: Vec<Entry> = Vec::new();
    let mut names = BTreeMap::new();
    let mut offset = 0_u64;
    let mut sig = [0; 4];
    loop {
        exact(&mut input, &mut sig, path)?;
        if sig != LOCAL.to_le_bytes() {
            break;
        }
        if entries.len() >= MAX_FILES {
            return Err(bad("ZIP exceeds member limit"));
        }
        let mut h = [0; 30];
        h[..4].copy_from_slice(&sig);
        exact(&mut input, &mut h[4..], path)?;
        let word =
            |at: usize| u32::from_le_bytes(h[at..at + 4].try_into().expect("fixed local header"));
        let size = word(22);
        let crc = word(14);
        let n = u16::from_le_bytes([h[26], h[27]]) as usize;
        if !(1..=240).contains(&n) || offset + 30 + n as u64 + u64::from(size) > pin.bytes {
            return Err(bad("local member length exceeds ZIP bounds"));
        }
        let mut name = vec![0; n];
        exact(&mut input, &mut name, path)?;
        let name = String::from_utf8(name).map_err(|_| bad("nonportable ZIP name"))?;
        if entries.last().is_some_and(|e| e.name >= name) || !register_name(&mut names, &name) {
            return Err(PackageError::at(
                INVALID_INVENTORY,
                path,
                format_args!("nonportable, colliding or unordered member {name:?}"),
            ));
        }
        let entry = Entry {
            name,
            crc,
            size,
            offset: offset as u32,
        };
        if entry.local() != h {
            return Err(bad("noncanonical local header"));
        }
        if (entry.name == manifest::FILENAME && u64::from(size) > manifest::MAX_BYTES)
            || (entry.name == inventory::FILENAME
                && u64::from(size) > inventory::MAX_INVENTORY_BYTES)
        {
            return Err(bad("oversized package metadata member"));
        }
        let dest = stage.join(&entry.name);
        let parent = dest.parent().expect("member has stage parent");
        fs::create_dir_all(parent)
            .map_err(|e| PackageError::io("create extracted directory", parent, e))?;
        let mut f = File::create_new(&dest)
            .map_err(|e| PackageError::io("create extracted member", &dest, e))?;
        let mut checksum = crc32fast::Hasher::new();
        struct Crc<'a>(&'a mut crc32fast::Hasher);
        impl Write for Crc<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.update(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let copied = io::copy(
            &mut (&mut input).take(size.into()),
            &mut Tee(&mut f, &mut Crc(&mut checksum)),
        )
        .map_err(|e| PackageError::io("extract ZIP member", &dest, e))?;
        if copied != u64::from(size) || checksum.finalize() != crc {
            return Err(PackageError::at(
                INVALID_INVENTORY,
                &dest,
                "ZIP member length or CRC mismatch",
            ));
        }
        offset += 30 + n as u64 + u64::from(size);
        entries.push(entry);
    }
    if sig != CENTRAL.to_le_bytes() || entries.is_empty() {
        return Err(bad("missing central directory or invalid ZIP signature"));
    }
    let manifest_path = stage.join(manifest::FILENAME);
    if !names.contains_key(manifest::FILENAME) || !names.contains_key(inventory::FILENAME) {
        return Err(bad("ZIP is missing manifest or package.json"));
    }
    let raw = normalized_manifest(
        fs_guard::read_small(&manifest_path, manifest::MAX_BYTES, INVALID_INVENTORY)?,
        &manifest_path,
        INVALID_INVENTORY,
        true,
    )?;
    let (manifest, _) = manifest::parse(&raw, &manifest_path)?;
    let tail = directory(entries.iter(), offset as u32, &manifest);
    if offset + tail.len() as u64 != pin.bytes {
        return Err(bad("wrong central directory length, preamble or trailer"));
    }
    let mut buffer = [0; 8192];
    for chunk in tail[4..].chunks(buffer.len()) {
        exact(&mut input, &mut buffer[..chunk.len()], path)?;
        if chunk != &buffer[..chunk.len()] {
            return Err(bad(
                "central directory or end record disagrees with canonical local members",
            ));
        }
    }
    // Verify the independently pinned manifest and inventory only after structural validation.
    pin.matches_manifest(&manifest)?;
    let verified = inventory::inspect(stage, None)?;
    if verified.inventory_to_write.is_some() || verified.digest != pin.inventory_sha256 {
        return Err(PackageError::at(
            INVALID_LAYOUT,
            path,
            format_args!(
                "{} expected inventory {}, observed {}",
                pin.id, pin.inventory_sha256, verified.digest
            ),
        ));
    }
    Ok(verified.manifest)
}
