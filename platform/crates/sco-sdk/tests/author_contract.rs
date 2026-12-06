// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::abi::{self, Bytes, Diagnostic, HostApi, InterfaceRequest, LeaseInfo, Out};
use sco_sdk::{
    export_plugin, Host, Plugin, Report, Result, ResultCode, BAD_ARGUMENT, CLOSED,
    EXTENSION_FAILED, NOT_FOUND, OK,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::{mem, ptr};

const OWNER: u64 = 17;
const LEASE: u64 = 41;
const HOST_REFUSAL: ResultCode = 500;
const DETAIL: &str = "a numbered refusal that must outlive cleanup";
const ACTIVATE_PANIC: &str = "caught by the extension shim";
const INIT_PANIC: &str = "initialise panic is the original failure";

thread_local! {
    static STATE: Cell<Observer> = const { Cell::new(Observer {
        acquired: 0, releases: 0, code: OK, drops: 0, reports: 0,
    }) };
}

#[derive(Clone, Copy, Debug)]
struct Observer {
    acquired: usize,
    releases: usize,
    code: ResultCode,
    drops: usize,
    reports: usize,
}

fn update(f: impl FnOnce(&mut Observer)) {
    STATE.with(|state| {
        let mut snapshot = state.get();
        f(&mut snapshot);
        state.set(snapshot);
    });
}

unsafe extern "C" fn acquire(
    owner: u64,
    request: *const InterfaceRequest,
    out: *mut LeaseInfo,
) -> ResultCode {
    let request = unsafe { &*request };
    if owner != OWNER
        || request.major != 1
        || request.min_minor != 0
        || unsafe { abi::read_bytes(&request.id, 127) } != Ok(b"sco.kv".as_slice())
    {
        return BAD_ARGUMENT;
    }
    update(|state| {
        state.acquired += 1;
        state.code = OK;
    });
    unsafe {
        (*out).major = 1;
        (*out).minor = 0;
        (*out).lease = LEASE;
    }
    OK
}

unsafe extern "C" fn release(owner: u64, lease: u64) -> ResultCode {
    if (owner, lease) != (OWNER, LEASE) {
        return BAD_ARGUMENT;
    }
    update(|state| {
        state.releases += 1;
        state.code = CLOSED;
    });
    CLOSED
}

unsafe extern "C" fn call(
    owner: u64,
    lease: u64,
    _: u32,
    _: *const c_void,
    _: *mut c_void,
) -> ResultCode {
    if (owner, lease) != (OWNER, LEASE) {
        return BAD_ARGUMENT;
    }
    update(|state| state.code = HOST_REFUSAL);
    HOST_REFUSAL
}

unsafe extern "C" fn report(owner: u64, kind: u32, text: *const Bytes) -> ResultCode {
    if owner != OWNER {
        return BAD_ARGUMENT;
    }
    update(|state| {
        state.code = OK;
        if kind == abi::REPORT_FAILURE_TEXT {
            let observed = unsafe { abi::read_bytes(&*text, abi::MAX_DIAGNOSTIC_BYTES) };
            if observed == Ok(ACTIVATE_PANIC.as_bytes()) || observed == Ok(INIT_PANIC.as_bytes()) {
                state.reports += 1;
            }
        }
    });
    OK
}

unsafe extern "C" fn diagnostic(owner: u64, out: *mut Diagnostic, text: *mut Out) -> ResultCode {
    let code = STATE.with(|state| state.get().code);
    if owner != OWNER || code == OK {
        return NOT_FOUND;
    }
    let detail = if code == CLOSED {
        b"release refused".as_slice()
    } else {
        DETAIL.as_bytes()
    };
    match unsafe { abi::copy_out(text, detail) } {
        Ok(()) => {
            unsafe { (*out).code = code };
            OK
        }
        Err(code) => code,
    }
}

macro_rules! not_in_observer {
    ($($name:ident($($arg:ty),+);)+) => { $(
        unsafe extern "C" fn $name($(_: $arg),+) -> ResultCode { BAD_ARGUMENT }
    )+ };
}
not_in_observer! {
    version(u64, *mut Out);
    publish(u64, *const abi::ProviderDesc, *mut u64);
    withdraw(u64, u64);
    create(u64, u32, u64, *mut u64);
    get(u64, u32, u64, *mut u64);
    close(u64, u32, u64);
    subscribe(u64, *const abi::SubscriptionDesc, *mut u64);
    unsubscribe(u64, u64);
    emit(u64, *const abi::Event);
}

static BASE: HostApi = HostApi {
    size: abi::HOST_BASE_SIZE,
    major: abi::ABI_MAJOR,
    minor: abi::ABI_MINOR,
    host_version: Some(version),
    report: Some(report),
    diagnostic_read: Some(diagnostic),
    interface_acquire: Some(acquire),
    interface_release: Some(release),
    interface_call: Some(call),
    interface_publish: Some(publish),
    interface_withdraw: Some(withdraw),
    resource_create: Some(create),
    resource_get: Some(get),
    resource_close: Some(close),
    event_subscribe: Some(subscribe),
    event_unsubscribe: Some(unsubscribe),
    event_emit: Some(emit),
};

#[derive(Default)]
struct Author;

impl Drop for Author {
    fn drop(&mut self) {
        update(|state| state.drops += 1);
    }
}

impl Plugin for Author {
    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        {
            let _ordinary_drop = host.kv()?;
        }
        mem::forget(host.kv()?);
        let lease = host.kv()?;
        let original = lease.delete(host, "token").unwrap_err();
        let cleanup = lease.release(host).unwrap_err();
        assert_eq!(cleanup.code(), CLOSED);
        assert_eq!(cleanup.diagnostic(), Some("release refused"));
        assert_eq!(host.diagnostic()?.unwrap().code, CLOSED);
        host.report(Report::Info, "ordinary success clears diagnostic")?;
        assert!(host.diagnostic()?.is_none());
        assert_eq!(original.code(), HOST_REFUSAL);
        assert_eq!(original.diagnostic(), Some(DETAIL));
        let _unwind_drop = host.kv()?;
        panic!("{ACTIVATE_PANIC}");
    }
}

