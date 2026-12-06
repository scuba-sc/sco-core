// SPDX-License-Identifier: GPL-3.0-only
//! The owner is the ABI routing token. All thunks contain host-side Rust unwinding and update
//! only their own call-frame diagnostic. This is not a native crash/foreign exception guard.
use super::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub(super) struct Issue {
    code: ResultCode,
    text: Option<String>,
}
impl Issue {
    pub(super) fn new(code: ResultCode, text: String) -> Self {
        Self {
            code,
            text: Some(text),
        }
    }
}
impl From<ResultCode> for Issue {
    fn from(code: ResultCode) -> Self {
        Self { code, text: None }
    }
}
type Outcome = Result<(), Issue>;

pub(super) unsafe fn input<'a, T>(p: *const T) -> KResult<&'a T> {
    if !unsafe { abi::has_prefix(p.cast(), size_of::<T>() as u32, align_of::<T>()) } {
        return Err(BAD_ARGUMENT);
    }
    // The caller guarantees valid bytes for the declared prefix; only known fields are accessed.
    Ok(unsafe { &*p })
}
unsafe fn output<T>(p: *mut T) -> KResult<()> {
    if unsafe { abi::has_prefix(p.cast(), size_of::<T>() as u32, align_of::<T>()) } {
        Ok(())
    } else {
        Err(BAD_ARGUMENT)
    }
}
fn scalar<T>(p: *mut T) -> KResult<()> {
    if p.is_null() || !p.is_aligned() {
        Err(BAD_ARGUMENT)
    } else {
        Ok(())
    }
}
pub(super) unsafe fn text(b: &abi::Bytes, max: usize) -> KResult<&str> {
    let bytes = unsafe { abi::read_bytes(b, max) }?;
    if bytes.contains(&0) {
        return Err(BAD_ARGUMENT);
    }
    std::str::from_utf8(bytes).map_err(|_| BAD_ARGUMENT)
}
fn guarded(f: impl FnOnce() -> ResultCode) -> ResultCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        // Host invariants may no longer hold. Never blame a plugin, resume dispatch or drop
        // an arbitrary panic payload on the foreign stack.
        Err(_) => std::process::abort(),
    }
}
fn boundary(owner: Handle, method: &'static str, f: impl FnOnce(&Kernel) -> Outcome) -> ResultCode {
    guarded(|| {
        let result = handles::route(owner)
            .map_err(Issue::from)
            .and_then(|k| f(&k));
        match result {
            Ok(()) => {
                context::set_diagnostic(owner, None);
                OK
            }
            Err(issue) => {
                let mut message = issue
                    .text
                    .unwrap_or_else(|| format!("{method}: result {}", issue.code));
                message.truncate(message.floor_char_boundary(4096));
                context::set_diagnostic(owner, Some((issue.code, message)));
                issue.code
            }
        }
    })
}
unsafe extern "C" fn host_version(owner: Handle, out: *mut abi::Out) -> ResultCode {
    boundary(owner, "host_version", |k| {
        k.state().owner(owner)?;
        unsafe {
            abi::copy_out(
                out,
                concat!("sco-host/", env!("CARGO_PKG_VERSION")).as_bytes(),
            )
        }?;
        Ok(())
    })
}
unsafe extern "C" fn report(owner: Handle, kind: u32, b: *const abi::Bytes) -> ResultCode {
    boundary(owner, "report", |k| {
        let mut s = k.state();
        let o = s.owner(owner)?;
        if b.is_null() || !b.is_aligned() || kind > abi::REPORT_FAILURE_TEXT {
            return Err(BAD_ARGUMENT.into());
        }
        let text = unsafe { text(&*b, 4096) }?;
        let is_status = matches!(kind, abi::REPORT_STATUS | abi::REPORT_DEGRADED);
        let status_index = if is_status { o.status_index } else { None };
        if kind == abi::REPORT_FAILURE_TEXT {
            context::detail(owner, text.into())?;
        } else if let Some(i) = status_index {
            let current = &mut s.reports[i];
            current.kind = kind;
            current.text.clear();
            current.text.push_str(text);
        } else {
            let id = o.id.clone();
            if is_status {
                let index = s.reports.len();
                s.owner_mut(owner)?.status_index = Some(index);
            }
            s.reports.push(Report {
                owner,
                id,
                kind,
                text: text.into(),
            });
        }
        Ok(())
    })
}
unsafe extern "C" fn diagnostic_read(
    owner: Handle,
    out: *mut abi::Diagnostic,
    b: *mut abi::Out,
) -> ResultCode {
    guarded(|| {
        let result = (|| -> KResult<()> {
            unsafe { output(out) }?;
            if !context::caller_matches(owner) {
                return Err(RETIRED);
            }
            let context::Failure(_, code, text) = context::diagnostic(owner).ok_or(NOT_FOUND)?;
            unsafe {
                abi::copy_out(b, text.as_bytes())?;
                (*out).code = code;
            }
            Ok(())
        })();
        result.err().unwrap_or(OK)
    })
}
unsafe extern "C" fn interface_acquire(
    owner: Handle,
    r: *const abi::InterfaceRequest,
    out: *mut abi::LeaseInfo,
) -> ResultCode {
    boundary(owner, "interface_acquire", |k| {
        let r = unsafe { input(r) }?;
        unsafe { output(out) }?;
        let id = unsafe { text(&r.id, 127) }?;
        let (lease, minor) = k.acquire(owner, id, r.major, r.min_minor).map_err(|code| {
            Issue::new(
                code,
                format!(
                    "interface_acquire {id} {}.{}: result {code}",
                    r.major, r.min_minor
                ),
            )
        })?;
        unsafe {
            (*out).major = r.major;
            (*out).minor = minor;
            (*out).lease = lease;
        }
        Ok(())
    })
}
unsafe extern "C" fn interface_release(owner: Handle, h: Handle) -> ResultCode {
    boundary(owner, "interface_release", |k| {
        Ok(k.release_lease(owner, h)?)
    })
}
unsafe extern "C" fn interface_call(
    owner: Handle,
    h: Handle,
    n: u32,
    r: *const c_void,
    out: *mut c_void,
) -> ResultCode {
    boundary(owner, "interface_call", |k| unsafe {
        k.dispatch(owner, h, n, r, out)
    })
}
unsafe extern "C" fn interface_publish(
    owner: Handle,
    d: *const abi::ProviderDesc,
    out: *mut Handle,
) -> ResultCode {
    boundary(owner, "interface_publish", |k| {
        scalar(out)?;
        let h = unsafe { k.publish(owner, input(d)?) }?;
        unsafe {
            out.write(h);
        }
        Ok(())
    })
}
unsafe extern "C" fn interface_withdraw(owner: Handle, h: Handle) -> ResultCode {
    boundary(owner, "interface_withdraw", |k| Ok(k.withdraw(owner, h)?))
}
unsafe extern "C" fn resource_create(
    owner: Handle,
    ty: u32,
    cookie: u64,
    out: *mut Handle,
) -> ResultCode {
    boundary(owner, "resource_create", |k| {
        scalar(out)?;
        let h = k.resource_create(owner, ty, cookie)?;
        unsafe {
            out.write(h);
        }
        Ok(())
    })
}
unsafe extern "C" fn resource_get(owner: Handle, ty: u32, h: Handle, out: *mut u64) -> ResultCode {
    boundary(owner, "resource_get", |k| {
        scalar(out)?;
        let cookie = k.resource_access(owner, ty, h, false)?;
        unsafe {
            out.write(cookie);
        }
        Ok(())
    })
}
unsafe extern "C" fn resource_close(owner: Handle, ty: u32, h: Handle) -> ResultCode {
    boundary(owner, "resource_close", |k| {
        k.resource_access(owner, ty, h, true)?;
        Ok(())
    })
}
unsafe extern "C" fn event_subscribe(
    owner: Handle,
    d: *const abi::SubscriptionDesc,
    out: *mut Handle,
) -> ResultCode {
    boundary(owner, "event_subscribe", |k| {
        scalar(out)?;
        let h = unsafe { k.subscribe(owner, input(d)?) }?;
        unsafe {
            out.write(h);
        }
        Ok(())
    })
}
unsafe extern "C" fn event_unsubscribe(owner: Handle, h: Handle) -> ResultCode {
    boundary(owner, "event_unsubscribe", |k| Ok(k.unsubscribe(owner, h)?))
}
unsafe extern "C" fn event_emit(owner: Handle, e: *const abi::Event) -> ResultCode {
    boundary(owner, "event_emit", |k| {
        unsafe { k.emit(owner, input(e)?) }?;
        Ok(())
    })
}
pub(super) static TABLE: abi::HostApi = abi::HostApi {
    size: abi::HOST_BASE_SIZE,
    major: abi::ABI_MAJOR,
    minor: abi::ABI_MINOR,
    host_version: Some(host_version),
    report: Some(report),
    diagnostic_read: Some(diagnostic_read),
    interface_acquire: Some(interface_acquire),
    interface_release: Some(interface_release),
    interface_call: Some(interface_call),
    interface_publish: Some(interface_publish),
    interface_withdraw: Some(interface_withdraw),
    resource_create: Some(resource_create),
    resource_get: Some(resource_get),
    resource_close: Some(resource_close),
    event_subscribe: Some(event_subscribe),
    event_unsubscribe: Some(event_unsubscribe),
    event_emit: Some(event_emit),
};
