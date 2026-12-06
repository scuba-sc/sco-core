// SPDX-License-Identifier: GPL-3.0-only
//! Independent synthetic provider: only the matched-source API is a build input.

use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use sco_provider_api::abi::{self, Bytes, ProviderDesc, ProviderMethod};
use sco_provider_api::contracts::*;
use sco_provider_api::{BuiltinProvider, ProviderHost};

pub const INTERFACE: &str = "fixture.external";
pub const READ: u32 = 0;
pub const RESOURCE_TYPE: u32 = 7;
const COOKIE: u64 = 51;

#[repr(C)]
pub struct Reply {
    pub size: u32,
    pub value: u32,
    pub resource: Handle,
}

static CONTRACT: Contract = Contract {
    id: INTERFACE,
    major: 1,
    minor: 0,
    methods: &[Method {
        id: "read",
        context: CONTEXT_HOST,
        stopping_safe: false,
        since_minor: 0,
        request_min_size: 0,
        response_min_size: 16,
        results: &[OK, BAD_ARGUMENT, RETIRED, LIMIT_EXCEEDED, EXTENSION_FAILED],
    }],
    resource_limits: &[(RESOURCE_TYPE, 1)],
};
static METHODS: [ProviderMethod; 1] = [ProviderMethod::from_method(&CONTRACT.methods[0])];

pub struct ExternalProvider {
    host: Option<ProviderHost>,
    required: InterfaceVersion,
    descriptors: u32,
    entries: AtomicU32,
    disposals: AtomicU32,
}

impl ExternalProvider {
    pub fn new(required: InterfaceVersion) -> Self {
        Self {
            host: None,
            required,
            descriptors: 0,
            entries: AtomicU32::new(0),
            disposals: AtomicU32::new(0),
        }
    }

    pub fn counts(&self) -> (u32, u32, u32) {
        (
            self.descriptors,
            self.entries.load(Relaxed),
            self.disposals.load(Relaxed),
        )
    }
}

// SAFETY: metadata is static. Each host keeps the provider at a stable address until it
// confirms retirement; the descriptor is prepared before any callback can access the state.
unsafe impl BuiltinProvider for ExternalProvider {
    fn id(&self) -> &'static str {
        "external-provider"
    }

    fn contract(&self) -> &'static Contract {
        &CONTRACT
    }

    fn revision(&self) -> InterfaceVersion {
        self.required
    }

    fn descriptor(&mut self, host: &ProviderHost) -> ProviderDesc {
        self.descriptors += 1;
        self.host = Some(host.clone());
        ProviderDesc {
            size: size_of::<ProviderDesc>() as u32,
            major: 1,
            minor: 0,
            id: Bytes::new(INTERFACE.as_bytes()),
            methods: METHODS.as_ptr(),
            method_count: 1,
            method_stride: size_of::<ProviderMethod>() as u32,
            ctx: std::ptr::from_mut(self).cast(),
            invoke: Some(invoke),
            drop_resource: Some(dispose),
        }
    }
}

unsafe extern "C" fn invoke(
    provider: Handle,
    ctx: *mut c_void,
    consumer: Handle,
    ordinal: u32,
    request: *const c_void,
    response: *mut c_void,
) -> ResultCode {
    match catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the publishing host retains this provider until retirement.
        let state = unsafe { &*ctx.cast::<ExternalProvider>() };
        state.entries.fetch_add(1, Relaxed);
        if ordinal != READ
            || !request.is_null()
            || !unsafe { abi::has_prefix(response.cast_const(), 16, align_of::<Reply>()) }
        {
            return BAD_ARGUMENT;
        }
        let Some(host) = &state.host else {
            return EXTENSION_FAILED;
        };
        if host.consumer_id(consumer).as_deref() != Some("external-consumer")
            || host.consumer_id(provider).is_some()
        {
            return RETIRED;
        }
        let Some(create) = host.host_table().resource_create else {
            return EXTENSION_FAILED;
        };
        let mut resource = 0;
        let code = unsafe { create(provider, RESOURCE_TYPE, COOKIE, &mut resource) };
        if code == OK {
            // Publish only on success; a refused resource leaves every output untouched.
            let reply = unsafe { &mut *response.cast::<Reply>() };
            reply.value = 734;
            reply.resource = resource;
        }
        code
    })) {
        Ok(code) => code,
        Err(payload) => {
            std::mem::forget(payload);
            EXTENSION_FAILED
        }
    }
}

unsafe extern "C" fn dispose(
    _: Handle,
    ctx: *mut c_void,
    _: Handle,
    kind: u32,
    cookie: u64,
) -> ResultCode {
    let state = unsafe { &*ctx.cast::<ExternalProvider>() };
    state.disposals.fetch_add(1, Relaxed);
    if kind == RESOURCE_TYPE && cookie == COOKIE {
        OK
    } else {
        BAD_ARGUMENT
    }
}
