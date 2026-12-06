// SPDX-License-Identifier: GPL-3.0-only

use std::ffi::c_void;
use std::mem::offset_of;
use std::str;

use sco_abi::{self as abi, Bytes, HostApi, InterfaceRequest, LeaseInfo, Out, SubscriptionDesc};
use sco_contracts::{Contract, Handle};

use crate::{
    Error, Result, ResultCode, BAD_ARGUMENT, BUFFER_TOO_SMALL, LIMIT_EXCEEDED, NOT_FOUND, OK,
    VERSION_INCOMPATIBLE,
};

const HEADER_SIZE: u32 = offset_of!(HostApi, host_version) as u32;
pub(crate) const BASE_SIZE: u32 = abi::HOST_BASE_SIZE;
const MAX_BYTES: usize = abi::MAX_BYTES;
const MAX_TEXT: usize = abi::MAX_DIAGNOSTIC_BYTES;

macro_rules! slot {
    ($table:expr, $name:ident) => {{
        // SAFETY: Table's pointer retains the immutable host-supplied prefix.
        unsafe { HostApi::$name($table.raw, abi::ABI_MINOR) }
            .ok_or_else(|| Error::new(VERSION_INCOMPATIBLE))
    }};
}

#[derive(Clone, Copy)]
struct Table {
    raw: *const HostApi,
}

impl Table {
    // SAFETY: `raw` is a host-supplied immutable ABI table under the native pointer contract.
    unsafe fn read(raw: *const HostApi) -> Result<Self> {
        if !unsafe { abi::has_prefix(raw.cast(), HEADER_SIZE, align_of::<HostApi>()) } {
            return Err(Error::new(VERSION_INCOMPATIBLE));
        }
        // Do not construct &HostApi: only the advertised prefix is accessible.
        if unsafe { (&raw const (*raw).major).read() } != abi::ABI_MAJOR {
            return Err(Error::new(VERSION_INCOMPATIBLE));
        }
        Ok(Self { raw })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Bindings {
    table: Table,
    pub(crate) owner: Handle,
}

impl Bindings {
    // SAFETY: `raw` satisfies the host table contract and remains valid through retirement.
    pub(crate) unsafe fn new(raw: *const HostApi, owner: Handle) -> Result<Self> {
        if owner == 0 {
            return Err(Error::new(BAD_ARGUMENT));
        }
        let table = unsafe { Table::read(raw) }?;
        slot!(table, host_version)?;
        slot!(table, report)?;
        slot!(table, diagnostic_read)?;
        slot!(table, interface_acquire)?;
        slot!(table, interface_release)?;
        slot!(table, interface_call)?;
        slot!(table, interface_publish)?;
        slot!(table, interface_withdraw)?;
        slot!(table, resource_create)?;
        slot!(table, resource_get)?;
        slot!(table, resource_close)?;
        slot!(table, event_subscribe)?;
        slot!(table, event_unsubscribe)?;
        slot!(table, event_emit)?;
        Ok(Self { table, owner })
    }

    pub(crate) fn host(&self) -> Host<'_> {
        Host(self)
    }

    pub(crate) fn failure_text(&self, text: &str) {
        // A panic string can be long or contain a NUL. Form an admissible prefix
        // without allocating or running any author code during translation.
        let prefix = &text[..text.floor_char_boundary(text.len().min(MAX_TEXT))];
        let text = prefix.split_once('\0').map_or(prefix, |(head, _)| head);
        if let Ok(report) = slot!(self.table, report) {
            // SAFETY: The host copies the live text span before returning.
            unsafe {
                report(
                    self.owner,
                    abi::REPORT_FAILURE_TEXT,
                    &Bytes::new(text.as_bytes()),
                )
            };
        }
    }
}

/// A borrow of the current owner and HOST callback authority. This token is
/// neither `Send` nor `Sync`; neither a saved lease nor a worker can mint one.
/// The host still enforces owner, phase, permissions, and thread admission.
pub struct Host<'call>(&'call Bindings);

