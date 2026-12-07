// SPDX-License-Identifier: GPL-3.0-only

use core::{
    alloc::{GlobalAlloc, Layout},
    panic::PanicInfo,
};

#[cfg(not(all(
    target_arch = "wasm32",
    target_env = "p2",
    not(target_feature = "atomics")
)))]
compile_error!("build this guest for the single-threaded wasm32-wasip2 target");

// Neither allocation nor a panic needs any ambient WASI imports.
#[global_allocator]
static ALLOCATOR: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

// Bindgen must lower host-returned strings into the allocator from which the guest frees them.
#[unsafe(no_mangle)]
unsafe extern "C" fn cabi_realloc(
    old: *mut u8,
    old_len: usize,
    align: usize,
    len: usize,
) -> *mut u8 {
    let layout =
        |n| Layout::from_size_align(n, align).unwrap_or_else(|_| core::arch::wasm32::unreachable());
    let new = layout(len);
    if len == 0 {
        if old_len != 0 {
            unsafe { ALLOCATOR.dealloc(old, layout(old_len)) };
        }
        return new.dangling_ptr().as_ptr();
    }
    // SAFETY: the canonical ABI supplies the original allocation and layout when growing it.
    let result = if old_len == 0 {
        unsafe { ALLOCATOR.alloc(new) }
    } else {
        unsafe { ALLOCATOR.realloc(old, layout(old_len), len) }
    };
    if result.is_null() {
        core::arch::wasm32::unreachable();
    }
    result
}

// LLVM lowers byte-string comparison to memcmp; the no_std component links no libc.
#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(
    left: *const core::ffi::c_void,
    right: *const core::ffi::c_void,
    len: usize,
) -> core::ffi::c_int {
    let (left, right) = (left.cast::<u8>(), right.cast::<u8>());
    for offset in 0..len {
        // SAFETY: the caller provides two readable spans of length len.
        let difference = unsafe { i32::from(*left.add(offset)) - i32::from(*right.add(offset)) };
        if difference != 0 {
            return difference;
        }
    }
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}
