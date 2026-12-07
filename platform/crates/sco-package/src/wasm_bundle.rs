// SPDX-License-Identifier: GPL-3.0-only
//! A deterministic stream: magic, little-endian manifest length, JSON, and the
//! listed payloads in manifest order. No paths, times or compression headers
//! come from the filesystem. The SDK's pin authenticates this entire stream.
use crate::{fs_guard, inventory::digest_ok, sha256_file};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

pub const ENABLE_HINT: &str =
    "this host is native-only; run `sco wasm enable`, then launch the profile with `sco run`";
pub const MANIFEST: &str = "manifest.json";
pub const NOTICES: &str = "THIRD-PARTY-NOTICES.txt";
pub const ARCHIVE: &str = "sco-wasm.bundle";
pub const INDEX: &str = "sco-wasm-index.json";
pub const TARGETS: &[&str] = &["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"];
const SCHEMA: u32 = 1;
const MAGIC: [u8; 8] = *b"SCOWASM1";
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_BUNDLE: u64 = 128 * 1024 * 1024;
const INVALID: &str = "WASM-BUNDLE";

type Result<T, E = String> = std::result::Result<T, E>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub schema: u32,
    pub target: String,
    pub host_abi: String,
    pub bytes: u64,
    pub sha256: String,
    pub source: Option<String>,
}

impl Pin {
    pub fn validate(&self, target: &str, abi: &str) -> Result<()> {
        coordinates(self.schema, &self.target, &self.host_abi, target, abi)?;
        if !digest_ok(&self.sha256) || !(12..=MAX_BUNDLE).contains(&self.bytes) {
            return Err("invalid Wasm trust pin: expected SHA-256 and bounded bundle size".into());
        }
        if let Some(url) = &self.source {
            let (authority, path) = url
                .strip_prefix("https://")
                .and_then(|v| v.split_once('/'))
                .ok_or("Wasm bundle source must be an HTTPS URL")?;
            if authority.is_empty()
                || path.is_empty()
                || !authority
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
                || !path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-.~".contains(&b))
            {
                return Err("Wasm bundle source must be a fixed HTTPS URL without credentials, query, or fragment".into());
            }
        }
        Ok(())
    }
}

fn coordinates(
    schema: u32,
    target: &str,
    abi: &str,
    expected_target: &str,
    expected_abi: &str,
) -> Result<()> {
    if schema != SCHEMA {
        return Err(format!(
            "unsupported Wasm bundle schema {schema}; expected {SCHEMA}"
        ));
    }
    if target != expected_target || !TARGETS.contains(&target) {
        return Err(format!(
            "wrong Wasm bundle target {target}; expected {expected_target}"
        ));
    }
    let abi_number = |s: &str| s.parse::<u16>().is_ok_and(|v| v.to_string() == s);
    if abi != expected_abi
        || !abi
            .split_once('.')
            .is_some_and(|(a, b)| abi_number(a) && abi_number(b))
    {
        return Err(format!(
            "wrong Wasm bundle host ABI {abi}; expected {expected_abi}"
        ));
    }
    Ok(())
}

pub fn host_name(target: &str) -> &'static str {
    if target == TARGETS[0] {
        "sco-host.exe"
    } else {
        "sco-host"
    }
}

