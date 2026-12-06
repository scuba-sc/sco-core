// SPDX-License-Identifier: GPL-3.0-only
use super::{Descriptor, LoadError};
use sco_abi::{
    has_prefix, read_bytes, AbiOffer, ExtensionDesc, HostApi, HostApiOps, HOST_BASE_SIZE,
    HOST_OPS_SIZE,
};
use sco_contracts::{BAD_ARGUMENT, VERSION_INCOMPATIBLE};

pub(super) unsafe fn negotiate(
    raw: *const ExtensionDesc,
    id: &str,
    manifest_min: u16,
    offer: &AbiOffer,
    host: *const HostApi,
) -> Result<Descriptor, LoadError> {
    let malformed = |text| LoadError::new("query", BAD_ARGUMENT, text);
    let incompatible = |text| LoadError::new("query", VERSION_INCOMPATIBLE, text);
    // Same layout as the discovery prefix, including the required alignment, even for unknown
    // majors. In particular, do not require the larger alignment or extent before checking major.
    let prefix = raw.cast::<AbiOffer>();
    if !unsafe {
        has_prefix(
            prefix.cast(),
            size_of::<AbiOffer>() as u32,
            align_of::<AbiOffer>(),
        )
    } {
        return Err(malformed("missing or short ABI discovery prefix"));
    }
    // SAFETY: only the fixed discovery extent has been checked.
    let discovery = unsafe { prefix.read() };
    if discovery.major != offer.major {
        return Err(LoadError::new(
            "query",
            VERSION_INCOMPATIBLE,
            format!(
                "descriptor ABI major {} differs from manifest/host ABI major {}",
                discovery.major, offer.major
            ),
        ));
    }
    if !unsafe {
        has_prefix(
            raw.cast(),
            size_of::<ExtensionDesc>() as u32,
            align_of::<ExtensionDesc>(),
        )
    } {
        return Err(malformed("short or misaligned ABI 2 descriptor"));
    }
    // SAFETY: ABI major and the full extent of each ABI 2.0 member have now been checked.
    let desc = unsafe { raw.read() };
    if desc.reserved16 != 0 || desc.min_minor > desc.max_minor {
        return Err(malformed("invalid reserved field or ABI minor interval"));
    }
    let minor = offer.max_minor.min(desc.max_minor);
    if minor < manifest_min.max(desc.min_minor) {
        return Err(LoadError::new(
            "query",
            VERSION_INCOMPATIBLE,
            format!(
                "descriptor ABI minor interval {}..={} and manifest minimum {manifest_min} do not accept host maximum {}",
                desc.min_minor, desc.max_minor, offer.max_minor
            ),
        ));
    }
    // SAFETY: the query contract supplies stable storage for this fixed byte span. The manifest
    // parser already checked the canonical ID grammar, so exact equality also checks that grammar.
    if unsafe { read_bytes(&desc.id, 127) }.ok() != Some(id.as_bytes()) {
        return Err(malformed(
            "descriptor ID does not match the installed manifest ID",
        ));
    }
    let (Some(initialise), Some(activate), Some(deactivate), Some(retire)) =
        (desc.initialise, desc.activate, desc.deactivate, desc.retire)
    else {
        return Err(malformed("descriptor omits a mandatory lifecycle callback"));
    };
    if !matches!(desc.required_host_size, HOST_BASE_SIZE | HOST_OPS_SIZE) {
        return Err(malformed(
            "descriptor requests an undefined host table extent",
        ));
    }
    if !unsafe { supports_host(host, minor, desc.required_host_size) } {
        return Err(incompatible(
            "host table does not provide the negotiated ABI version and slots",
        ));
    }
    Ok(Descriptor {
        minor,
        initialise,
        activate,
        deactivate,
        retire,
    })
}

