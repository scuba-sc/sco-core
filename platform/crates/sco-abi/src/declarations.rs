// SPDX-License-Identifier: GPL-3.0-only
// Single declaration source. Each field/argument encloses its ordinary Rust type in () so the
// C projection can distinguish pointer levels, pointee constness, semantic aliases and slots.
macro_rules! host_record {
    ($emit:ident) => {
        $emit!(HostApi, sco_host_api {
            size(u32), major(u16), minor(u16),
            host_version(Option<HostVersionFn>), report(Option<ReportFn>), diagnostic_read(Option<DiagnosticReadFn>),
            interface_acquire(Option<InterfaceAcquireFn>), interface_release(Option<InterfaceReleaseFn>),
            interface_call(Option<InterfaceCallFn>), interface_publish(Option<InterfacePublishFn>),
            interface_withdraw(Option<InterfaceWithdrawFn>), resource_create(Option<ResourceCreateFn>),
            resource_get(Option<ResourceGetFn>), resource_close(Option<ResourceCloseFn>),
            event_subscribe(Option<EventSubscribeFn>), event_unsubscribe(Option<EventUnsubscribeFn>), event_emit(Option<EventEmitFn>)
        });
    };
}

macro_rules! ops_record {
    ($emit:ident) => {
        $emit!(HostApiOps, sco_host_api_ops {
            base(HostApi), operation_submit(Option<OperationSubmitFn>), operation_poll(Option<OperationPollFn>),
            operation_cancel(Option<OperationCancelFn>), operation_release(Option<OperationReleaseFn>)
        });
    };
}

macro_rules! abi_records {
    ($emit:ident) => {
        $emit!(Bytes, sco_bytes { ptr(*const u8), len(u32), reserved(u32) });
        $emit!(Out, sco_out { size(u32), capacity(u32), ptr(*mut u8), len(u32), reserved(u32) });
        $emit!(AbiOffer, sco_abi_offer { size(u32), major(u16), max_minor(u16) });
        $emit!(ExtensionDesc, sco_extension_desc {
            size(u32), major(u16), max_minor(u16), min_minor(u16), reserved16(u16),
            required_host_size(u32), id(Bytes), initialise(Option<InitialiseFn>),
            activate(Option<PhaseFn>), deactivate(Option<PhaseFn>), retire(Option<PhaseFn>)
        });
        $emit!(InterfaceRequest, sco_interface_request { size(u32), major(u16), min_minor(u16), id(Bytes) });
        $emit!(LeaseInfo, sco_lease_info { size(u32), major(u16), minor(u16), lease(Handle) });
        $emit!(Diagnostic, sco_diagnostic { size(u32), code(ResultCode) });
        $emit!(ProviderMethod, sco_provider_method {
            size(u32), context(u32), since_minor(u16), reserved(u16), request_min_size(u32), response_min_size(u32)
        });
        $emit!(ProviderDesc, sco_provider_desc {
            size(u32), major(u16), minor(u16), id(Bytes), methods(*const ProviderMethod),
            method_count(u32), method_stride(u32), ctx(*mut c_void), invoke(Option<InvokeFn>), drop_resource(Option<DropResourceFn>)
        });
        $emit!(Event, sco_event { size(u32), major(u16), minor(u16), id(Bytes), payload(Bytes) });
        $emit!(SubscriptionDesc, sco_subscription_desc {
            size(u32), major(u16), min_minor(u16), id(Bytes), ctx(*mut c_void), callback(Option<EventFn>)
        });
        $emit!(OperationDesc, sco_operation_desc { size(u32), output_capacity(u32), request(Bytes), ctx(*mut c_void), run(Option<OperationFn>) });
        $emit!(OperationStatus, sco_operation_status { size(u32), state(u32), result(ResultCode), reserved(u32) });
        host_record!($emit);
        ops_record!($emit);
        $emit!(KvKey, sco_kv_key { size(u32), reserved(u32), key(Bytes) });
        $emit!(KvEntry, sco_kv_entry { size(u32), reserved(u32), key(Bytes), value(Bytes) });
        $emit!(InventoryOpenRequest, sco_inventory_open_request { size(u32), reserved(u32), key(Bytes) });
        $emit!(InventoryContainer, sco_inventory_container { size(u32), reserved(u32), container(Handle) });
        $emit!(InventoryCountResult, sco_inventory_count_result { size(u32), count(u32) });
        $emit!(InventoryIndex, sco_inventory_index { size(u32), index(u32), container(Handle) });
    };
}