fn members(target: &str) -> [&'static str; 3] {
    ["Cargo.lock", NOTICES, host_name(target)]
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Member {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub bundle_version: String,
    pub target: String,
    pub host_abi: String,
    pub wasmtime_version: String,
    pub adapter_crate: String,
    pub adapter_version: String,
    pub source_commit: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    release: Release,
    cargo_lock_sha256: String,
    files: Vec<Member>,
}

impl Manifest {
    fn read(raw: &[u8], pin: &Pin) -> Result<Self> {
        let m: Self =
            serde_json::from_slice(raw).map_err(|e| format!("bad Wasm bundle manifest: {e}"))?;
        let r = &m.release;
        coordinates(m.schema, &r.target, &r.host_abi, &pin.target, &pin.host_abi)?;
        let version = |s: &str| semver::Version::parse(s).is_ok();
        if !version(&r.bundle_version)
            || !version(&r.adapter_version)
            || !version(&r.wasmtime_version)
            || r.adapter_crate != "sco-plugin-wasm"
            || r.source_commit.len() != 40
            || !r
                .source_commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || m.files.len() != 3
            || !m
                .files
                .iter()
                .zip(members(&pin.target))
                .all(|(file, expected)| {
                    file.path == expected
                        && digest_ok(&file.sha256)
                        && (1..=MAX_BUNDLE).contains(&file.bytes)
                })
            || m.cargo_lock_sha256 != m.files[0].sha256
        {
            return Err(
                "bad Wasm bundle manifest: invalid release metadata or file inventory".into(),
            );
        }
        let total = 12 + raw.len() as u64 + m.files.iter().map(|file| file.bytes).sum::<u64>();
        if total != pin.bytes {
            return Err(format!(
                "bad Wasm bundle manifest: inventory describes {total} bytes; expected {}",
                pin.bytes
            ));
        }
        Ok(m)
    }
}

fn header(raw: &[u8], out: &mut impl Write) -> io::Result<()> {
    out.write_all(&MAGIC)?;
    out.write_all(&(raw.len() as u32).to_le_bytes())?;
    out.write_all(raw)
}

fn io_error(error: io::Error) -> String {
    format!("Wasm bundle I/O: {error}")
}

/// Build the stream from the three exact staged payloads. The output and its
/// pin are usable only after the writer has closed successfully.
pub fn create(
    stage: &Path,
    output: &Path,
    release: Release,
    source: Option<String>,
) -> Result<Pin> {
    let files = members(&release.target)
        .into_iter()
        .map(|name| {
            let path = stage.join(name);
            Ok(Member {
                path: name.into(),
                bytes: path.metadata().map_err(io_error)?.len(),
                sha256: sha256_file(&path).map_err(|e| e.to_string())?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let m = Manifest {
        schema: SCHEMA,
        cargo_lock_sha256: files[0].sha256.clone(),
        release,
        files,
    };
    let raw = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
    let mut pin = Pin {
        schema: SCHEMA,
        target: m.release.target.clone(),
        host_abi: m.release.host_abi.clone(),
        bytes: 12 + raw.len() as u64 + m.files.iter().map(|file| file.bytes).sum::<u64>(),
        sha256: "0".repeat(64),
        source,
    };
    pin.validate(&pin.target, &pin.host_abi)?;
    Manifest::read(&raw, &pin)?;
    let mut out = BufWriter::new(File::create_new(output).map_err(io_error)?);
    let mut hash = Sha256::new();
    let result = (|| {
        header(&raw, &mut out).map_err(io_error)?;
        header(&raw, &mut hash).map_err(io_error)?;
        for file in &m.files {
            let mut reader = File::open(stage.join(&file.path)).map_err(io_error)?;
            transfer(file, &mut reader, &mut out, &mut hash)?;
            eof(&mut reader)?;
        }
        out.flush().map_err(io_error)
    })();
    drop(out);
    if let Err(error) = result {
        let _ = fs::remove_file(output);
        return Err(error);
    }
    pin.sha256 = format!("{:x}", hash.finalize());
    Ok(pin)
}

fn eof(incoming: &mut impl Read) -> Result<()> {
    if incoming.read(&mut [0]).map_err(io_error)? != 0 {
        return Err("unexpected bytes after Wasm bundle payload".into());
    }
    Ok(())
}

fn exact(incoming: &mut impl Read, bytes: &mut [u8]) -> Result<()> {
    incoming.read_exact(bytes).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => "truncated Wasm bundle or installed file".into(),
        _ => io_error(e),
    })
}

fn transfer(
    file: &Member,
    incoming: &mut impl Read,
    dest: &mut impl Write,
    bundle_hash: &mut impl Write,
) -> Result<()> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    let mut remaining = file.bytes;
    while remaining != 0 {
        let count = remaining.min(buffer.len() as u64) as usize;
        let block = &mut buffer[..count];
        exact(incoming, block)?;
        digest.update(&*block);
        bundle_hash.write_all(block).map_err(io_error)?;
        dest.write_all(block).map_err(io_error)?;
        remaining -= count as u64;
    }
    if format!("{:x}", digest.finalize()) != file.sha256 {
        return Err(format!("Wasm bundle file SHA-256 mismatch: {}", file.path));
    }
    Ok(())
}

fn authenticate(hash: Sha256, pin: &Pin) -> Result<()> {
    let actual = format!("{:x}", hash.finalize());
    if actual != pin.sha256 {
        return Err(format!(
            "Wasm bundle SHA-256 mismatch: expected {}, observed {actual}",
            pin.sha256
        ));
    }
    Ok(())
}

fn checked_dir(path: &Path, create: bool) -> Result<()> {
    fs_guard::directory(path, create, INVALID).map_err(|e| e.to_string())
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(e)),
    }
}

