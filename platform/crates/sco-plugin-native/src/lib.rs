// SPDX-License-Identifier: GPL-3.0-only
//! Verified Windows native admission and ABI 2 bootstrap. Lifecycle belongs to the runtime.

use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};

use libloading::Library;
use sco_abi::{HostApi, InitialiseFn, PhaseFn, ABI_MAJOR, ABI_MINOR};
use sco_contracts::{ResultCode, BAD_ARGUMENT, PERMISSION_DENIED, VERSION_INCOMPATIBLE};
use sco_package::{
    interface_version, platform_matches, Installed, Kind, Manifest, PackageError, PackagePin, Store,
};

#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod negotiation;

pub const TARGET: &str = "windows-x86_64";

/// Inert package metadata and entry location obtained only from the verified store.
pub struct Candidate(Installed);

impl Candidate {
    pub fn open(store: &Store, digest: &str) -> Result<Self, PackageError> {
        store.open(digest).map(Self)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.0.manifest
    }

    pub fn digest(&self) -> &str {
        &self.0.digest
    }

    pub fn into_installed(self) -> Installed {
        self.0
    }

    pub fn admit(&self, id: &str, sdk: &str, runtime: &str) -> Result<Admission<'_>, LoadError> {
        let manifest = self.manifest();
        if manifest.plugin.id != id {
            return Err(LoadError::new(
                "identity",
                BAD_ARGUMENT,
                "selected ID differs from installed manifest",
            ));
        }
        let Some(pin) = self.0.pin.as_ref() else {
            return Err(LoadError::new(
                "store",
                BAD_ARGUMENT,
                "native execution requires a verified distribution archive, not a directory receipt",
            ));
        };
        if !matches!(manifest.plugin.kind, Kind::Native | Kind::Provider) {
            return Err(LoadError::new(
                "kind",
                BAD_ARGUMENT,
                "this host supports only native executable packages",
            ));
        }
        let platform = &manifest.platform;
        if !cfg!(all(windows, target_arch = "x86_64"))
            || platform.target != TARGET
            || platform.game_builds.is_some()
        {
            return Err(LoadError::new(
                "target",
                VERSION_INCOMPATIBLE,
                format!(
                    "headless native admission requires {TARGET} with no game build constraint (claimed {})",
                    platform.target
                ),
            ));
        }
        if !platform_matches(&platform.sdk, sdk)
            || platform
                .runtime
                .as_deref()
                .is_some_and(|range| !platform_matches(range, runtime))
        {
            return Err(LoadError::new(
                "platform",
                VERSION_INCOMPATIBLE,
                format!("package is incompatible with SDK {sdk} or runtime {runtime}"),
            ));
        }
        let abi = platform
            .abi
            .as_deref()
            .and_then(|version| interface_version(version).ok());
        let Some((ABI_MAJOR, min_minor)) = abi else {
            return Err(LoadError::new(
                "abi",
                VERSION_INCOMPATIBLE,
                format!("manifest ABI {:?} is not ABI {ABI_MAJOR}", platform.abi),
            ));
        };
        if min_minor > ABI_MINOR {
            return Err(LoadError::new(
                "abi",
                VERSION_INCOMPATIBLE,
                format!("manifest ABI minor {min_minor} exceeds host minor {ABI_MINOR}"),
            ));
        }
        let entry = self.0.entry.as_deref().filter(|path| {
            path.is_absolute()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        });
        let Some(entry) = entry else {
            return Err(LoadError::new(
                "entry",
                BAD_ARGUMENT,
                "verified package does not name an absolute DLL entry",
            ));
        };
        Ok(Admission {
            entry,
            id: &manifest.plugin.id,
            pin,
            min_minor,
        })
    }
}

pub struct Admission<'a> {
    entry: &'a Path,
    id: &'a str,
    pin: &'a PackagePin,
    min_minor: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct Descriptor {
    pub minor: u16,
    pub initialise: InitialiseFn,
    pub activate: PhaseFn,
    pub deactivate: PhaseFn,
    pub retire: PhaseFn,
}

#[derive(Debug)]
pub struct LoadError {
    pub stage: &'static str,
    pub result: ResultCode,
    pub diagnostic: String,
    pub loaded_path: Option<PathBuf>,
    pub entry_sha256: Option<String>,
    pub unloaded: bool,
    pub retained: bool,
}

impl LoadError {
    fn new(stage: &'static str, result: ResultCode, diagnostic: impl Into<String>) -> Self {
        Self {
            stage,
            result,
            diagnostic: diagnostic.into(),
            loaded_path: None,
            entry_sha256: None,
            unloaded: false,
            retained: false,
        }
    }
}