macro_rules! abi_functions {
    ($emit:ident) => {
        $emit!(QueryFn, sco_extension_query_fn(offer(*const AbiOffer), out_desc(*mut *const ExtensionDesc)) => sco_extension_query);
        $emit!(InitialiseFn, sco_initialise_fn(host(*const HostApi), owner(Handle), out_state(*mut *mut c_void)));
        $emit!(PhaseFn, sco_phase_fn(owner(Handle), state(*mut c_void)));
        $emit!(InvokeFn, sco_invoke_fn(provider(Handle), ctx(*mut c_void), consumer(Handle), ordinal(u32), request(*const c_void), response(*mut c_void)));
        $emit!(DropResourceFn, sco_drop_resource_fn(provider(Handle), ctx(*mut c_void), consumer(Handle), resource_type(u32), cookie(u64)));
        $emit!(EventFn, sco_event_fn(owner(Handle), ctx(*mut c_void), subscription(Handle), event(*const Event)));
        $emit!(OperationFn, sco_operation_fn(owner(Handle), ctx(*mut c_void), operation(Handle), request(*const Bytes), output(*mut Out)));

        $emit!(HostVersionFn, sco_host_version_fn(owner(Handle), out(*mut Out)));
        $emit!(ReportFn, sco_report_fn(owner(Handle), kind(u32), text(*const Bytes)));
        $emit!(DiagnosticReadFn, sco_diagnostic_read_fn(owner(Handle), out(*mut Diagnostic), text(*mut Out)));
        $emit!(InterfaceAcquireFn, sco_interface_acquire_fn(owner(Handle), request(*const InterfaceRequest), out(*mut LeaseInfo)));
        $emit!(InterfaceReleaseFn, sco_interface_release_fn(owner(Handle), lease(Handle)));
        $emit!(InterfaceCallFn, sco_interface_call_fn(owner(Handle), lease(Handle), ordinal(u32), request(*const c_void), response(*mut c_void)));
        $emit!(InterfacePublishFn, sco_interface_publish_fn(owner(Handle), desc(*const ProviderDesc), out(*mut Handle)));
        $emit!(InterfaceWithdrawFn, sco_interface_withdraw_fn(owner(Handle), publication(Handle)));
        $emit!(ResourceCreateFn, sco_resource_create_fn(owner(Handle), resource_type(u32), cookie(u64), out(*mut Handle)));
        $emit!(ResourceGetFn, sco_resource_get_fn(owner(Handle), resource_type(u32), resource(Handle), out_cookie(*mut u64)));
        $emit!(ResourceCloseFn, sco_resource_close_fn(owner(Handle), resource_type(u32), resource(Handle)));
        $emit!(EventSubscribeFn, sco_event_subscribe_fn(owner(Handle), desc(*const SubscriptionDesc), out(*mut Handle)));
        $emit!(EventUnsubscribeFn, sco_event_unsubscribe_fn(owner(Handle), subscription(Handle)));
        $emit!(EventEmitFn, sco_event_emit_fn(owner(Handle), event(*const Event)));
        $emit!(OperationSubmitFn, sco_operation_submit_fn(owner(Handle), desc(*const OperationDesc), out(*mut Handle)));
        $emit!(OperationPollFn, sco_operation_poll_fn(owner(Handle), op(Handle), out(*mut OperationStatus), payload(*mut Out)));
        $emit!(OperationCancelFn, sco_operation_cancel_fn(owner(Handle), op(Handle)));
        $emit!(OperationReleaseFn, sco_operation_release_fn(owner(Handle), op(Handle)));
    };
}

macro_rules! abi_constants {
    ($emit:ident) => {
        $emit!(ABI_MAJOR, SCO_ABI2_MAJOR, u16, 2);
        $emit!(ABI_MINOR, SCO_ABI2_MINOR, u16, 0);
        $emit!(HOST_BASE_SIZE, SCO_ABI2_HOST_BASE_SIZE, u32, 120);
        $emit!(HOST_OPS_SIZE, SCO_ABI2_HOST_OPS_SIZE, u32, 152);
        $emit!(REPORT_INFO, SCO_REPORT_INFO, u32, 0);
        $emit!(REPORT_WARN, SCO_REPORT_WARN, u32, 1);
        $emit!(REPORT_ERROR, SCO_REPORT_ERROR, u32, 2);
        $emit!(REPORT_STATUS, SCO_REPORT_STATUS, u32, 3);
        $emit!(REPORT_DEGRADED, SCO_REPORT_DEGRADED, u32, 4);
        $emit!(REPORT_FAILURE_TEXT, SCO_REPORT_FAILURE_TEXT, u32, 5);
        $emit!(OP_QUEUED, SCO_OP_QUEUED, u32, 0);
        $emit!(OP_RUNNING, SCO_OP_RUNNING, u32, 1);
        $emit!(OP_COMPLETED, SCO_OP_COMPLETED, u32, 2);
        $emit!(OP_CANCELLED, SCO_OP_CANCELLED, u32, 3);
    };
}