export_plugin!(id = "author-contract", plugin = Author);

#[test]
fn public_author_boundary_preserves_failure_and_never_cleans_up_from_drop() {
    let mut descriptor = ptr::null();
    let offer = abi::AbiOffer {
        size: size_of::<abi::AbiOffer>() as u32,
        major: abi::ABI_MAJOR,
        max_minor: abi::ABI_MINOR,
    };
    assert_eq!(unsafe { sco_extension_query(&offer, &mut descriptor) }, OK);
    let callbacks = unsafe { &*descriptor };
    let mut state = ptr::null_mut();
    assert_eq!(
        unsafe { callbacks.initialise.unwrap()(&BASE, OWNER, &mut state) },
        OK
    );
    assert_eq!(
        unsafe { callbacks.activate.unwrap()(OWNER, state) },
        EXTENSION_FAILED
    );
    let observed = STATE.with(Cell::get);
    assert_eq!(
        (observed.acquired, observed.releases, observed.drops),
        (4, 1, 0)
    );
    assert_eq!(observed.reports, 1);
    assert_eq!(unsafe { callbacks.retire.unwrap()(OWNER, state) }, OK);
    assert_eq!(STATE.with(Cell::get).drops, 1);
}

#[test]
fn initialise_panic_and_panicking_state_destructor_do_not_double_unwind() {
    #[derive(Default)]
    struct Broken;

    impl Plugin for Broken {
        fn initialise(&mut self, _: &Host<'_>) -> Result<()> {
            panic!("{INIT_PANIC}");
        }

        fn activate(&mut self, _: &Host<'_>) -> Result<()> {
            unreachable!("a failed initialisation never returns native state")
        }
    }

    impl Drop for Broken {
        fn drop(&mut self) {
            update(|state| state.drops += 1);
            panic!("destructor panic");
        }
    }

    static DESCRIPTOR: sco_sdk::__export::Descriptor =
        sco_sdk::__export::Descriptor::new::<Broken>("broken-init");
    let offer = abi::AbiOffer {
        size: size_of::<abi::AbiOffer>() as u32,
        major: abi::ABI_MAJOR,
        max_minor: abi::ABI_MINOR,
    };
    let mut descriptor = ptr::null();
    let mut state = ptr::null_mut();
    assert_eq!(
        unsafe { sco_sdk::__export::query(&DESCRIPTOR, &offer, &mut descriptor) },
        OK
    );
    let initialise = unsafe { (*descriptor).initialise.unwrap() };
    assert_eq!(
        unsafe { initialise(&BASE, OWNER, &mut state) },
        EXTENSION_FAILED
    );
    assert!(state.is_null());
    let observed = STATE.with(Cell::get);
    assert_eq!((observed.drops, observed.reports), (1, 1));
}