/// Report kinds an extension can emit during an admitted callback.
#[derive(Clone, Copy, Debug)]
pub enum Report {
    Info,
    Warn,
    Error,
    Status,
    Degraded,
}

/// A copied diagnostic from the current thread and callback frame.
#[derive(Debug)]
pub struct Diagnostic {
    pub code: ResultCode,
    pub text: String,
}

impl Host<'_> {
    pub fn version_into<'buffer>(&self, buffer: &'buffer mut [u8]) -> Result<&'buffer str> {
        let call = slot!(self.0.table, host_version)?;
        let mut out = output(buffer)?;
        // SAFETY: The descriptor and caller-owned buffer are live until return.
        let code = unsafe { call(self.owner(), &mut out) };
        utf8(self.read_result(code, &out, buffer)?)
    }

    pub fn report(&self, kind: Report, text: &str) -> Result<()> {
        if text.len() > MAX_TEXT || text.as_bytes().contains(&0) {
            return Err(Error::new(BAD_ARGUMENT));
        }
        let kind = match kind {
            Report::Info => abi::REPORT_INFO,
            Report::Warn => abi::REPORT_WARN,
            Report::Error => abi::REPORT_ERROR,
            Report::Status => abi::REPORT_STATUS,
            Report::Degraded => abi::REPORT_DEGRADED,
        };
        let call = slot!(self.0.table, report)?;
        // SAFETY: The host copies the live text span before returning.
        self.check(unsafe { call(self.owner(), kind, &Bytes::new(text.as_bytes())) })
    }

    /// Copy the current diagnostic without clearing it. A successful ordinary
    /// host call (including resource cleanup) clears this same callback slot.
    pub fn diagnostic(&self) -> Result<Option<Diagnostic>> {
        let call = slot!(self.0.table, diagnostic_read)?;
        let mut diagnostic = abi::Diagnostic {
            size: size_of::<abi::Diagnostic>() as u32,
            code: OK,
        };
        let mut probe = Out::probe();
        // SAFETY: Both initialized, non-overlapping output records are live.
        let code = unsafe { call(self.owner(), &mut diagnostic, &mut probe) };
        let text = match code {
            NOT_FOUND => return Ok(None),
            OK if probe.len == 0 => String::new(),
            BUFFER_TOO_SMALL if (1..=MAX_TEXT).contains(&(probe.len as usize)) => {
                let required = probe.len as usize;
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(required)
                    .map_err(|_| Error::new(LIMIT_EXCEEDED))?;
                bytes.resize(required, 0);
                let mut out = Out::new(&mut bytes);
                // SAFETY: The descriptor points to the live, caller-owned buffer.
                let code = unsafe { call(self.owner(), &mut diagnostic, &mut out) };
                if code != OK {
                    return Err(Error::new(code));
                }
                if out.len as usize > bytes.len() {
                    return Err(Error::new(BAD_ARGUMENT));
                }
                bytes.truncate(out.len as usize);
                if bytes.contains(&0) {
                    return Err(Error::new(BAD_ARGUMENT));
                }
                String::from_utf8(bytes).map_err(|_| Error::new(BAD_ARGUMENT))?
            }
            OK | BUFFER_TOO_SMALL => return Err(Error::new(BAD_ARGUMENT)),
            code => return Err(Error::new(code)),
        };
        if diagnostic.code == OK {
            return Err(Error::new(BAD_ARGUMENT));
        }
        Ok(Some(Diagnostic {
            code: diagnostic.code,
            text,
        }))
    }

    pub(crate) fn owner(&self) -> Handle {
        self.0.owner
    }

    pub(crate) fn acquire_info(&self, contract: &Contract) -> Result<LeaseInfo> {
        let acquire = slot!(self.0.table, interface_acquire)?;
        let request = InterfaceRequest {
            size: size_of::<InterfaceRequest>() as u32,
            major: contract.major,
            min_minor: contract.minor,
            id: Bytes::new(contract.id.as_bytes()),
        };
        let mut info = LeaseInfo {
            size: size_of::<LeaseInfo>() as u32,
            major: 0,
            minor: 0,
            lease: 0,
        };
        // SAFETY: Request, ID bytes and output record are live for this call.
        self.check(unsafe { acquire(self.owner(), &request, &mut info) })?;
        if info.lease == 0 || info.major != request.major || info.minor < request.min_minor {
            return Err(Error::new(BAD_ARGUMENT));
        }
        Ok(info)
    }

    pub(crate) fn release(&self, lease: Handle) -> Result<()> {
        let release = slot!(self.0.table, interface_release)?;
        // SAFETY: The host validates the lease and owner; these are scalar tokens.
        self.check(unsafe { release(self.owner(), lease) })
    }

    // The arguments must be valid and non-overlapping ABI records for the lease and ordinal.
    pub(crate) unsafe fn invoke(
        &self,
        lease: Handle,
        ordinal: u32,
        request: *const c_void,
        response: *mut c_void,
    ) -> Result<ResultCode> {
        let call = slot!(self.0.table, interface_call)?;
        Ok(unsafe { call(self.owner(), lease, ordinal, request, response) })
    }

    // The registration's callback and ctx must outlive the registration or owner.
    pub(crate) unsafe fn subscribe(&self, descriptor: &SubscriptionDesc) -> Result<()> {
        let subscribe = slot!(self.0.table, event_subscribe)?;
        let mut handle = 0;
        self.check(unsafe { subscribe(self.owner(), descriptor, &mut handle) })
    }

    fn error(&self, code: ResultCode) -> Error {
        let detail = self
            .diagnostic()
            .ok()
            .flatten()
            .filter(|diagnostic| diagnostic.code == code)
            .map(|diagnostic| diagnostic.text);
        Error {
            detail,
            ..Error::new(code)
        }
    }

    pub(crate) fn check(&self, code: ResultCode) -> Result<()> {
        if code == OK {
            Ok(())
        } else {
            Err(self.error(code))
        }
    }

    pub(crate) fn read_result<'buffer>(
        &self,
        code: ResultCode,
        out: &Out,
        buffer: &'buffer [u8],
    ) -> Result<&'buffer [u8]> {
        match code {
            OK => buffer
                .get(..out.len as usize)
                .ok_or_else(|| Error::new(BAD_ARGUMENT)),
            BUFFER_TOO_SMALL => Err(Error {
                required_bytes: Some(out.len as usize),
                ..self.error(code)
            }),
            code => Err(self.error(code)),
        }
    }
}

