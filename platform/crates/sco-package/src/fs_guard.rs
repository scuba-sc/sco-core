// SPDX-License-Identifier: GPL-3.0-only

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use crate::{PackageError, INVALID_INVENTORY};

pub(crate) fn member_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 240 && path.split('/').all(segment_ok)
}

fn segment_ok(s: &str) -> bool {
    if s.len() > 63
        || !s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || s.ends_with('.')
    {
        return false;
    }
    let base = s.split('.').next().unwrap_or_default();
    !["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|s| base.eq_ignore_ascii_case(s))
        && !(base.len() == 4
            && base.as_bytes()[3].is_ascii_digit()
            && (base[..3].eq_ignore_ascii_case("COM") || base[..3].eq_ignore_ascii_case("LPT")))
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf, PackageError> {
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(PackageError::at(
            INVALID_INVENTORY,
            path,
            "parent traversal in input path",
        ));
    }
    let absolute = std::path::absolute(path).map_err(|e| PackageError::io("resolve", path, e))?;
    #[cfg(windows)]
    {
        use std::{os::windows::ffi::OsStrExt, path::Prefix};
        for component in absolute.components() {
            match component {
                Component::Prefix(p)
                    if !matches!(
                        p.kind(),
                        Prefix::Disk(_)
                            | Prefix::VerbatimDisk(_)
                            | Prefix::UNC(..)
                            | Prefix::VerbatimUNC(..)
                    ) =>
                {
                    return Err(PackageError::at(
                        INVALID_INVENTORY,
                        path,
                        "unsupported device namespace",
                    ));
                }
                Component::Normal(s) if s.encode_wide().any(|c| c == 0 || c == u16::from(b':')) => {
                    return Err(PackageError::at(
                        INVALID_INVENTORY,
                        path,
                        "invalid path component or stream",
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(absolute)
}

pub(crate) fn ordinary(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        if metadata.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) != 0
        {
            return false;
        }
    }
    metadata.is_file() || metadata.is_dir()
}

/// Walk an absolute directory from its filesystem root. Never create through an existing link.
pub(crate) fn directory(path: &Path, create: bool, code: &'static str) -> Result<(), PackageError> {
    let ancestors: Vec<_> = path.ancestors().collect();
    for parent in ancestors.into_iter().rev() {
        let metadata = match fs::symlink_metadata(parent) {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                match fs::create_dir(parent) {
                    Ok(()) => continue,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        fs::symlink_metadata(parent)
                    }
                    Err(e) => return Err(PackageError::io("create directory", parent, e)),
                }
            }
            result => result,
        }
        .map_err(|e| PackageError::io("inspect directory", parent, e))?;
        if !metadata.is_dir() || !ordinary(&metadata) {
            return Err(PackageError::at(
                code,
                parent,
                "not an ordinary directory (links/reparse points forbidden)",
            ));
        }
    }
    Ok(())
}

/// The parent must already have passed the directory walk. Inspect before opening (e.g. FIFOs),
/// then check the opened file itself, including its link count.
pub(crate) fn file(path: &Path, code: &'static str) -> Result<(File, u64), PackageError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|e| PackageError::io("inspect file", path, e))?;
    if !metadata.is_file() || !ordinary(&metadata) {
        return Err(PackageError::at(code, path, "not an ordinary file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = options
        .open(path)
        .map_err(|e| PackageError::io("open file", path, e))?;
    let metadata = f
        .metadata()
        .map_err(|e| PackageError::io("inspect open file", path, e))?;
    if !metadata.is_file() || !ordinary(&metadata) {
        return Err(PackageError::at(code, path, "not an ordinary opened file"));
    }
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&metadata);
    #[cfg(windows)]
    let links = win::link_count(&f).map_err(|e| PackageError::io("inspect link count", path, e))?;
    #[cfg(any(unix, windows))]
    if links != 1 {
        return Err(PackageError::at(code, path, "hard-linked file forbidden"));
    }
    Ok((f, metadata.len()))
}

pub(crate) fn read_small(
    path: &Path,
    limit: u64,
    code: &'static str,
) -> Result<Vec<u8>, PackageError> {
    let (file, len) = file(path, code)?;
    if len > limit {
        return Err(PackageError::at(code, path, "file exceeds permitted size"));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| PackageError::io("read file", path, e))?;
    if bytes.len() as u64 != len {
        return Err(PackageError::at(
            code,
            path,
            "file changed size while reading",
        ));
    }
    Ok(bytes)
}

#[cfg(windows)]
pub(crate) fn stream_check(
    root: &Path,
    code: &'static str,
) -> Result<impl Fn(&Path) -> Result<(), PackageError>, PackageError> {
    // Junctions/mount-point reparse tags are forbidden below this root, so the volume capability
    // applies to the whole tree. Never reinterpret an enumeration error as "no named streams".
    let supported = win::supports_named_streams(root)
        .map_err(|e| PackageError::io("inspect volume stream support", root, e))?;
    Ok(move |path: &Path| {
        if !supported {
            return Ok(());
        }
        match win::unnamed_only(path) {
            Ok(true) => Ok(()),
            Ok(false) => Err(PackageError::at(code, path, "named data stream forbidden")),
            Err(e) => Err(PackageError::io("enumerate file streams", path, e)),
        }
    })
}

#[cfg(not(windows))]
pub(crate) fn stream_check(
    _root: &Path,
    _code: &'static str,
) -> Result<impl Fn(&Path) -> Result<(), PackageError>, PackageError> {
    // POSIX regular files have one data stream. ':' in a member name fails member_path.
    Ok(|_: &Path| Ok(()))
}

#[cfg(windows)]
pub(crate) use win::{rename_new, wide};

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    // SAFETY: NUL-terminated absolute paths remain live for this synchronous call.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    // SAFETY: Same path preconditions as above. RENAME_EXCL forbids replacement.
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn rename_new(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace directory rename unavailable",
    ))
}

#[cfg(windows)]
mod win {
    use std::{
        fs::File,
        io,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        path::{Component, Path, Prefix},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_HANDLE_EOF, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
            GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION,
            WIN32_FIND_STREAM_DATA,
        },
    };

    // Use verbatim absolute paths for Win32 APIs even when store root + portable member > MAX_PATH.
    pub(crate) fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let (prefix, skip) = match path.components().next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(_) => (r"\\?\", 0),
                Prefix::UNC(..) => (r"\\?\UNC\", 2),
                Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..) => ("", 0),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unsupported device namespace",
                    ));
                }
            },
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "absolute path required",
                ));
            }
        };
        let mut wide: Vec<u16> = prefix
            .encode_utf16()
            .chain(
                path.as_os_str()
                    .encode_wide()
                    .skip(skip)
                    .map(|c| if c == 47 { 92 } else { c }),
            )
            .collect();
        if wide.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
        }
        wide.push(0);
        Ok(wide)
    }

    pub(super) fn link_count(file: &File) -> io::Result<u32> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the live handle; info is a writable Win32 result record.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(info.nNumberOfLinks)
        }
    }

    pub(super) fn supports_named_streams(root: &Path) -> io::Result<bool> {
        use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt, ptr::null_mut};
        use windows_sys::Win32::Storage::FileSystem::{
            GetVolumeInformationByHandleW, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let directory = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        let mut flags = 0;
        // SAFETY: the directory owns the handle; only the filesystem-flags output is requested.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                directory.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        const FILE_NAMED_STREAMS: u32 = 0x0004_0000;
        Ok(flags & FILE_NAMED_STREAMS != 0)
    }

    pub(super) fn unnamed_only(path: &Path) -> io::Result<bool> {
        let name = wide(path)?;
        let mut data = WIN32_FIND_STREAM_DATA::default();
        // SAFETY: name is terminated; data has the layout for FindStreamInfoStandard.
        let handle = unsafe {
            FindFirstStreamW(
                name.as_ptr(),
                FindStreamInfoStandard,
                (&raw mut data).cast(),
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let err = io::Error::last_os_error();
            return match err.raw_os_error().map(|n| n as u32) {
                // A directory without a $DATA stream reports end of enumeration.
                Some(ERROR_HANDLE_EOF) => Ok(true),
                _ => Err(err),
            };
        }
        let result = if data
            .cStreamName
            .iter()
            .copied()
            .take_while(|&c| c != 0)
            .eq("::$DATA".encode_utf16())
        {
            // A file has at most one unnamed data stream. Any second stream is forbidden.
            // SAFETY: the find handle and result buffer remain live.
            if unsafe { FindNextStreamW(handle, (&raw mut data).cast()) } == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
                    Ok(true)
                } else {
                    Err(err)
                }
            } else {
                Ok(false)
            }
        } else {
            Ok(false)
        };
        // SAFETY: close the valid search handle from FindFirstStreamW exactly once.
        unsafe { FindClose(handle) };
        result
    }

    pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
        let from = wide(from)?;
        let to = wide(to)?;
        // SAFETY: valid, terminated absolute paths; no REPLACE_EXISTING or COPY_ALLOWED flag.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}