#[derive(Serialize)]
pub struct Installed {
    pub host: PathBuf,
    pub manifest: PathBuf,
    pub sha256: String,
}

/// One per-user store with serialized install/remove/launch, even across CLI processes.
/// Only a fully checked digest directory is launchable. Pending work is never active.
pub struct Store<'a> {
    root: PathBuf,
    pin: &'a Pin,
    _lock: File,
}

impl<'a> Store<'a> {
    pub fn open(root: &Path, pin: &'a Pin, target: &str, abi: &str) -> Result<Self> {
        pin.validate(target, abi)?;
        let root = fs_guard::absolute(root).map_err(|e| e.to_string())?;
        checked_dir(&root, true)?;
        let path = root.join("install.lock");
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let lock = options.open(&path).map_err(io_error)?;
        let metadata = lock.metadata().map_err(io_error)?;
        if !metadata.is_file() || !fs_guard::ordinary(&metadata) {
            return Err("Wasm install lock is not an ordinary file".into());
        }
        lock.lock().map_err(io_error)?;
        Ok(Self {
            root,
            pin,
            _lock: lock,
        })
    }

    fn active(&self) -> PathBuf {
        self.root.join(&self.pin.sha256)
    }

    pub fn installed(&self) -> Result<Option<Installed>> {
        let root = self.active();
        if !exists(&root)? {
            return Ok(None);
        }
        checked_dir(&root, false)?;
        let manifest = root.join(MANIFEST);
        let raw =
            fs_guard::read_small(&manifest, MAX_MANIFEST, INVALID).map_err(|e| e.to_string())?;
        let m = Manifest::read(&raw, self.pin)?;
        let count = root
            .read_dir()
            .map_err(io_error)?
            .try_fold(0, |count, entry| entry.map(|_| count + 1))
            .map_err(io_error)?;
        if count != 4 {
            return Err(
                "installed Wasm bundle has unlisted or missing files; remove and reimport it"
                    .into(),
            );
        }
        let check_stream = fs_guard::stream_check(&root, INVALID).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        header(&raw, &mut hash).map_err(io_error)?;
        for file in &m.files {
            let path = root.join(&file.path);
            check_stream(&path).map_err(|e| e.to_string())?;
            let (source, bytes) = fs_guard::file(&path, INVALID).map_err(|e| e.to_string())?;
            if bytes != file.bytes {
                return Err(format!(
                    "Wasm bundle installed file size mismatch: {}",
                    file.path
                ));
            }
            let mut source = BufReader::new(source);
            transfer(file, &mut source, &mut io::sink(), &mut hash)?;
            eof(&mut source)?;
        }
        authenticate(hash, self.pin)?;
        Ok(Some(Installed {
            host: root.join(host_name(&self.pin.target)),
            manifest,
            sha256: self.pin.sha256.clone(),
        }))
    }

