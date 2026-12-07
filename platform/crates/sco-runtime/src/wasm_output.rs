// SPDX-License-Identifier: GPL-3.0-only
//! Checked host-local report sink for the component world.
use sco_abi::{self as abi, Bytes, ProviderDesc, ProviderMethod, ReportFn, REPORT_INFO};
use sco_contracts::{Contract, Handle, ResultCode, BAD_ARGUMENT};
use sco_plugin_wasm::{EmitLine, OUTPUT};
use sco_provider_api::{BuiltinProvider, ProviderHost};
use std::{ffi::c_void, ptr};

pub use sco_plugin_wasm::OUTPUT as CONTRACT;
pub const ID: &str = "host-plugin-output";
pub const VERSION: &str = "1.0.0";

#[derive(Default)]
pub struct OutputProvider(Option<ReportFn>);

static METHOD: ProviderMethod = ProviderMethod::from_method(&OUTPUT.methods[0]);

// SAFETY: The publication has static method metadata and a stable boxed context retained by
// the runtime through retirement. The callback performs one checked report with borrowed bytes.
unsafe impl BuiltinProvider for OutputProvider {
    fn id(&self) -> &'static str {
        ID
    }

    fn contract(&self) -> &'static Contract {
        &OUTPUT
    }

    fn descriptor(&mut self, host: &ProviderHost) -> ProviderDesc {
        self.0 = host.host_table().report;
        ProviderDesc {
            size: size_of::<ProviderDesc>() as u32,
            major: OUTPUT.major,
            minor: OUTPUT.minor,
            id: Bytes::new(OUTPUT.id.as_bytes()),
            methods: &METHOD,
            method_count: 1,
            method_stride: size_of::<ProviderMethod>() as u32,
            ctx: ptr::from_mut(self).cast(),
            invoke: Some(emit),
            drop_resource: None,
        }
    }
}

unsafe extern "C" fn emit(
    _: Handle,
    ctx: *mut c_void,
    consumer: Handle,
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
    if !valid {
        return BAD_ARGUMENT;
    }
    match unsafe { &*ctx.cast::<OutputProvider>() }.0 {
        Some(report) => unsafe { report(consumer, REPORT_INFO, &input.line) },
        None => BAD_ARGUMENT,
    }
}
