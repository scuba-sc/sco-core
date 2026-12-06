// SPDX-License-Identifier: GPL-3.0-only

#[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
compile_error!("the native host extent witness requires Windows x64 MSVC");

use std::{ffi::c_void, ptr};

use sco_sdk::abi::{self, AbiOffer, Bytes, ExtensionDesc, Handle, HostApi, HostApiOps};
use sco_sdk::{ResultCode, BAD_ARGUMENT, EXTENSION_FAILED, OK, VERSION_INCOMPATIBLE};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const c_void,
        len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

const fn wide<const N: usize>(ascii: &[u8; N]) -> [u16; N] {
    let mut result = [0; N];
    let mut i = 0;
    while i < N {
        result[i] = ascii[i] as u16;
        i += 1;
    }
    result
}

const MAP_MARKER: &[u16] = &wide(b"host-extent.map\0");
const QUERY_MARKER: &[u16] = &wide(b"host-extent.query\0");
const LIFECYCLE_MARKER: &[u16] = &wide(b"host-extent.lifecycle\0");

// Marker paths are relative to the fresh host-child working directory. This function runs
// under the loader lock for MAP_MARKER: no Rust I/O, allocation, locks, or other DLL calls.
fn write_marker(name: &[u16], bytes: &[u8]) -> bool {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_NEW: u32 = 1;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    // SAFETY: all callers supply fixed, NUL-terminated names and valid synchronous buffers.
    unsafe {
        let file = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        if file as isize == -1 {
            return false;
        }
        let len = bytes.len() as u32;
        let mut written = 0;
        let success = WriteFile(
            file,
            bytes.as_ptr().cast(),
            len,
            &mut written,
            ptr::null_mut(),
        );
        let closed = CloseHandle(file);
        success != 0 && written == len && closed != 0
    }
}

unsafe extern "C" fn mark_mapped() {
    write_marker(MAP_MARKER, b"mapped");
}

// MSVC invokes the C initialisers on process attach, independently of the ABI query.
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static ON_PROCESS_ATTACH: unsafe extern "C" fn() = mark_mapped;

fn mark_lifecycle() -> ResultCode {
    if write_marker(LIFECYCLE_MARKER, b"entered") {
        OK
    } else {
        EXTENSION_FAILED
    }
}

unsafe extern "C" fn initialise(_: *const HostApi, _: Handle, out: *mut *mut c_void) -> ResultCode {
    let result = mark_lifecycle();
    // SAFETY: the ABI supplies a live output slot. This fixture does not keep instance state.
    unsafe { out.write(ptr::null_mut()) };
    result
}

unsafe extern "C" fn phase(_: Handle, _: *mut c_void) -> ResultCode {
    mark_lifecycle()
}

struct StaticDescriptor(ExtensionDesc);

// SAFETY: the only pointees are the immutable static ID bytes and process-lifetime code.
unsafe impl Sync for StaticDescriptor {}

static DESCRIPTOR: StaticDescriptor = StaticDescriptor(ExtensionDesc {
    size: size_of::<ExtensionDesc>() as u32,
    major: abi::ABI_MAJOR,
    max_minor: abi::ABI_MINOR,
    min_minor: 0,
    reserved16: 0,
    // Demand the physical operations table, not the 120-byte HostApi prefix.
    required_host_size: size_of::<HostApiOps>() as u32,
    id: Bytes::new(b"host-extent-witness"),
    initialise: Some(initialise),
    activate: Some(phase),
    deactivate: Some(phase),
    retire: Some(phase),
});

/// # Safety
/// The loader supplies live, disjoint discovery input and output under the native ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sco_extension_query(
    offer: *const AbiOffer,
    out: *mut *const ExtensionDesc,
) -> ResultCode {
    let marked = write_marker(QUERY_MARKER, &DESCRIPTOR.0.required_host_size.to_le_bytes());
    if out.is_null() || !out.is_aligned() {
        return BAD_ARGUMENT;
    }
    // SAFETY: the ABI supplies an output slot and a readable discovery prefix.
    unsafe { out.write(ptr::null()) };
    if !marked {
        return EXTENSION_FAILED;
    }
    if !unsafe {
        abi::has_prefix(
            offer.cast(),
            size_of::<AbiOffer>() as u32,
            align_of::<AbiOffer>(),
        )
    } {
        return BAD_ARGUMENT;
    }
    if unsafe { (*offer).major } != abi::ABI_MAJOR {
        return VERSION_INCOMPATIBLE;
    }
    unsafe { out.write(&DESCRIPTOR.0) };
    OK
}