    // The filename is private to this store and used only while the install lock is held.
    pub fn download_path(&self) -> Result<PathBuf> {
        let path = self.root.join("download.part");
        if exists(&path)? {
            fs::remove_file(&path).map_err(io_error)?;
        }
        File::create_new(&path).map_err(io_error)?;
        Ok(path)
    }

    pub fn import(&self, path: &Path) -> Result<Installed> {
        let path = fs_guard::absolute(path).map_err(|e| e.to_string())?;
        checked_dir(
            path.parent().ok_or("Wasm bundle input requires a file")?,
            false,
        )?;
        let (file, len) = fs_guard::file(&path, INVALID).map_err(|e| e.to_string())?;
        if len < self.pin.bytes {
            return Err(format!(
                "truncated Wasm bundle: expected {} bytes, observed {len}",
                self.pin.bytes
            ));
        }
        if len != self.pin.bytes {
            return Err(format!(
                "Wasm bundle size mismatch: expected {} bytes, observed {len}",
                self.pin.bytes
            ));
        }
        let mut reader = BufReader::new(file);
        let (mut magic, mut size) = ([0; 8], [0; 4]);
        exact(&mut reader, &mut magic)?;
        exact(&mut reader, &mut size)?;
        let size = u32::from_le_bytes(size) as u64;
        if magic != MAGIC || !(1..=MAX_MANIFEST.min(len - 12)).contains(&size) {
            return Err("bad Wasm bundle header or manifest length".into());
        }
        let mut raw = vec![0; size as usize];
        exact(&mut reader, &mut raw)?;
        let m = Manifest::read(&raw, self.pin)?;
        let mut hash = Sha256::new();
        header(&raw, &mut hash).map_err(io_error)?;
        if let Some(existing) = self.installed()? {
            for member in &m.files {
                transfer(member, &mut reader, &mut io::sink(), &mut hash)?;
            }
            eof(&mut reader)?;
            authenticate(hash, self.pin)?;
            return Ok(existing);
        }
        let stage = self.root.join("pending");
        clear_stage(&stage)?;
        fs::create_dir(&stage).map_err(io_error)?;
        let checked = (|| {
            let mut manifest = File::create_new(stage.join(MANIFEST)).map_err(io_error)?;
            manifest
                .write_all(&raw)
                .and_then(|()| manifest.sync_all())
                .map_err(io_error)?;
            for member in &m.files {
                let mut payload = File::create_new(stage.join(&member.path)).map_err(io_error)?;
                transfer(member, &mut reader, &mut payload, &mut hash)?;
                #[cfg(unix)]
                if member.path == host_name(&self.pin.target) {
                    use std::os::unix::fs::PermissionsExt;
                    payload
                        .set_permissions(fs::Permissions::from_mode(0o700))
                        .map_err(io_error)?;
                }
                payload.sync_all().map_err(io_error)?;
            }
            eof(&mut reader)?;
            authenticate(hash, self.pin)?;
            Ok::<(), String>(())
        })();
        if checked.is_err() {
            clear_stage(&stage)?;
        }
        checked?;
        let active = self.active();
        fs_guard::rename_new(&stage, &active).map_err(io_error)?;
        Ok(Installed {
            host: active.join(host_name(&self.pin.target)),
            manifest: active.join(MANIFEST),
            sha256: self.pin.sha256.clone(),
        })
    }

    pub fn remove(&self) -> Result<bool> {
        let stage = self.root.join("pending");
        clear_stage(&stage)?;
        let active = self.active();
        if !exists(&active)? {
            return Ok(false);
        }
        checked_dir(&active, false)?;
        fs_guard::rename_new(&active, &stage).map_err(io_error)?;
        clear_stage(&stage)?;
        Ok(true)
    }
}