pub(crate) fn input(bytes: &[u8]) -> Result<Bytes> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::new(BAD_ARGUMENT));
    }
    Ok(Bytes::new(bytes))
}

pub(crate) fn output(buffer: &mut [u8]) -> Result<Out> {
    if buffer.len() > MAX_BYTES {
        return Err(Error::new(BAD_ARGUMENT));
    }
    Ok(if buffer.is_empty() {
        Out::probe()
    } else {
        Out::new(buffer)
    })
}

pub(crate) fn utf8(bytes: &[u8]) -> Result<&str> {
    if bytes.contains(&0) {
        return Err(Error::new(BAD_ARGUMENT));
    }
    str::from_utf8(bytes).map_err(|_| Error::new(BAD_ARGUMENT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[repr(C, align(8))]
    struct Header {
        size: u32,
        major: u16,
        minor: u16,
    }

    #[repr(C)]
    struct VersionPrefix {
        header: Header,
        callback: Option<unsafe extern "C" fn(Handle, *mut Out) -> ResultCode>,
    }

    fn header(size: u32) -> Header {
        Header {
            size,
            major: abi::ABI_MAJOR,
            minor: abi::ABI_MINOR,
        }
    }

    unsafe extern "C" fn version(_owner: Handle, out: *mut Out) -> ResultCode {
        match unsafe { abi::copy_out(out, b"test-host") } {
            Ok(()) => OK,
            Err(code) => code,
        }
    }

    #[test]
    fn complete_slot_extent_and_nonnull_are_separate_checks() {
        let mut prefix = VersionPrefix {
            header: header(size_of::<VersionPrefix>() as u32 - 1),
            callback: Some(version),
        };
        let table = unsafe { Table::read(ptr::from_ref(&prefix).cast()) }.unwrap();
        assert_eq!(
            slot!(table, host_version).unwrap_err().code(),
            VERSION_INCOMPATIBLE
        );
        prefix.header.size += 1;
        let table = unsafe { Table::read(ptr::from_ref(&prefix).cast()) }.unwrap();
        let bindings = Bindings { table, owner: 1 };
        let mut text = [0; 9];
        assert_eq!(
            bindings.host().version_into(&mut text).unwrap(),
            "test-host"
        );
        prefix.callback = None;
        let table = unsafe { Table::read(ptr::from_ref(&prefix).cast()) }.unwrap();
        assert_eq!(
            slot!(table, host_version).unwrap_err().code(),
            VERSION_INCOMPATIBLE
        );
    }

    #[test]
    fn short_copy_keeps_the_numeric_result_capacity_and_scoped_diagnostic() {
        #[repr(C)]
        struct DiagnosticPrefix {
            before_report: VersionPrefix,
            report: Option<unsafe extern "C" fn(Handle, u32, *const Bytes) -> ResultCode>,
            read:
                Option<unsafe extern "C" fn(Handle, *mut abi::Diagnostic, *mut Out) -> ResultCode>,
        }

        unsafe extern "C" fn diagnostic(
            _owner: Handle,
            diagnostic: *mut abi::Diagnostic,
            text: *mut Out,
        ) -> ResultCode {
            match unsafe { abi::copy_out(text, b"need nine bytes") } {
                Ok(()) => {
                    unsafe { (*diagnostic).code = BUFFER_TOO_SMALL };
                    OK
                }
                Err(code) => code,
            }
        }

        let prefix = DiagnosticPrefix {
            before_report: VersionPrefix {
                header: header(size_of::<DiagnosticPrefix>() as u32),
                callback: Some(version),
            },
            report: None,
            read: Some(diagnostic),
        };
        let table = unsafe { Table::read(ptr::from_ref(&prefix).cast()) }.unwrap();
        let bindings = Bindings { table, owner: 1 };
        let mut short = [0xa5; 4];
        let error = bindings.host().version_into(&mut short).unwrap_err();
        assert_eq!(error.code(), BUFFER_TOO_SMALL);
        assert_eq!(error.required_bytes(), Some(9));
        assert_eq!(error.diagnostic(), Some("need nine bytes"));
        assert_eq!(short, [0xa5; 4]);
    }

    #[test]
    fn a_successful_copy_never_exposes_more_than_its_reported_extent() {
        unsafe extern "C" fn edge(owner: Handle, out: *mut Out) -> ResultCode {
            unsafe { (*out).len = if owner == 1 { 0 } else { (*out).capacity + 1 } };
            OK
        }
        let prefix = VersionPrefix {
            header: header(size_of::<VersionPrefix>() as u32),
            callback: Some(edge),
        };
        let table = unsafe { Table::read(ptr::from_ref(&prefix).cast()) }.unwrap();
        let empty = Bindings { table, owner: 1 };
        let malformed = Bindings { table, owner: 2 };
        let mut buffer = [b'x'; 8];
        assert_eq!(empty.host().version_into(&mut buffer).unwrap(), "");
        assert_eq!(
            malformed
                .host()
                .version_into(&mut buffer)
                .unwrap_err()
                .code(),
            BAD_ARGUMENT
        );
        assert_eq!(buffer, [b'x'; 8]);
    }
}
