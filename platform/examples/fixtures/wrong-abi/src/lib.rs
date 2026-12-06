// SPDX-License-Identifier: GPL-3.0-only

use std::mem;
use std::panic::catch_unwind;
use std::ptr;

use sco_sdk::abi::{self, AbiOffer, ExtensionDesc};
use sco_sdk::{ResultCode, BAD_ARGUMENT, EXTENSION_FAILED, OK};

// Across native majors only this 8-byte discovery prefix is shared. In
// particular, there is no ABI 2 descriptor tail and no callable ABI 2 lifecycle.
#[repr(C, align(8))]
struct ForeignDiscovery {
    size: u32,
    major: u16,
    max_minor: u16,
}

static DISCOVERY: ForeignDiscovery = ForeignDiscovery {
    size: size_of::<ForeignDiscovery>() as u32,
    major: 3,
    max_minor: 0,
};

/// # Safety
/// The loader supplies live, disjoint discovery input and output under the native ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sco_extension_query(
    offer: *const AbiOffer,
    out: *mut *const ExtensionDesc,
) -> ResultCode {
    match catch_unwind(|| {
        if out.is_null() || !out.is_aligned() {
            return BAD_ARGUMENT;
        }
        unsafe { out.write(ptr::null()) };
        if !unsafe {
            abi::has_prefix(
                offer.cast(),
                size_of::<AbiOffer>() as u32,
                align_of::<AbiOffer>(),
            )
        } {
            return BAD_ARGUMENT;
        }
        // Deliberately return a genuinely different discovery major despite the
        // package's admissible ABI claim. Only the loader can reject this case.
        unsafe { out.write(ptr::from_ref(&DISCOVERY).cast()) };
        OK
    }) {
        Ok(code) => code,
        Err(payload) => {
            mem::forget(payload);
            EXTENSION_FAILED
        }
    }
}