unsafe fn supports_host(host: *const HostApi, minor: u16, required: u32) -> bool {
    if !unsafe { has_prefix(host.cast(), required, align_of::<HostApi>()) } {
        return false;
    }
    // Use the generated whole-member projections. A base consumer never reads the tail,
    // even when the host supplies an operations allocation.
    macro_rules! present {
        ($($slot:ident),+ $(,)?) => { true $(&& unsafe { HostApi::$slot(host, minor).is_some() })+ };
    }
    present!(
        host_version,
        report,
        diagnostic_read,
        interface_acquire,
        interface_release,
        interface_call,
        interface_publish,
        interface_withdraw,
        resource_create,
        resource_get,
        resource_close,
        event_subscribe,
        event_unsubscribe,
        event_emit
    ) && (required == HOST_BASE_SIZE || unsafe { HostApiOps::checked(host, minor).is_some() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sco_abi::{Bytes, ABI_MAJOR, ABI_MINOR};
    use sco_contracts::{Handle, ResultCode, OK};
    use std::ffi::c_void;
    use std::mem::size_of_val;
    use std::ptr;

    const OFFER: AbiOffer = AbiOffer {
        size: 8,
        major: ABI_MAJOR,
        max_minor: ABI_MINOR,
    };

    unsafe extern "C" fn initialise(
        _: *const HostApi,
        _: Handle,
        _: *mut *mut c_void,
    ) -> ResultCode {
        OK
    }
    unsafe extern "C" fn phase(_: Handle, _: *mut c_void) -> ResultCode {
        OK
    }

    fn valid_desc() -> ExtensionDesc {
        ExtensionDesc {
            size: size_of::<ExtensionDesc>() as u32,
            major: ABI_MAJOR,
            max_minor: ABI_MINOR,
            min_minor: 0,
            reserved16: 0,
            required_host_size: HOST_BASE_SIZE,
            id: Bytes::new(b"consumer"),
            initialise: Some(initialise),
            activate: Some(phase),
            deactivate: Some(phase),
            retire: Some(phase),
        }
    }

    #[test]
    fn foreign_major_is_read_using_only_its_real_discovery_allocation() {
        let foreign = AbiOffer {
            major: ABI_MAJOR + 1,
            ..OFFER
        };
        let raw = ptr::from_ref(&foreign).cast::<ExtensionDesc>();
        assert_eq!(
            unsafe { negotiate(raw, "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            VERSION_INCOMPATIBLE
        );
        let raw = ptr::from_ref(&OFFER).cast::<ExtensionDesc>();
        assert_eq!(
            unsafe { negotiate(raw, "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            BAD_ARGUMENT
        );
        assert_eq!(
            unsafe { negotiate(ptr::null(), "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            BAD_ARGUMENT
        );
    }

    #[test]
    fn rejects_empty_minor_intersection_without_consulting_the_host_table() {
        let desc = valid_desc();
        assert_eq!(
            unsafe { negotiate(&desc, "consumer", ABI_MINOR + 1, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            VERSION_INCOMPATIBLE
        );
        let desc = ExtensionDesc {
            min_minor: ABI_MINOR + 1,
            max_minor: ABI_MINOR + 1,
            ..valid_desc()
        };
        assert_eq!(
            unsafe { negotiate(&desc, "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            VERSION_INCOMPATIBLE
        );
        let reversed = ExtensionDesc {
            max_minor: ABI_MINOR,
            ..desc
        };
        assert_eq!(
            unsafe { negotiate(&reversed, "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            BAD_ARGUMENT
        );
    }

    #[test]
    fn rejects_wrong_identity_missing_callback_and_nonmember_extent() {
        assert_eq!(
            unsafe { negotiate(&valid_desc(), "different", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            BAD_ARGUMENT
        );
        let no_retire = ExtensionDesc {
            retire: None,
            ..valid_desc()
        };
        assert_eq!(
            unsafe { negotiate(&no_retire, "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            BAD_ARGUMENT
        );
        let partial_ops = ExtensionDesc {
            required_host_size: HOST_BASE_SIZE + 1,
            ..valid_desc()
        };
        assert_eq!(
            unsafe { negotiate(&partial_ops, "consumer", 0, &OFFER, ptr::null()) }
                .unwrap_err()
                .result,
            BAD_ARGUMENT
        );
    }

    #[test]
    fn base_only_allocation_refuses_the_tail_and_null_base_slots() {
        let base = *sco_kernel::Kernel::new().host_table();
        assert_eq!(size_of_val(&base) as u32, HOST_BASE_SIZE);
        let host = &base;
        let accepted = unsafe { negotiate(&valid_desc(), "consumer", 0, &OFFER, host) }.unwrap();
        assert_eq!(accepted.minor, ABI_MINOR);
        let needs_ops = ExtensionDesc {
            required_host_size: HOST_OPS_SIZE,
            ..valid_desc()
        };
        assert_eq!(
            unsafe { negotiate(&needs_ops, "consumer", 0, &OFFER, host) }
                .unwrap_err()
                .result,
            VERSION_INCOMPATIBLE
        );
        let incomplete = HostApi {
            event_emit: None,
            ..base
        };
        assert_eq!(
            unsafe { negotiate(&valid_desc(), "consumer", 0, &OFFER, &incomplete,) }
                .unwrap_err()
                .result,
            VERSION_INCOMPATIBLE
        );
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn required_size_past_populated_base_refuses_without_probing_tail() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(
                address: *mut c_void,
                size: usize,
                kind: u32,
                protect: u32,
            ) -> *mut c_void;
            fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
        }

        // 64 KiB is an integral number of non-large Win64 pages. Reserve both halves;
        // commit only the first. Even a single read at offset 120 hits inaccessible memory.
        const HALF: usize = 64 * 1024;
        const MEM_RESERVE: u32 = 0x2000;
        const MEM_COMMIT: u32 = 0x1000;
        const PAGE_NOACCESS: u32 = 0x01;
        const PAGE_READWRITE: u32 = 0x04;
        struct Reservation(*mut c_void);
        impl Drop for Reservation {
            fn drop(&mut self) {
                const MEM_RELEASE: u32 = 0x8000;
                unsafe { VirtualFree(self.0, 0, MEM_RELEASE) };
            }
        }

        let address =
            unsafe { VirtualAlloc(ptr::null_mut(), 2 * HALF, MEM_RESERVE, PAGE_NOACCESS) };
        assert!(!address.is_null(), "{}", std::io::Error::last_os_error());
        let pages = Reservation(address);
        let start = unsafe { VirtualAlloc(pages.0, HALF, MEM_COMMIT, PAGE_READWRITE) };
        assert_eq!(start, pages.0, "{}", std::io::Error::last_os_error());

        let base = sco_kernel::Kernel::new().host_table();
        assert_eq!(size_of_val(base) as u32, HOST_BASE_SIZE);
        // SAFETY: the real 120-byte table fits, aligned, at the end of committed storage.
        // The operations view is never formed on this storage.
        let guarded = unsafe {
            let slot = start
                .cast::<u8>()
                .add(HALF - size_of_val(base))
                .cast::<HostApi>();
            slot.write(*base);
            slot.cast_const()
        };
        // The base must work here: null or missing base slots cannot explain the refusal.
        unsafe { negotiate(&valid_desc(), "consumer", 0, &OFFER, guarded) }.unwrap();
        let desc = ExtensionDesc {
            required_host_size: HOST_OPS_SIZE,
            ..valid_desc()
        };
        let failure = unsafe { negotiate(&desc, "consumer", 0, &OFFER, guarded) }.unwrap_err();
        assert_eq!(
            (failure.stage, failure.result),
            ("query", VERSION_INCOMPATIBLE)
        );
    }
}
