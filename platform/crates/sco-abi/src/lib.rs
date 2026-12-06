// SPDX-License-Identifier: GPL-3.0-only
//! The native ABI is a C wire format, not a Rust ownership or thread-safety contract.
//! `declarations` is expanded into both these Rust types and the standalone C header.

use core::ffi::c_void;
use sco_contracts::{
    runtime_event, Method, BAD_ARGUMENT, BUFFER_TOO_SMALL, LIMIT_EXCEEDED, VERSION_INCOMPATIBLE,
};
pub use sco_contracts::{Handle, ResultCode};

#[macro_use]
mod declarations;
pub mod header;

macro_rules! declare_record {
    ($rust:ident, $c:ident { $($field:ident($($ty:tt)+)),+ $(,)? }) => {
        #[repr(C)]
        #[derive(Clone, Copy, Debug)]
        pub struct $rust { $(pub $field: $($ty)+),+ }
    };
}
macro_rules! declare_function {
    ($rust:ident, $c:ident($($arg:ident($($ty:tt)+)),+) $(=> $export:ident)?) => {
        pub type $rust = unsafe extern "C" fn($($arg: $($ty)+),+) -> ResultCode;
    };
}
macro_rules! declare_constant {
    ($rust:ident, $c:ident, $ty:ty, $value:expr) => {
        pub const $rust: $ty = $value;
    };
}
abi_records!(declare_record);
abi_functions!(declare_function);
abi_constants!(declare_constant);

impl HostApi {
    /// Checks the advertised extent and selected version without borrowing the whole table.
    ///
    /// # Safety
    /// An aligned non-null pointer must contain an initialized size word and every field read
    /// after the size check. The producer must honor the advertised extent.
    unsafe fn covers(host: *const Self, required: u32, min_minor: u16) -> bool {
        unsafe {
            has_prefix(host.cast(), required, align_of::<Self>())
                && (&raw const (*host).major).read() == ABI_MAJOR
                && (&raw const (*host).minor).read() >= min_minor
        }
    }
}

macro_rules! base_accessors {
    ($name:ident, $c:ident {
        size(u32), major(u16), minor(u16), $($field:ident(Option<$ty:ident>)),+
    }) => {
        impl $name {
            $(
                #[doc = concat!("Read `", stringify!($field), "` only if its entire slot is advertised.")]
                ///
                /// # Safety
                /// An aligned non-null pointer must contain an initialized size word. The
                /// immutable table must honor its advertised extent and initialize covered fields.
                #[inline]
                pub unsafe fn $field(host: *const Self, min_minor: u16) -> Option<$ty> {
                    let end = core::mem::offset_of!(Self, $field) + size_of::<Option<$ty>>();
                    if unsafe { Self::covers(host, end as u32, min_minor) } {
                        unsafe { (&raw const (*host).$field).read() }
                    } else {
                        None
                    }
                }
            )+
        }
    };
}
host_record!(base_accessors);

macro_rules! ops_accessor {
    ($name:ident, $c:ident { base(HostApi), $($field:ident(Option<$ty:ident>)),+ }) => {
        impl $name {
            /// Obtain the full operations view only if the complete group is present and non-null.
            ///
            /// # Safety
            /// An aligned non-null pointer must contain an initialized size word. The immutable
            /// table must honor its advertised extent and carry provenance over a real
            /// `HostApiOps` prefix when it advertises the operations group.
            #[inline]
            pub unsafe fn checked(host: *const HostApi, min_minor: u16) -> Option<*const Self> {
                if !unsafe { HostApi::covers(host, HOST_OPS_SIZE, min_minor) } {
                    return None;
                }
                let ops = host.cast::<Self>();
                unsafe { ($((&raw const (*ops).$field).read().is_some())&&+).then_some(ops) }
            }
        }
    };
}
ops_record!(ops_accessor);

const _: () = {
    assert!(size_of::<HostApi>() == HOST_BASE_SIZE as usize);
    assert!(size_of::<HostApiOps>() == HOST_OPS_SIZE as usize);
    assert!(core::mem::offset_of!(HostApiOps, base) == 0);
};

/// Maximum individual byte span or advertised output capacity, not an allocation target.
pub const MAX_BYTES: usize = 1_048_576;

/// Maximum UTF-8 byte count of a scoped diagnostic.
pub const MAX_DIAGNOSTIC_BYTES: usize = 4096;

// Never truncate a long native buffer to what could be mistaken for a valid ABI span.
const fn encoded_len(n: usize) -> u32 {
    if n > u32::MAX as usize {
        u32::MAX
    } else {
        n as u32
    }
}

impl Bytes {
    /// The descriptor does not extend the lifetime of the borrowed input.
    pub const fn new(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: encoded_len(bytes.len()),
            reserved: 0,
        }
    }
}

impl Out {
    /// The storage must remain exclusively writable while this descriptor is in use.
    pub fn new(storage: &mut [u8]) -> Self {
        if storage.is_empty() {
            return Self::probe();
        }
        Self {
            capacity: encoded_len(storage.len()),
            ptr: storage.as_mut_ptr(),
            ..Self::probe()
        }
    }