fn clear_stage(stage: &Path) -> Result<()> {
    if exists(stage)? {
        checked_dir(stage, false)?;
        fs::remove_dir_all(stage).map_err(io_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_transport_and_activation_bind_every_file() {
        let dir = std::env::temp_dir().join(format!("sco-wasm-package-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _remove = Remove(dir.clone());
        let target = if cfg!(windows) {
            TARGETS[0]
        } else {
            TARGETS[1]
        };
        let staged = dir.join("staged");
        fs::create_dir(&staged).unwrap();
        for name in members(target) {
            fs::write(staged.join(name), format!("fixture payload: {name}")).unwrap();
        }
        let release = || Release {
            bundle_version: "3.0.0".into(),
            target: target.into(),
            host_abi: "2.0".into(),
            wasmtime_version: "51.0.1".into(),
            adapter_crate: "sco-plugin-wasm".into(),
            adapter_version: "3.0.0".into(),
            source_commit: "a".repeat(40),
        };
        let bundle = dir.join(ARCHIVE);
        let pin = create(&staged, &bundle, release(), None).unwrap();
        let second = dir.join("second");
        let pin2 = create(&staged, &second, release(), None).unwrap();
        assert_eq!(pin.sha256, pin2.sha256);

        let home = dir.join("home");
        let other = if target == TARGETS[0] {
            TARGETS[1]
        } else {
            TARGETS[0]
        };
        assert!(Store::open(&home, &pin, other, "2.0")
            .err()
            .unwrap()
            .contains("wrong Wasm bundle target"));
        assert!(Store::open(&home, &pin, target, "2.1")
            .err()
            .unwrap()
            .contains("wrong Wasm bundle host ABI"));
        let store = Store::open(&home, &pin, target, "2.0").unwrap();
        let raw = fs::read(&bundle).unwrap();
        let rejected = dir.join("untrusted");
        let reject = |bytes: &[u8], reason: &str| {
            fs::write(&rejected, bytes).unwrap();
            let error = store.import(&rejected).err().unwrap();
            assert!(error.contains(reason), "{error}");
            assert!(store.installed().unwrap().is_none());
        };
        reject(&raw[..raw.len() - 1], "truncated Wasm bundle");
        let mut changed = raw.clone();
        *changed.last_mut().unwrap() ^= 1;
        reject(&changed, "file SHA-256 mismatch");
        let mutate_manifest = |field: &[u8], replacement: &[u8], reason: &str| {
            let mut changed = raw.clone();
            let offset = changed
                .windows(field.len())
                .position(|v| v == field)
                .unwrap();
            changed[offset..offset + field.len()].copy_from_slice(replacement);
            reject(&changed, reason);
        };
        mutate_manifest(
            b"\"schema\":1",
            b"\"schema\":2",
            "unsupported Wasm bundle schema",
        );
        mutate_manifest(
            b"\"host_abi\":\"2.0\"",
            b"\"host_abi\":\"2.1\"",
            "wrong Wasm bundle host ABI",
        );
        mutate_manifest(
            target.as_bytes(),
            &vec![b'x'; target.len()],
            "wrong Wasm bundle target",
        );
        mutate_manifest(
            b"\"source_commit\":\"a",
            b"\"source_commit\":\"b",
            "Wasm bundle SHA-256 mismatch",
        );

        let pending = home.join("pending");
        fs::create_dir(&pending).unwrap();
        fs::write(pending.join("partial"), b"interrupted").unwrap();
        assert!(store.installed().unwrap().is_none());
        let installed = store.import(&bundle).unwrap();
        assert_eq!(installed.sha256, pin.sha256);
        assert!(!pending.exists());
        assert_eq!(store.installed().unwrap().unwrap().host, installed.host);
        fs::write(&installed.host, b"invalid").unwrap();
        assert!(store.installed().err().unwrap().contains("size mismatch"));
        assert!(store.remove().unwrap());
        assert!(store.installed().unwrap().is_none());
        assert_eq!(store.import(&bundle).unwrap().sha256, pin.sha256);
    }
}