/// A mapped module. Dropping this value never unmaps code: unloading needs an explicit receipt.
pub struct NativeLibrary {
    library: ManuallyDrop<Library>,
    descriptor: Descriptor,
    path: PathBuf,
    entry_sha256: String,
}

impl NativeLibrary {
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Digest of the verified installed entry held through mapping.
    pub fn entry_sha256(&self) -> &str {
        &self.entry_sha256
    }

    /// Release this host's DLL reference.
    ///
    /// # Safety
    /// Every entry path must be closed, and all code and backing borrows, disposers, and
    /// private workers must have retired. An OS release is not itself proof of any of that.
    pub unsafe fn unload(self) -> Result<(), libloading::Error> {
        ManuallyDrop::into_inner(self.library).close()
    }
}

impl Admission<'_> {
    /// Map and query the selected package. This does not initialise it.
    /// `trusted_digest` comes from the host's independent execution policy;
    /// verification of the selected archive is not authorization to execute it.
    ///
    /// # Safety
    /// Call on the host lane. A supplied matching digest authorizes native process authority,
    /// including load/unload hooks and the quiescent query contract. The install root must
    /// remain under host control, and `host` must point to a process-lifetime host table with
    /// at least its readable size field and valid advertised prefix. Only the two Windows
    /// loader search locations below are authorized.
    pub unsafe fn load(
        self,
        store: &Store,
        host: *const HostApi,
        trusted_digest: Option<&str>,
    ) -> Result<NativeLibrary, LoadError> {
        if trusted_digest != Some(self.pin.sha256.as_str()) {
            return Err(LoadError::new(
                "trust",
                PERMISSION_DENIED,
                "host did not authorize this exact archive digest for native execution",
            ));
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            // SAFETY: imposed on the embedder above; the slot advertisement is checked below.
            unsafe { windows::load(self, store, host) }
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            let Self {
                entry,
                id,
                pin,
                min_minor,
            } = self;
            let _ = (entry, id, pin, min_minor, store, host);
            Err(LoadError::new(
                "target",
                VERSION_INCOMPATIBLE,
                format!("native loading requires {TARGET}"),
            ))
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows {
    use super::*;
    use libloading::os::windows::{
        Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use sco_abi::{AbiOffer, ExtensionDesc, QueryFn};
    use sco_contracts::{EXTENSION_FAILED, OK};
    use std::ffi::OsString;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Seek, SeekFrom};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::ptr;

    pub(super) unsafe fn load(
        admission: Admission<'_>,
        store: &Store,
        host: *const HostApi,
    ) -> Result<NativeLibrary, LoadError> {
        let path = admission.entry.to_owned();
        // FILE_SHARE_READ: hold an entry-file read pin through mapping. The verified package
        // directory is host-controlled, including any package-local dependency images.
        let mut entry = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .map_err(|error| LoadError::new("entry", BAD_ARGUMENT, error.to_string()))?;
        let reverified = store
            .open(&admission.pin.sha256)
            .map_err(|error| LoadError::new("store", BAD_ARGUMENT, error.to_string()))?;
        if reverified.entry.as_deref() != Some(admission.entry)
            || reverified.pin.as_ref() != Some(admission.pin)
        {
            return Err(LoadError::new(
                "store",
                BAD_ARGUMENT,
                "store entry or distribution pin changed after preparation",
            ));
        }
        let expected = fs::canonicalize(&path)
            .map_err(|error| LoadError::new("store", BAD_ARGUMENT, error.to_string()))?;
        if !is_amd64_dll(&mut entry)
            .map_err(|error| LoadError::new("entry", BAD_ARGUMENT, error.to_string()))?
        {
            return Err(LoadError::new(
                "target",
                VERSION_INCOMPATIBLE,
                "verified entry is not a Windows AMD64 PE32+ DLL",
            ));
        }
        let entry_sha256 = sco_package::sha256_file(&expected)
            .map_err(|error| LoadError::new("store", BAD_ARGUMENT, error.to_string()))?;
        // SAFETY: this is the verified absolute entry; no current directory, PATH or additional
        // user DLL directories participate in the file search for its native dependencies.
        let library = unsafe {
            WindowsLibrary::load_with_flags(
                &expected,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|error| LoadError::new("load", VERSION_INCOMPATIBLE, error.to_string()))?;
        let handle = library.into_raw();
        // SAFETY: put the exact owned Windows module reference back under explicit release policy.
        let library = ManuallyDrop::new(Library::from(unsafe { WindowsLibrary::from_raw(handle) }));
        let path = match mapped_path(handle) {
            Ok(observed) if observed == expected => observed,
            observed => {
                let mut error = LoadError::new(
                    "load",
                    BAD_ARGUMENT,
                    format!(
                        "OS mapped module identity is unconfirmed: expected {}, observed {observed:?}; no query called",
                        expected.display()
                    ),
                );
                error.retained = true;
                error.loaded_path = observed.ok();
                return Err(error);
            }
        };
        drop(entry);
        // SAFETY: query is the one negotiated C-ABI entry, never an ABI 1.x fallback.
        let query = match unsafe { library.get::<QueryFn>(b"sco_extension_query\0") } {
            Ok(symbol) => *symbol,
            Err(error) => {
                return Err(reject(
                    library,
                    path,
                    entry_sha256,
                    VERSION_INCOMPATIBLE,
                    format!("missing ABI 2 query: {error}"),
                    false,
                ));
            }
        };
        let offer = AbiOffer {
            size: size_of::<AbiOffer>() as u32,
            major: ABI_MAJOR,
            max_minor: ABI_MINOR,
        };
        let mut desc: *const ExtensionDesc = ptr::null();
        // SAFETY: the declared entry takes these two call-only arguments. Native exceptions
        // crossing this boundary are not a managed outcome and are not caught here.
        let result = unsafe { query(&offer, &mut desc) };
        if result != OK {
            let (code, retain) = match result {
                VERSION_INCOMPATIBLE | EXTENSION_FAILED if desc.is_null() => (result, false),
                VERSION_INCOMPATIBLE | EXTENSION_FAILED => (BAD_ARGUMENT, true),
                _ => (EXTENSION_FAILED, true),
            };
            return Err(reject(
                library,
                path,
                entry_sha256,
                code,
                format!(
                    "ABI query returned {result}, descriptor was {}",
                    if desc.is_null() { "NULL" } else { "non-NULL" }
                ),
                retain,
            ));
        }
        // SAFETY: on a normal successful query the trusted extension promises readable
        // immutable descriptor storage; this checks accessible extents before using fields.
        let descriptor = match unsafe {
            negotiation::negotiate(desc, admission.id, admission.min_minor, &offer, host)
        } {
            Ok(descriptor) => descriptor,
            Err(error) => {
                // A malformed result violates the trusted quiescent discovery contract.
                let retain = error.result == BAD_ARGUMENT;
                return Err(reject(
                    library,
                    path,
                    entry_sha256,
                    error.result,
                    error.diagnostic,
                    retain,
                ));
            }
        };
        Ok(NativeLibrary {
            library,
            descriptor,
            path,
            entry_sha256,
        })
    }

    fn mapped_path(handle: isize) -> io::Result<PathBuf> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleFileNameW(module: isize, path: *mut u16, size: u32) -> u32;
        }
        let mut buffer = vec![0u16; 512];
        loop {
            // SAFETY: handle is an owned, still mapped module and the buffer covers every
            // advertised UTF-16 unit. GetModuleFileNameW reports truncation as exactly capacity.
            let len =
                unsafe { GetModuleFileNameW(handle, buffer.as_mut_ptr(), buffer.len() as u32) }
                    as usize;
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            if len < buffer.len() {
                return fs::canonicalize(OsString::from_wide(&buffer[..len]));
            }
            if buffer.len() >= 32768 {
                return Err(io::Error::other(
                    "mapped module path exceeds Windows path limit",
                ));
            }
            buffer.resize(buffer.len() * 2, 0);
        }
    }

    fn reject(
        library: ManuallyDrop<Library>,
        path: PathBuf,
        entry_sha256: String,
        result: ResultCode,
        diagnostic: String,
        retain: bool,
    ) -> LoadError {
        let mut error = LoadError::new("query", result, diagnostic);
        error.loaded_path = Some(path);
        error.entry_sha256 = Some(entry_sha256);
        if retain {
            error.retained = true;
        } else {
            // No instance or registration was admitted. The trusted module's load and query
            // contract permits release without calling lifecycle functions in this case.
            match ManuallyDrop::into_inner(library).close() {
                Ok(()) => error.unloaded = true,
                Err(cause) => {
                    error.retained = true;
                    error
                        .diagnostic
                        .push_str(&format!("; DLL reference release failed: {cause}"));
                }
            }
        }
        error
    }

    fn is_amd64_dll(entry: &mut File) -> io::Result<bool> {
        let mut dos = [0; 64];
        entry.read_exact(&mut dos)?;
        let pe = u32::from_le_bytes(dos[60..64].try_into().unwrap());
        if &dos[..2] != b"MZ" || pe < 64 {
            return Ok(false);
        }
        entry.seek(SeekFrom::Start(pe.into()))?;
        let mut header = [0; 26];
        entry.read_exact(&mut header)?;
        let word = |offset| u16::from_le_bytes([header[offset], header[offset + 1]]);
        Ok(&header[..4] == b"PE\0\0"
            && word(4) == 0x8664
            && word(20) >= 2
            && word(22) & 0x2000 != 0
            && word(24) == 0x020b)
    }
}
