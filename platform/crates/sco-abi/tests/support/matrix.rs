// SPDX-License-Identifier: GPL-3.0-only
//! Independent ABI 2.0 expectation matrix. It does not use the header generator's declarations
//! or type printer. Rust measures its actual types; C and C++ compare theirs to those results.
use core::ffi::c_void;
use core::fmt::Write;
use core::mem::offset_of;
use sco_abi::*;
use sco_contracts as contract;

pub fn checks() -> String {
    let mut out = String::from(
        r#"/* SPDX-License-Identifier: GPL-3.0-only */
#ifdef __cplusplus
#include <type_traits>
#define REQUIRE(e) static_assert((e), #e)
#define ALIGNOF(t) alignof(t)
#define FIELD_TYPE(r,f,t) static_assert(std::is_same<decltype(((r *)nullptr)->f), t>::value, #r "." #f " type")
#define SAME(a,b) static_assert(std::is_same<a, b>::value, #a " type")
#define FN_TYPE(f,t) static_assert(std::is_same<decltype(&f), t>::value, #f " signature")
#define UNSIGNED(v) static_assert(std::is_unsigned<decltype(v)>::value, #v " signed")
#else
#define REQUIRE(e) _Static_assert((e), #e)
#define ALIGNOF(t) _Alignof(t)
#define FIELD_TYPE(r,f,t) _Static_assert(_Generic(((r *)0)->f, t:1, default:0), #r "." #f " type")
#define SAME(a,b) _Static_assert(_Generic((a)0, b:1, default:0), #a " type")
#define FN_TYPE(f,t) _Static_assert(_Generic((&f), t:1, default:0), #f " signature")
#define UNSIGNED(v) _Static_assert(_Generic((v), unsigned int:1, default:0), #v " binding")
#endif
#if defined(_WIN32)
#define EXPECTED_CALL __cdecl
#else
#define EXPECTED_CALL
#endif
SAME(sco_result, uint32_t);
SAME(sco_handle, uint64_t);
"#,
    );
    let _: contract::ResultCode = u32::MAX;
    let _: contract::Handle = u64::MAX;
    macro_rules! record {
        ($r:ident, $c:ident, $size:literal, $align:literal; $($f:ident @ $offset:literal: $ty:ty => $ct:literal),+ $(,)?) => {{
            let c = stringify!($c);
            let size = size_of::<$r>();
            let align = align_of::<$r>();
            assert_eq!((size, align), ($size, $align), "{c} release layout");
            writeln!(out, "REQUIRE(sizeof({c}) == {size});\nREQUIRE(ALIGNOF({c}) == {align});").unwrap();
            $(let _: fn(&$r) -> &$ty = |r| &r.$f;
              let offset = offset_of!($r, $f);
              let f = stringify!($f);
              assert_eq!(offset, $offset, "{c}.{f} release offset");
              writeln!(out, "REQUIRE(offsetof({c}, {f}) == {offset});\nFIELD_TYPE({c}, {f}, {});", $ct).unwrap();)+
        }};
    }
    record!(Bytes, sco_bytes, 16, 8;
        ptr @ 0: *const u8 => "const uint8_t *", len @ 8: u32 => "uint32_t", reserved @ 12: u32 => "uint32_t");
    record!(Out, sco_out, 24, 8;
        size @ 0: u32 => "uint32_t", capacity @ 4: u32 => "uint32_t", ptr @ 8: *mut u8 => "uint8_t *",
        len @ 16: u32 => "uint32_t", reserved @ 20: u32 => "uint32_t");
    record!(AbiOffer, sco_abi_offer, 8, 4;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", max_minor @ 6: u16 => "uint16_t");
    record!(ExtensionDesc, sco_extension_desc, 64, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", max_minor @ 6: u16 => "uint16_t",
        min_minor @ 8: u16 => "uint16_t", reserved16 @ 10: u16 => "uint16_t", required_host_size @ 12: u32 => "uint32_t",
        id @ 16: Bytes => "sco_bytes", initialise @ 32: Option<InitialiseFn> => "sco_initialise_fn",
        activate @ 40: Option<PhaseFn> => "sco_phase_fn", deactivate @ 48: Option<PhaseFn> => "sco_phase_fn",
        retire @ 56: Option<PhaseFn> => "sco_phase_fn");
    record!(InterfaceRequest, sco_interface_request, 24, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", min_minor @ 6: u16 => "uint16_t", id @ 8: Bytes => "sco_bytes");
    record!(LeaseInfo, sco_lease_info, 16, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", minor @ 6: u16 => "uint16_t", lease @ 8: u64 => "sco_handle");
    record!(Diagnostic, sco_diagnostic, 8, 4; size @ 0: u32 => "uint32_t", code @ 4: u32 => "sco_result");
    record!(ProviderMethod, sco_provider_method, 20, 4;
        size @ 0: u32 => "uint32_t", context @ 4: u32 => "uint32_t", since_minor @ 8: u16 => "uint16_t",
        reserved @ 10: u16 => "uint16_t", request_min_size @ 12: u32 => "uint32_t", response_min_size @ 16: u32 => "uint32_t");
    record!(ProviderDesc, sco_provider_desc, 64, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", minor @ 6: u16 => "uint16_t", id @ 8: Bytes => "sco_bytes",
        methods @ 24: *const ProviderMethod => "const sco_provider_method *", method_count @ 32: u32 => "uint32_t",
        method_stride @ 36: u32 => "uint32_t", ctx @ 40: *mut c_void => "void *", invoke @ 48: Option<InvokeFn> => "sco_invoke_fn",
        drop_resource @ 56: Option<DropResourceFn> => "sco_drop_resource_fn");
    record!(Event, sco_event, 40, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", minor @ 6: u16 => "uint16_t", id @ 8: Bytes => "sco_bytes", payload @ 24: Bytes => "sco_bytes");
    record!(SubscriptionDesc, sco_subscription_desc, 40, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", min_minor @ 6: u16 => "uint16_t", id @ 8: Bytes => "sco_bytes",
        ctx @ 24: *mut c_void => "void *", callback @ 32: Option<EventFn> => "sco_event_fn");
    record!(OperationDesc, sco_operation_desc, 40, 8;
        size @ 0: u32 => "uint32_t", output_capacity @ 4: u32 => "uint32_t", request @ 8: Bytes => "sco_bytes",
        ctx @ 24: *mut c_void => "void *", run @ 32: Option<OperationFn> => "sco_operation_fn");
    record!(OperationStatus, sco_operation_status, 16, 4;
        size @ 0: u32 => "uint32_t", state @ 4: u32 => "uint32_t", result @ 8: u32 => "sco_result", reserved @ 12: u32 => "uint32_t");
    record!(HostApi, sco_host_api, 120, 8;
        size @ 0: u32 => "uint32_t", major @ 4: u16 => "uint16_t", minor @ 6: u16 => "uint16_t",
        host_version @ 8: Option<HostVersionFn> => "sco_host_version_fn", report @ 16: Option<ReportFn> => "sco_report_fn",
        diagnostic_read @ 24: Option<DiagnosticReadFn> => "sco_diagnostic_read_fn", interface_acquire @ 32: Option<InterfaceAcquireFn> => "sco_interface_acquire_fn",
        interface_release @ 40: Option<InterfaceReleaseFn> => "sco_interface_release_fn", interface_call @ 48: Option<InterfaceCallFn> => "sco_interface_call_fn",
        interface_publish @ 56: Option<InterfacePublishFn> => "sco_interface_publish_fn", interface_withdraw @ 64: Option<InterfaceWithdrawFn> => "sco_interface_withdraw_fn",
        resource_create @ 72: Option<ResourceCreateFn> => "sco_resource_create_fn", resource_get @ 80: Option<ResourceGetFn> => "sco_resource_get_fn",
        resource_close @ 88: Option<ResourceCloseFn> => "sco_resource_close_fn", event_subscribe @ 96: Option<EventSubscribeFn> => "sco_event_subscribe_fn",
        event_unsubscribe @ 104: Option<EventUnsubscribeFn> => "sco_event_unsubscribe_fn", event_emit @ 112: Option<EventEmitFn> => "sco_event_emit_fn");
    record!(HostApiOps, sco_host_api_ops, 152, 8;
        base @ 0: HostApi => "sco_host_api",
        operation_submit @ 120: Option<OperationSubmitFn> => "sco_operation_submit_fn", operation_poll @ 128: Option<OperationPollFn> => "sco_operation_poll_fn",
        operation_cancel @ 136: Option<OperationCancelFn> => "sco_operation_cancel_fn", operation_release @ 144: Option<OperationReleaseFn> => "sco_operation_release_fn");
    record!(KvKey, sco_kv_key, 24, 8;
        size @ 0: u32 => "uint32_t", reserved @ 4: u32 => "uint32_t", key @ 8: Bytes => "sco_bytes");
    record!(KvEntry, sco_kv_entry, 40, 8;
        size @ 0: u32 => "uint32_t", reserved @ 4: u32 => "uint32_t", key @ 8: Bytes => "sco_bytes", value @ 24: Bytes => "sco_bytes");
    record!(InventoryOpenRequest, sco_inventory_open_request, 24, 8;
        size @ 0: u32 => "uint32_t", reserved @ 4: u32 => "uint32_t", key @ 8: Bytes => "sco_bytes");
    record!(InventoryContainer, sco_inventory_container, 16, 8;
        size @ 0: u32 => "uint32_t", reserved @ 4: u32 => "uint32_t", container @ 8: u64 => "sco_handle");
    record!(InventoryCountResult, sco_inventory_count_result, 8, 4;
        size @ 0: u32 => "uint32_t", count @ 4: u32 => "uint32_t");
    record!(InventoryIndex, sco_inventory_index, 16, 8;
        size @ 0: u32 => "uint32_t", index @ 4: u32 => "uint32_t", container @ 8: u64 => "sco_handle");

    macro_rules! signature {
        ($r:ident, $c:ident, ($($rt:ty),+), $ct:literal) => {{
            // Identity (not a coercion) checks the ABI, safety, and all pointer levels.
            type Expected = unsafe extern "C" fn($($rt),+) -> u32;
            let _: fn(&$r) -> &Expected = |f| f;
            let c = stringify!($c);
            writeln!(out, "typedef uint32_t (EXPECTED_CALL *expected_{c})({});\nSAME({c}, expected_{c});", $ct).unwrap();
        }};
    }
    signature!(
        QueryFn,
        sco_extension_query_fn,
        (*const AbiOffer, *mut *const ExtensionDesc),
        "const sco_abi_offer *, const sco_extension_desc **"
    );
    signature!(
        InitialiseFn,
        sco_initialise_fn,
        (*const HostApi, u64, *mut *mut c_void),
        "const sco_host_api *, uint64_t, void **"
    );
    signature!(
        PhaseFn,
        sco_phase_fn,
        (u64, *mut c_void),
        "uint64_t, void *"
    );
    signature!(
        InvokeFn,
        sco_invoke_fn,
        (u64, *mut c_void, u64, u32, *const c_void, *mut c_void),
        "uint64_t, void *, uint64_t, uint32_t, const void *, void *"
    );
    signature!(
        DropResourceFn,
        sco_drop_resource_fn,
        (u64, *mut c_void, u64, u32, u64),
        "uint64_t, void *, uint64_t, uint32_t, uint64_t"
    );
    signature!(
        EventFn,
        sco_event_fn,
        (u64, *mut c_void, u64, *const Event),
        "uint64_t, void *, uint64_t, const sco_event *"
    );
    signature!(
        OperationFn,
        sco_operation_fn,
        (u64, *mut c_void, u64, *const Bytes, *mut Out),
        "uint64_t, void *, uint64_t, const sco_bytes *, sco_out *"
    );
    signature!(
        HostVersionFn,
        sco_host_version_fn,
        (u64, *mut Out),
        "uint64_t, sco_out *"
    );
    signature!(
        ReportFn,
        sco_report_fn,
        (u64, u32, *const Bytes),
        "uint64_t, uint32_t, const sco_bytes *"
    );
    signature!(
        DiagnosticReadFn,
        sco_diagnostic_read_fn,
        (u64, *mut Diagnostic, *mut Out),
        "uint64_t, sco_diagnostic *, sco_out *"
    );
    signature!(
        InterfaceAcquireFn,
        sco_interface_acquire_fn,
        (u64, *const InterfaceRequest, *mut LeaseInfo),
        "uint64_t, const sco_interface_request *, sco_lease_info *"
    );
    signature!(
        InterfaceReleaseFn,
        sco_interface_release_fn,
        (u64, u64),
        "uint64_t, uint64_t"
    );
    signature!(
        InterfaceCallFn,
        sco_interface_call_fn,
        (u64, u64, u32, *const c_void, *mut c_void),
        "uint64_t, uint64_t, uint32_t, const void *, void *"
    );
    signature!(
        InterfacePublishFn,
        sco_interface_publish_fn,
        (u64, *const ProviderDesc, *mut u64),
        "uint64_t, const sco_provider_desc *, uint64_t *"
    );
    signature!(
        InterfaceWithdrawFn,
        sco_interface_withdraw_fn,
        (u64, u64),
        "uint64_t, uint64_t"
    );
    signature!(
        ResourceCreateFn,
        sco_resource_create_fn,
        (u64, u32, u64, *mut u64),
        "uint64_t, uint32_t, uint64_t, uint64_t *"
    );
    signature!(
        ResourceGetFn,
        sco_resource_get_fn,
        (u64, u32, u64, *mut u64),
        "uint64_t, uint32_t, uint64_t, uint64_t *"
    );
    signature!(
        ResourceCloseFn,
        sco_resource_close_fn,
        (u64, u32, u64),
        "uint64_t, uint32_t, uint64_t"
    );
    signature!(
        EventSubscribeFn,
        sco_event_subscribe_fn,
        (u64, *const SubscriptionDesc, *mut u64),
        "uint64_t, const sco_subscription_desc *, uint64_t *"
    );
    signature!(
        EventUnsubscribeFn,
        sco_event_unsubscribe_fn,
        (u64, u64),
        "uint64_t, uint64_t"
    );
    signature!(
        EventEmitFn,
        sco_event_emit_fn,
        (u64, *const Event),
        "uint64_t, const sco_event *"
    );
    signature!(
        OperationSubmitFn,
        sco_operation_submit_fn,
        (u64, *const OperationDesc, *mut u64),
        "uint64_t, const sco_operation_desc *, uint64_t *"
    );
    signature!(
        OperationPollFn,
        sco_operation_poll_fn,
        (u64, u64, *mut OperationStatus, *mut Out),
        "uint64_t, uint64_t, sco_operation_status *, sco_out *"
    );
    signature!(
        OperationCancelFn,
        sco_operation_cancel_fn,
        (u64, u64),
        "uint64_t, uint64_t"
    );
    signature!(
        OperationReleaseFn,
        sco_operation_release_fn,
        (u64, u64),
        "uint64_t, uint64_t"
    );

    out.push_str("FN_TYPE(sco_extension_query, expected_sco_extension_query_fn);\n");
    out.push_str("typedef sco_result (*expected_sco_contract_call)(const sco_host_api *, sco_handle, sco_handle, uint32_t, const void *, void *);\nFN_TYPE(sco_contract_call, expected_sco_contract_call);\n");
    // A void pointer would accept all our call sites but would lose the kit's type checking.
    for (symbol, lease, args) in [
        (
            "sco_kv_get",
            "sco_kv_lease",
            "const sco_kv_key *, sco_out *",
        ),
        ("sco_kv_set", "sco_kv_lease", "const sco_kv_entry *"),
        ("sco_kv_delete", "sco_kv_lease", "const sco_kv_key *"),
        (
            "sco_inventory_open",
            "sco_inventory_lease",
            "const sco_inventory_open_request *, sco_inventory_container *",
        ),
        (
            "sco_inventory_count",
            "sco_inventory_lease",
            "const sco_inventory_container *, sco_inventory_count_result *",
        ),
        (
            "sco_inventory_read",
            "sco_inventory_lease",
            "const sco_inventory_index *, sco_out *",
        ),
        (
            "sco_inventory_close",
            "sco_inventory_lease",
            "const sco_inventory_container *",
        ),
    ] {
        writeln!(out, "typedef sco_result (*expected_{symbol})(const sco_host_api *, sco_owner_token, {lease}, {args});\nFN_TYPE({symbol}, expected_{symbol});").unwrap();
    }

    macro_rules! constant {
        ($c:ident, $r:expr, $value:literal) => {{
            let c = stringify!($c);
            assert_eq!($r, $value, "{c} release constant");
            writeln!(out, "REQUIRE({c} == {}u); UNSIGNED({c});", $r).unwrap();
        }};
    }
    constant!(SCO_ABI2_MAJOR, ABI_MAJOR, 2);
    constant!(SCO_ABI2_MINOR, ABI_MINOR, 0);
    constant!(SCO_ABI2_HOST_BASE_SIZE, HOST_BASE_SIZE, 120);
    constant!(SCO_ABI2_HOST_OPS_SIZE, HOST_OPS_SIZE, 152);
    constant!(SCO_ABI2_MAX_DIAGNOSTIC_BYTES, MAX_DIAGNOSTIC_BYTES, 4096);
    constant!(SCO_REPORT_INFO, REPORT_INFO, 0);
    constant!(SCO_REPORT_WARN, REPORT_WARN, 1);
    constant!(SCO_REPORT_ERROR, REPORT_ERROR, 2);
    constant!(SCO_REPORT_STATUS, REPORT_STATUS, 3);
    constant!(SCO_REPORT_DEGRADED, REPORT_DEGRADED, 4);
    constant!(SCO_REPORT_FAILURE_TEXT, REPORT_FAILURE_TEXT, 5);
    constant!(SCO_OP_QUEUED, OP_QUEUED, 0);
    constant!(SCO_OP_RUNNING, OP_RUNNING, 1);
    constant!(SCO_OP_COMPLETED, OP_COMPLETED, 2);
    constant!(SCO_OP_CANCELLED, OP_CANCELLED, 3);
    constant!(SCO_OK, contract::OK, 0);
    constant!(SCO_CAPABILITY_MISSING, contract::CAPABILITY_MISSING, 1);
    constant!(SCO_VERSION_INCOMPATIBLE, contract::VERSION_INCOMPATIBLE, 2);
    constant!(SCO_RETIRED, contract::RETIRED, 3);
    constant!(SCO_EXTENSION_FAILED, contract::EXTENSION_FAILED, 4);
    constant!(SCO_BAD_ARGUMENT, contract::BAD_ARGUMENT, 5);
    constant!(SCO_NOT_FOUND, contract::NOT_FOUND, 6);
    constant!(SCO_PERMISSION_DENIED, contract::PERMISSION_DENIED, 7);
    constant!(SCO_WRONG_CONTEXT, contract::WRONG_CONTEXT, 8);
    constant!(SCO_BUFFER_TOO_SMALL, contract::BUFFER_TOO_SMALL, 9);
    constant!(SCO_LIMIT_EXCEEDED, contract::LIMIT_EXCEEDED, 10);
    constant!(SCO_BUSY, contract::BUSY, 11);
    constant!(SCO_CANCELLED, contract::CANCELLED, 12);
    constant!(SCO_CLOSED, contract::CLOSED, 13);
    constant!(SCO_FAILED, contract::FAILED, 14);
    constant!(SCO_CONTEXT_ANY, contract::CONTEXT_ANY, 0);
    constant!(SCO_CONTEXT_HOST, contract::CONTEXT_HOST, 1);
    constant!(
        SCO_RUNTIME_READY_MAJOR,
        contract::runtime_event::READY.version.parts().0,
        1
    );
    constant!(
        SCO_RUNTIME_READY_MINOR,
        contract::runtime_event::READY.version.parts().1,
        0
    );
    constant!(
        SCO_RUNTIME_READY_PAYLOAD_SIZE,
        contract::runtime_event::READY.payload.width(),
        0
    );
    constant!(
        SCO_RUNTIME_TICK_MAJOR,
        contract::runtime_event::TICK.version.parts().0,
        1
    );
    constant!(
        SCO_RUNTIME_TICK_MINOR,
        contract::runtime_event::TICK.version.parts().1,
        0
    );
    constant!(
        SCO_RUNTIME_TICK_PAYLOAD_SIZE,
        contract::runtime_event::TICK.payload.width(),
        8
    );
    constant!(
        SCO_RUNTIME_STOPPING_MAJOR,
        contract::runtime_event::STOPPING.version.parts().0,
        1
    );
    constant!(
        SCO_RUNTIME_STOPPING_MINOR,
        contract::runtime_event::STOPPING.version.parts().1,
        0
    );
    constant!(
        SCO_RUNTIME_STOPPING_PAYLOAD_SIZE,
        contract::runtime_event::STOPPING.payload.width(),
        0
    );
    out
}
