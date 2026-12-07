// SPDX-License-Identifier: GPL-3.0-only
//! Filesystem trust for the opt-in executable store. The SDK/user and privileged
//! OS accounts are trusted; other accounts must not control the install namespace.
use std::fs::File;
use std::io;
use std::path::Path;

fn denied(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

#[cfg(unix)]
mod platform {
    use super::{denied, File, Path};
    use std::fs::{self, DirBuilder, OpenOptions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

    pub(in crate::wasm_bundle) struct Owner(libc::uid_t);

    impl Owner {
        pub fn new() -> io::Result<Self> {
            // SAFETY: geteuid takes no arguments and returns the process identity.
            Ok(Self(unsafe { libc::geteuid() }))
        }

        pub fn create(&self, path: &Path) -> io::Result<()> {
            DirBuilder::new().mode(0o700).create(path)
        }

        pub fn guard_base(&self, path: &Path) -> io::Result<Vec<File>> {
            for path in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
                let m = match fs::symlink_metadata(path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        match self.create(path) {
                            Ok(()) => {}
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                            Err(e) => return Err(e),
                        }
                        fs::symlink_metadata(path)?
                    }
                    result => result?,
                };
                if !m.is_dir()
                    || (m.uid() != self.0 && m.uid() != 0)
                    || (m.mode() & 0o022 != 0 && m.mode() & libc::S_ISVTX == 0)
                {
                    return Err(denied("Wasm store ancestor is a link, has an untrusted owner, or allows other users to replace its entries"));
                }
            }
            Ok(Vec::new())
        }

        pub fn directory(&self, path: &Path) -> io::Result<File> {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)?;
            self.check(&file)?;
            Ok(file)
        }

        pub fn check(&self, file: &File) -> io::Result<()> {
            let m = file.metadata()?;
            if m.uid() != self.0 || m.mode() & 0o022 != 0 {
                return Err(denied(
                    "Wasm store must be owned by the current user and not writable by others",
                ));
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{denied, File, Path};
    use crate::fs_guard;
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io;
    use std::os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{LocalFree, GENERIC_ALL, GENERIC_WRITE},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            EqualSid, GetAce, GetTokenInformation, IsWellKnownSid, TokenUser,
            WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER,
            DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES,
            TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            CreateDirectoryW, DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
            FILE_WRITE_DATA, FILE_WRITE_EA, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
        },
        System::{
            SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };

    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: Win32 returned this LocalAlloc buffer, and we own it.
            unsafe { LocalFree(self.0) };
        }
    }

    pub(in crate::wasm_bundle) struct Owner(Vec<usize>);

    impl Owner {
        pub fn new() -> io::Result<Self> {
            let mut token = null_mut();
            // SAFETY: the pseudo process handle is valid and token is a writable output.
            if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: successful OpenProcessToken returned a newly owned handle.
            let token = unsafe { OwnedHandle::from_raw_handle(token) };
            let mut size = 0;
            // SAFETY: null/zero requests the required length; size is writable.
            unsafe {
                GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size)
            };
            if size < size_of::<TOKEN_USER>() as u32 {
                return Err(io::Error::last_os_error());
            }
            let mut buffer = vec![0_usize; (size as usize).div_ceil(size_of::<usize>())];
            // SAFETY: the aligned buffer accommodates size bytes; the token stays live.
            if unsafe {
                GetTokenInformation(
                    token.as_raw_handle(),
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    size,
                    &mut size,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(buffer))
        }

        fn sid(&self) -> PSID {
            // SAFETY: GetTokenInformation populated an aligned TOKEN_USER and its SID lives in the owned buffer.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }

        pub fn create(&self, path: &Path) -> io::Result<()> {
            let mut owner = null_mut();
            // SAFETY: sid points to the retained TOKEN_USER SID; owner is writable.
            if unsafe { ConvertSidToStringSidW(self.sid(), &mut owner) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let _owner = Local(owner.cast());
            // SAFETY: Win32 returned a NUL-terminated UTF-16 SID string.
            let len = unsafe { (0..).find(|&i| *owner.add(i) == 0).expect("terminated SID") };
            // SAFETY: len was measured inside the string while _owner retained its allocation.
            let owner = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(owner, len) });
            // Protected DACL prevents a shared override from donating permissions to this store.
            let policy: Vec<_> =
                format!("O:{owner}D:P(A;OICI;FA;;;{owner})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
                    .encode_utf16()
                    .chain([0])
                    .collect();
            let mut descriptor = null_mut();
            // SAFETY: policy has a terminating NUL, descriptor is writable.
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    policy.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let descriptor = Local(descriptor);
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: 0,
            };
            let path = fs_guard::wide(path)?;
            // SAFETY: path is NUL-terminated and the security descriptor lives through the call.
            if unsafe { CreateDirectoryW(path.as_ptr(), &attrs) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        pub fn guard_base(&self, base: &Path) -> io::Result<Vec<File>> {
            let mut held = Vec::new();
            for path in base.ancestors().collect::<Vec<_>>().into_iter().rev() {
                let is_base = path == base;
                let access = FILE_READ_ATTRIBUTES | if is_base { READ_CONTROL } else { 0 };
                let file = match open_dir(path, access) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        match self.create(path) {
                            Ok(()) => {}
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                            Err(e) => return Err(e),
                        }
                        open_dir(path, access)?
                    }
                    result => result?,
                };
                if is_base {
                    // A parent with DELETE_CHILD could move the not-yet-marked initializer,
                    // even if its own descriptor is private. Reject that parent up front.
                    self.check_acl(&file, false)?;
                }
                held.push(file);
            }
            Ok(held)
        }

        pub fn directory(&self, path: &Path) -> io::Result<File> {
            let directory = open_dir(path, FILE_READ_ATTRIBUTES | READ_CONTROL)?;
            self.check_acl(&directory, true)?;
            Ok(directory)
        }

        pub fn check(&self, file: &File) -> io::Result<()> {
            self.check_acl(file, false)
        }

        fn check_acl(&self, file: &File, require_user_owner: bool) -> io::Result<()> {
            let (mut owner, mut acl, mut descriptor) = (null_mut(), null_mut(), null_mut());
            // SAFETY: the handle is live and all requested result pointers are writable.
            let result = unsafe {
                GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    &mut acl,
                    null_mut(),
                    &mut descriptor,
                )
            };
            if result != 0 {
                return Err(io::Error::from_raw_os_error(result as i32));
            }
            let _descriptor = Local(descriptor);
            if owner.is_null() || acl.is_null() {
                return Err(denied(
                    "Wasm store has no trusted owner or a non-restrictive ACL",
                ));
            }
            // SAFETY: both non-null SIDs remain live in their retained buffers.
            let same = unsafe { EqualSid(self.sid(), owner) != 0 };
            if !same && (require_user_owner || !privileged(owner)) {
                return Err(denied("Wasm store must be owned by the current user"));
            }
            const WRITE: u32 = FILE_WRITE_DATA
                | FILE_APPEND_DATA
                | FILE_WRITE_EA
                | FILE_WRITE_ATTRIBUTES
                | FILE_DELETE_CHILD
                | DELETE
                | WRITE_DAC
                | WRITE_OWNER
                | GENERIC_WRITE
                | GENERIC_ALL;
            // SAFETY: GetSecurityInfo supplied the ACL; GetAce validates each index against it.
            for index in 0..u32::from(unsafe { (*acl).AceCount }) {
                let mut entry = null_mut();
                // SAFETY: the ACL lives in _descriptor and entry is writable.
                if unsafe { GetAce(acl, index, &mut entry) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: every ACE starts with a header. Only the basic allow type is cast below.
                match u32::from(unsafe { (*entry.cast::<ACE_HEADER>()).AceType }) {
                    ACCESS_DENIED_ACE_TYPE => continue,
                    ACCESS_ALLOWED_ACE_TYPE => {
                        // SAFETY: a basic allow ACE contains the mask followed by a variable SID.
                        let ace = unsafe { &*entry.cast::<ACCESS_ALLOWED_ACE>() };
                        let sid = (&raw const ace.SidStart).cast_mut().cast();
                        // SAFETY: both SIDs are live. Privileged OS accounts are outside the threat model.
                        if ace.Mask & WRITE != 0
                            && unsafe { EqualSid(self.sid(), sid) } == 0
                            && !privileged(sid)
                        {
                            return Err(denied("Wasm store must not be writable by other users"));
                        }
                    }
                    _ => return Err(denied("Wasm store has an unsupported access-control entry")),
                }
            }
            Ok(())
        }
    }

    fn privileged(sid: PSID) -> bool {
        // SAFETY: callers pass a SID inside a retained Win32 security descriptor.
        unsafe {
            IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        }
    }

    fn open_dir(path: &Path, access: u32) -> io::Result<File> {
        let file = OpenOptions::new()
            // Metadata-only handles need not participate in share enforcement.
            .access_mode(access | FILE_LIST_DIRECTORY)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let m = file.metadata()?;
        if !m.is_dir() || !fs_guard::ordinary(&m) {
            return Err(denied(
                "Wasm store directory is not ordinary (links/reparse points forbidden)",
            ));
        }
        Ok(file)
    }
}

#[cfg(any(unix, windows))]
pub(super) use platform::Owner;
