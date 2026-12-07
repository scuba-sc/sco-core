// SPDX-License-Identifier: GPL-3.0-only
//! Checked admission and line validation for the host-local component report sink.
use sco_abi::{self as abi, Bytes, ProviderDesc, ProviderMethod};
use sco_contracts::{Contract, Handle, ResultCode, BAD_ARGUMENT, OK};
// The adapter publishes the admitted line from the authenticated consumer frame.
use sco_plugin_wasm::{EmitLine, OUTPUT};
use sco_provider_api::{BuiltinProvider, ProviderHost};
use std::{ffi::c_void, ptr};

pub use sco_plugin_wasm::OUTPUT as CONTRACT;
pub const ID: &str = "host-plugin-output";
pub const VERSION: &str = "1.0.0";

pub struct OutputProvider;

static METHOD: ProviderMethod = ProviderMethod::from_method(&OUTPUT.methods[0]);

// SAFETY: The publication has static metadata, no private callback state, and the
// callback borrows only the checked caller's synchronous input extent.
unsafe impl BuiltinProvider for OutputProvider {
    fn id(&self) -> &'static str {
        ID
    }

    fn contract(&self) -> &'static Contract {
        &OUTPUT
    }

    fn descriptor(&mut self, _: &ProviderHost) -> ProviderDesc {
        ProviderDesc {
            size: size_of::<ProviderDesc>() as u32,
            major: OUTPUT.major,
            minor: OUTPUT.minor,
            id: Bytes::new(OUTPUT.id.as_bytes()),
            methods: &METHOD,
            method_count: 1,
            method_stride: size_of::<ProviderMethod>() as u32,
            ctx: ptr::null_mut(),
            invoke: Some(admit),
            drop_resource: None,
        }
    }
}

unsafe extern "C" fn admit(
    _: Handle,
    _: *mut c_void,
    _: Handle,
    _: u32,
    request: *const c_void,
    _: *mut c_void,
) -> ResultCode {
    // The checked ABI extent test only guarantees u32 alignment. Check the record alignment
    // before using the typed pointer, and borrow caller bytes only for this synchronous frame.
    if !unsafe {
        abi::has_prefix(
            request,
            size_of::<EmitLine>() as u32,
            align_of::<EmitLine>(),
        )
    } {
        return BAD_ARGUMENT;
    }
    let input = unsafe { &*request.cast::<EmitLine>() };
    if input.reserved != 0 {
        return BAD_ARGUMENT;
    }
    let valid = unsafe { abi::read_bytes(&input.line, 4096) }
        .ok()
        .and_then(|line| std::str::from_utf8(line).ok())
        .is_some_and(|line| !line.is_empty() && !line.chars().any(char::is_control));
    if valid {
        OK
    } else {
        BAD_ARGUMENT
    }
}
