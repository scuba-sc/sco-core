// SPDX-License-Identifier: GPL-3.0-only
//! Single-publication witness, independently authored against the provider interface.
//! This deliberately does not exercise the production kernel.

use std::cell::Cell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::mem::{align_of, size_of};
use std::ptr::{self, null};
use std::sync::Arc;

use external_provider::{ExternalProvider, Reply};
use sco_provider_api::abi::{self, DropResourceFn, HostApi, InvokeFn, ProviderDesc, ProviderMethod};
use sco_provider_api::contracts::*;
use sco_provider_api::{BuiltinProvider, ProviderHost, PROVIDER_API_REVISION};

const PROVIDER: Handle = 18;
const CONSUMER: Handle = 31;
const LEASE: Handle = 62;
const RESOURCE: Handle = 501;
thread_local! {
    static INVOKING: Cell<bool> = const { Cell::new(false) };
    static COOKIE: Cell<Option<u64>> = const { Cell::new(None) };
}

unsafe extern "C" fn create(owner: Handle, kind: u32, cookie: u64, out: *mut Handle) -> ResultCode {
    if !INVOKING.get() || owner != PROVIDER {
        return WRONG_CONTEXT;
    }
    if kind != 7 || out.is_null() || !out.is_aligned() {
        return BAD_ARGUMENT;
    }
    if COOKIE.get().is_some() {
        return LIMIT_EXCEEDED;
    }
    COOKIE.set(Some(cookie));
    unsafe { out.write(RESOURCE) };
    OK
}

static HOST_TABLE: HostApi = HostApi {
    size: 120,
    major: abi::ABI_MAJOR,
    minor: abi::ABI_MINOR,
    host_version: None,
    report: None,
    diagnostic_read: None,
    interface_acquire: None,
    interface_release: None,
    interface_call: None,
    interface_publish: None,
    interface_withdraw: None,
    resource_create: Some(create),
    resource_get: None,
    resource_close: None,
    event_subscribe: None,
    event_unsubscribe: None,
    event_emit: None,
};

struct Registration<'a> {
    ctx: *mut c_void,
    invoke: InvokeFn,
    dispose: DropResourceFn,
    response_min_size: u32,
    live: bool,
    _backing: PhantomData<&'a mut dyn BuiltinProvider>,
}

impl Registration<'_> {
    fn call(&self, owner: Handle, lease: Handle, ordinal: u32, reply: &mut Reply) -> ResultCode {
        if !self.live || owner != CONSUMER || lease != LEASE {
            return RETIRED;
        }
        if ordinal != 0 {
            return BAD_ARGUMENT;
        }
        let out = ptr::from_mut(reply).cast::<c_void>();
        if !unsafe { abi::has_prefix(out.cast_const(), self.response_min_size, align_of::<Reply>()) }
        {
            return BAD_ARGUMENT;
        }
        INVOKING.set(true);
        let code = unsafe { (self.invoke)(PROVIDER, self.ctx, owner, ordinal, null(), out) };
        INVOKING.set(false);
        code
    }

    fn release(&mut self, owner: Handle, lease: Handle) -> ResultCode {
        if !self.live || owner != CONSUMER || lease != LEASE {
            return RETIRED;
        }
        self.live = false;
        if let Some(cookie) = COOKIE.take() {
            // Admission checked the disposer. Close the registration and take the cookie before
            // entering it; a later release has no authority to enter the provider again.
            unsafe { (self.dispose)(PROVIDER, self.ctx, owner, 7, cookie) }
        } else {
            OK
        }
    }
}

fn register(provider: &mut dyn BuiltinProvider) -> Result<Registration<'_>, ResultCode> {
    if !PROVIDER_API_REVISION.serves(provider.revision()) {
        return Err(VERSION_INCOMPATIBLE);
    }
    let contract = provider.contract();
    if contract.id != "fixture.external" || (contract.major, contract.minor) != (1, 0) {
        return Err(VERSION_INCOMPATIBLE);
    }
    if contract.resource_limits != [(7, 1)] {
        return Err(BAD_ARGUMENT);
    }
    let identity: Arc<str> = Arc::from("external-consumer");
    let host = ProviderHost::new(
        &HOST_TABLE,
        Arc::new(move |consumer| (INVOKING.get() && consumer == CONSUMER).then(|| identity.clone())),
    );
    let desc = provider.descriptor(&host);
    if desc.size != size_of::<ProviderDesc>() as u32
        || unsafe { abi::read_bytes(&desc.id, 127)? } != b"fixture.external"
        || (desc.major, desc.minor) != (1, 0)
        || desc.method_count != 1
        || desc.method_stride != size_of::<ProviderMethod>() as u32
        || !unsafe {
            abi::has_prefix(desc.methods.cast(), desc.method_stride, align_of::<ProviderMethod>())
        }
    {
        return Err(BAD_ARGUMENT);
    }
    let method = unsafe { &*desc.methods };
    if (
        method.size,
        method.context,
        method.since_minor,
        method.reserved,
        method.request_min_size,
        method.response_min_size,
    ) != (desc.method_stride, CONTEXT_HOST, 0, 0, 0, 16)
    {
        return Err(BAD_ARGUMENT);
    }
    Ok(Registration {
        ctx: desc.ctx,
        invoke: desc.invoke.ok_or(BAD_ARGUMENT)?,
        dispose: desc.drop_resource.ok_or(BAD_ARGUMENT)?,
        response_min_size: method.response_min_size,
        live: true,
        _backing: PhantomData,
    })
}

fn main() {
    let mut provider = ExternalProvider::new(InterfaceVersion::new(1, 0).unwrap());
    assert_eq!(provider.id(), "external-provider");
    let mut reply = Reply {
        size: 4,
        value: 900,
        resource: 0,
    };
    {
        let mut admitted = register(&mut provider).expect("compatible registration");
        assert_eq!(admitted.call(CONSUMER, LEASE, 0, &mut reply), 5);
        assert_eq!((reply.value, reply.resource), (900, 0));
        reply.size = 16;
        assert_eq!(admitted.call(PROVIDER, LEASE, 0, &mut reply), 3);
        assert_eq!(admitted.call(CONSUMER, LEASE, 1, &mut reply), 5);
        assert_eq!(admitted.call(CONSUMER, LEASE, 0, &mut reply), 0);
        assert_eq!((reply.value, reply.resource), (734, 501));
        assert_eq!(admitted.release(CONSUMER, LEASE), 0);
        assert_eq!(admitted.release(CONSUMER, LEASE), 3);
        assert_eq!(admitted.call(CONSUMER, LEASE, 0, &mut reply), 3);
    }
    assert_eq!(provider.counts(), (1, 1, 1));
    println!(
        "accepted value={} resource={}; descriptors=1 entries=1 disposals=1",
        reply.value, reply.resource
    );

    for revision in [(2, 0), (1, 1)] {
        let mut incompatible =
            ExternalProvider::new(InterfaceVersion::new(revision.0, revision.1).unwrap());
        assert_eq!(register(&mut incompatible).err(), Some(2));
        assert_eq!(incompatible.counts(), (0, 0, 0));
        println!(
            "refused revision={}.{} result=2 descriptors=0 entries=0 disposals=0",
            revision.0, revision.1
        );
    }
}