    pub const fn probe() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            capacity: 0,
            ptr: core::ptr::null_mut(),
            len: 0,
            reserved: 0,
        }
    }
}

impl ProviderMethod {
    pub const fn from_method(method: &Method) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            context: method.context,
            since_minor: method.since_minor,
            reserved: 0,
            request_min_size: method.request_min_size,
            response_min_size: method.response_min_size,
        }
    }
}

/// Test an extensible record's prefix without forming a reference to its known or future body.
///
/// # Safety
/// A nonnull, aligned `record` must designate at least one readable, initialized `u32`.
/// The caller must supply the alignment of the record/field being read and remains responsible
/// for the actual allocation and initialization behind the producer's advertised size.
#[inline]
pub unsafe fn has_prefix(record: *const c_void, required: u32, alignment: usize) -> bool {
    required >= size_of::<u32>() as u32
        && alignment.is_power_of_two()
        && !record.is_null()
        && record
            .addr()
            .is_multiple_of(alignment.max(align_of::<u32>()))
        && unsafe { record.cast::<u32>().read() } >= required
}

/// Validate the fixed span before borrowing any payload, including a zero-length null span.
///
/// # Safety
/// Nonempty accepted spans must point into live, initialized, immutably borrowed storage
/// for the returned borrow's entire lifetime. A length check does not establish provenance.
#[inline]
pub unsafe fn read_bytes(bytes: &Bytes, maximum: usize) -> Result<&[u8], ResultCode> {
    let len = bytes.len as usize;
    if bytes.reserved != 0 || len > maximum.min(MAX_BYTES) {
        return Err(BAD_ARGUMENT);
    }
    if len == 0 {
        return Ok(&[]);
    }
    if bytes.ptr.is_null() {
        return Err(BAD_ARGUMENT);
    }
    Ok(unsafe { core::slice::from_raw_parts(bytes.ptr, len) })
}

/// Read exactly the tick 1.0 payload, independently of byte alignment and host endianness.
///
/// # Safety
/// The event must meet the requirements of [`has_prefix`]; a covered event and its spans
/// must be initialized, and accepted bytes must be readable and immutable during the call.
pub unsafe fn read_tick_ns(event: *const Event) -> Result<u64, ResultCode> {
    if !unsafe { has_prefix(event.cast(), size_of::<Event>() as u32, align_of::<Event>()) } {
        return Err(BAD_ARGUMENT);
    }
    let tick = runtime_event::TICK;
    let event = unsafe { &*event };
    let id = tick.id.as_bytes();
    if unsafe { read_bytes(&event.id, id.len())? } != id {
        return Err(BAD_ARGUMENT);
    }
    if (event.major, event.minor) != tick.version.parts() {
        return Err(VERSION_INCOMPATIBLE);
    }
    let bytes = unsafe { read_bytes(&event.payload, tick.payload.width() as usize)? };
    Ok(u64::from_le_bytes(
        bytes.try_into().map_err(|_| BAD_ARGUMENT)?,
    ))
}

/// Check a caller-owned output without reading its write-only `len` or touching any storage.
///
/// # Safety
/// As for [`has_prefix`], the size field must be readable. A sufficient advertised prefix
/// must cover readable initialized `capacity`, `ptr` and `reserved` fields.
#[inline]
pub unsafe fn validate_out(out: *mut Out) -> Result<(), ResultCode> {
    if !unsafe { has_prefix(out.cast(), size_of::<Out>() as u32, align_of::<Out>()) } {
        return Err(BAD_ARGUMENT);
    }
    let (ptr, capacity, reserved) = unsafe { ((*out).ptr, (*out).capacity, (*out).reserved) };
    if reserved != 0 || capacity as usize > MAX_BYTES || ptr.is_null() != (capacity == 0) {
        return Err(BAD_ARGUMENT);
    }
    Ok(())
}

/// Copy the complete result or report the exact required byte count. Never writes a terminator,
/// padding, a future record tail, or a partial result.
///
/// # Safety
/// In addition to [`validate_out`]'s requirements, `len` must be writable and the advertised
/// destination must be exclusively writable for `capacity` bytes. Input, descriptor and output
/// storage must not overlap. Do not pass a record concurrently accessed by another thread.
#[inline]
pub unsafe fn copy_out(out: *mut Out, bytes: &[u8]) -> Result<(), ResultCode> {
    unsafe { validate_out(out)? };
    if bytes.len() > MAX_BYTES {
        return Err(LIMIT_EXCEEDED);
    }
    let len = bytes.len() as u32;
    if unsafe { (*out).capacity } < len {
        unsafe { (&raw mut (*out).len).write(len) };
        return Err(BUFFER_TOO_SMALL);
    }
    if len != 0 {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), (*out).ptr, bytes.len()) };
    }
    unsafe { (&raw mut (*out).len).write(len) };
    Ok(())
}
