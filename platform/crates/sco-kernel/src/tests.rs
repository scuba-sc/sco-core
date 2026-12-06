// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::ptr::{null, null_mut};
use std::sync::{
    atomic::{AtomicU32, AtomicU64, Ordering::SeqCst},
    mpsc, Mutex,
};
use std::time::Duration;

#[repr(C)]
struct Token {
    size: u32,
    reserved: u32,
    handle: Handle,
}
impl Token {
    fn new(handle: Handle) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            reserved: 0,
            handle,
        }
    }
}
const fn method(id: &'static str, req: u32, res: u32) -> Method {
    Method {
        id,
        context: CONTEXT_ANY,
        stopping_safe: false,
        since_minor: 0,
        request_min_size: req,
        response_min_size: res,
        results: &[OK, RETIRED, BUSY, FAILED, LIMIT_EXCEEDED, EXTENSION_FAILED],
    }
}
static CONTRACT: Contract = Contract {
    id: "test.ledger",
    major: 1,
    minor: 0,
    resource_limits: &[],
    methods: &[
        method("open", 0, 16),
        method("hold", 16, 0),
        method("close", 16, 0),
        method("failed-open", 0, 0),
        method("reenter", 0, 0),
        method("pin-limit", 0, 0),
    ],
};
struct Probe {
    entered: AtomicU32,
    disposed: AtomicU32,
    barriers: Option<(mpsc::SyncSender<()>, Mutex<mpsc::Receiver<()>>)>,
    disposal: ResultCode,
    own_lease: AtomicU64,
    late_create: AtomicU32,
}
impl Probe {
    fn new() -> Self {
        Self {
            entered: AtomicU32::new(0),
            disposed: AtomicU32::new(0),
            barriers: None,
            disposal: OK,
            own_lease: AtomicU64::new(0),
            late_create: AtomicU32::new(FAILED),
        }
    }
}
unsafe extern "C" fn invoke(
    provider: Handle,
    ctx: *mut c_void,
    _: Handle,
    ordinal: u32,
    req: *const c_void,
    res: *mut c_void,
) -> ResultCode {
    let probe = unsafe { &*ctx.cast::<Probe>() };
    probe.entered.fetch_add(1, SeqCst);
    let host = &ffi::TABLE;
    match ordinal {
        0 => unsafe {
            host.resource_create.unwrap()(provider, 1, 41, &raw mut (*res.cast::<Token>()).handle)
        },
        1 => {
            let mut cookie = 0;
            let got = unsafe {
                host.resource_get.unwrap()(provider, 1, (*req.cast::<Token>()).handle, &mut cookie)
            };
            if got != OK {
                return got;
            }
            if let Some((entered, release)) = &probe.barriers {
                if entered.send(()).is_err()
                    || release
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .is_err()
                {
                    return FAILED;
                }
                let mut child = 0;
                let code = unsafe { host.resource_create.unwrap()(provider, 1, 41, &mut child) };
                probe.late_create.store(code, SeqCst);
            }
            if cookie == 41 {
                OK
            } else {
                FAILED
            }
        }
        2 => unsafe { host.resource_close.unwrap()(provider, 1, (*req.cast::<Token>()).handle) },
        3 => {
            let mut h = 0;
            let code = unsafe { host.resource_create.unwrap()(provider, 1, 41, &mut h) };
            if code == OK {
                FAILED
            } else {
                code
            }
        }
        4 => unsafe {
            host.interface_call.unwrap()(
                provider,
                probe.own_lease.load(SeqCst),
                4,
                null(),
                null_mut(),
            )
        },
        5 => {
            for _ in 0..9 {
                let mut child = 0;
                let code = unsafe { host.resource_create.unwrap()(provider, 1, 41, &mut child) };
                if code != OK {
                    return code;
                }
                let mut cookie = 0;
                let code = unsafe { host.resource_get.unwrap()(provider, 1, child, &mut cookie) };
                if code != OK || cookie != 41 {
                    return FAILED;
                }
            }
            OK
        }
        _ => BAD_ARGUMENT,
    }
}
unsafe extern "C" fn dispose(
    _: Handle,
    ctx: *mut c_void,
    _: Handle,
    ty: u32,
    cookie: u64,
) -> ResultCode {
    let probe = unsafe { &*ctx.cast::<Probe>() };
    probe.disposed.fetch_add(1, SeqCst);
    if ty == 1 && cookie == 41 {
        probe.disposal
    } else {
        BAD_ARGUMENT
    }
}
fn start(k: &Kernel, owner: Handle) {
    k.begin_activation(owner).unwrap();
    k.commit(owner).unwrap();
}
fn retire(k: &Kernel, owner: Handle) {
    k.begin_shutdown(owner).unwrap();
    k.begin_retire(owner).unwrap();
    k.finish_retire(owner).unwrap();
}
fn publish(k: &Kernel, provider: Handle, probe: &Probe) -> Handle {
    publish_contract(k, provider, probe, &CONTRACT, invoke)
}
fn publish_contract(
    k: &Kernel,
    provider: Handle,
    probe: &Probe,
    contract: &Contract,
    invoke: abi::InvokeFn,
) -> Handle {
    let rows: Vec<_> = contract
        .methods
        .iter()
        .map(abi::ProviderMethod::from_method)
        .collect();
    let d = abi::ProviderDesc {
        size: size_of::<abi::ProviderDesc>() as u32,
        major: contract.major,
        minor: contract.minor,
        id: abi::Bytes::new(contract.id.as_bytes()),
        method_count: rows.len() as u32,
        method_stride: size_of::<abi::ProviderMethod>() as u32,
        methods: rows.as_ptr(),
        ctx: std::ptr::from_ref(probe).cast_mut().cast(),
        invoke: Some(invoke),
        drop_resource: Some(dispose),
    };
    let mut p = 0;
    assert_eq!(
        unsafe { k.host_table().interface_publish.unwrap()(provider, &d, &mut p) },
        OK
    );
    p
}
fn setup(k: &Kernel, probe: &Probe) -> (Handle, Handle, Handle, Handle) {
    k.register_contract(&CONTRACT).unwrap();
    let provider = k
        .create_owner("provider", &[CONTRACT.id], &[(CONTRACT.id, 1)])
        .unwrap();
    let p = publish(k, provider, probe);
    assert_eq!(k.check_binding(CONTRACT.id, 1, 0), Err(CAPABILITY_MISSING));
    start(k, provider);
    let client = k.create_owner("consumer", &[CONTRACT.id], &[]).unwrap();
    let (l, _) = k.acquire(client, CONTRACT.id, 1, 0).unwrap();
    start(k, client);
    (provider, p, client, l)
}
fn call(
    owner: Handle,
    lease: Handle,
    n: u32,
    request: Option<&Token>,
    response: Option<&mut Token>,
) -> ResultCode {
    unsafe {
        ffi::TABLE.interface_call.unwrap()(
            owner,
            lease,
            n,
            request.map_or(null(), |x| std::ptr::from_ref(x).cast()),
            response.map_or(null_mut(), |x| std::ptr::from_mut(x).cast()),
        )
    }
}

#[test]
fn withdrawal_pins_one_admitted_call_but_not_a_late_reader_or_replacement() {
    let k = Kernel::new();
    let mut probe = Probe::new();
    let replacement = Probe::new();
    let (entered, arrived) = mpsc::sync_channel(1);
    let (release, resume) = mpsc::sync_channel(1);
    probe.barriers = Some((entered, Mutex::new(resume)));
    k.turn(|| {
        let (provider, p, consumer, l) = setup(&k, &probe);
        let mut token = Token::new(0);
        assert_eq!(call(consumer, l, 0, None, Some(&mut token)), OK);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| call(consumer, l, 1, Some(&token), None));
            arrived.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(call(consumer, l, 2, Some(&token), None), OK);
            assert_eq!(probe.disposed.load(SeqCst), 0);
            assert_eq!(k.withdraw(provider, p), Err(BUSY));
            assert_eq!(k.check_binding(CONTRACT.id, 1, 0), Err(CLOSED));
            assert_eq!(k.acquire(consumer, CONTRACT.id, 1, 0), Err(CLOSED));
            assert_eq!(k.acquire(consumer, CONTRACT.id, 1, 1), Err(CLOSED));
            let before = probe.entered.load(SeqCst);
            assert_eq!(call(consumer, l, 1, Some(&token), None), RETIRED);
            assert_eq!(probe.entered.load(SeqCst), before);
            assert_eq!(k.usage(consumer).resources, 1);
            assert_eq!(k.usage(consumer).leases, 1);
            release.send(()).unwrap();
            assert_eq!(worker.join().unwrap(), OK);
            assert_eq!(probe.late_create.load(SeqCst), RETIRED);
        });
        assert_eq!(k.withdraw(provider, p), Ok(()));
        assert_eq!(probe.disposed.load(SeqCst), 1);
        assert_eq!(k.usage(consumer).resources, 0);
        assert_eq!(
            k.acquire(consumer, CONTRACT.id, 1, 0),
            Err(CAPABILITY_MISSING)
        );
        assert_eq!(
            k.acquire(consumer, CONTRACT.id, 1, 1),
            Err(CAPABILITY_MISSING)
        );
        publish(&k, provider, &replacement);
        let (other, _) = k.acquire(consumer, CONTRACT.id, 1, 0).unwrap();
        assert_eq!(
            k.acquire(consumer, CONTRACT.id, 1, 1),
            Err(VERSION_INCOMPATIBLE)
        );
        assert_ne!(other, l);
        assert_eq!(call(consumer, l, 0, None, Some(&mut token)), RETIRED);
        assert_eq!(replacement.entered.load(SeqCst), 0);
        assert_eq!(call(consumer, other, 1, Some(&token), None), RETIRED);
        assert_eq!(replacement.entered.load(SeqCst), 1);
        assert_eq!(call(consumer, other, 0, None, Some(&mut token)), OK);
        assert_eq!(replacement.entered.load(SeqCst), 2);
        retire(&k, consumer);
        retire(&k, provider);
    })
    .unwrap();
}

#[test]
fn revoked_grant_and_failed_open_dispose_exactly_once_without_peer_reentry() {
    let k = Kernel::new();
    let probe = Probe::new();
    k.turn(|| {
        let (p, _, c, l) = setup(&k, &probe);
        probe
            .own_lease
            .store(k.acquire(p, CONTRACT.id, 1, 0).unwrap().0, SeqCst);
        assert_eq!(call(c, l, 4, None, None), BUSY);
        assert_eq!(probe.entered.load(SeqCst), 1);
        assert_eq!(call(c, l, 3, None, None), FAILED);
        assert_eq!(probe.disposed.load(SeqCst), 1);
        assert_eq!(k.usage(c).resources, 0);
        let mut token = Token::new(0);
        assert_eq!(call(c, l, 0, None, Some(&mut token)), OK);
        k.set_method_grant(c, CONTRACT.id, 1, false).unwrap();
        let before = probe.entered.load(SeqCst);
        assert_eq!(call(c, l, 1, Some(&token), None), PERMISSION_DENIED);
        assert_eq!(before, probe.entered.load(SeqCst));
        k.revoke(c, CONTRACT.id).unwrap();
        assert_eq!(call(c, l, 1, Some(&token), None), RETIRED);
        assert_eq!(k.acquire(c, CONTRACT.id, 1, 0), Err(PERMISSION_DENIED));
        assert_eq!(probe.disposed.load(SeqCst), 2);
        retire(&k, c);
        retire(&k, p);
    })
    .unwrap();
}

#[test]
fn disposer_failure_retains_both_backings_and_never_retries() {
    let k = Kernel::new();
    let mut probe = Probe::new();
    probe.disposal = FAILED;
    k.turn(|| {
        let (p, _, c, l) = setup(&k, &probe);
        let mut token = Token::new(0);
        assert_eq!(call(c, l, 0, None, Some(&mut token)), OK);
        assert_eq!(call(c, l, 0, None, Some(&mut token)), OK);
        k.begin_shutdown(c).unwrap();
        assert_eq!(k.begin_retire(c), Err(EXTENSION_FAILED));
        assert_eq!(k.begin_retire(c), Err(BUSY));
        k.begin_shutdown(p).unwrap();
        assert_eq!(k.begin_retire(p), Err(BUSY));
        assert_eq!(k.disposed_resources(c), 0);
        assert_eq!(k.usage(c).resources, 2);
        assert_eq!(probe.disposed.load(SeqCst), 1);
        assert_eq!(k.fault_for(p).unwrap().stage, "dispose");
    })
    .unwrap();
}

#[test]
fn successful_invalidation_is_not_reported_as_the_consumers_cleanup_failure() {
    let k = Kernel::new();
    let probe = Probe {
        disposal: FAILED,
        ..Probe::new()
    };
    k.turn(|| {
        let (provider, _, client, lease) = setup(&k, &probe);
        let mut token = Token::new(0);
        assert_eq!(call(client, lease, 0, None, Some(&mut token)), OK);
        assert_eq!(
            unsafe { ffi::TABLE.interface_release.unwrap()(client, lease) },
            OK
        );
        assert_eq!(call(client, lease, 1, Some(&token), None), RETIRED);
        assert!(k.fault_for(client).is_none());
        assert_eq!(k.fault_for(provider).unwrap().stage, "dispose");
        assert_eq!(k.usage(client).resources, 1);
        assert_eq!(k.disposed_resources(client), 0);
    })
    .unwrap();
}

#[test]
fn quota_returns_only_after_reclamation_and_no_two_owners_alias() {
    let k = Kernel::new();
    let probe = Probe::new();
    k.turn(|| {
        let (p, _, c, first) = setup(&k, &probe);
        let other = k.create_owner("other", &[CONTRACT.id], &[]).unwrap();
        start(&k, other);
        assert_eq!(call(other, first, 3, None, None), RETIRED);
        for _ in 1..4096 {
            k.acquire(c, CONTRACT.id, 1, 0).unwrap();
        }
        assert_eq!(k.acquire(c, CONTRACT.id, 1, 0), Err(LIMIT_EXCEEDED));
        k.release_lease(c, first).unwrap();
        let (new, _) = k.acquire(c, CONTRACT.id, 1, 0).unwrap();
        assert_ne!(new, first);
        assert_eq!(call(c, first, 3, None, None), RETIRED);
        retire(&k, other);
        retire(&k, c);
        retire(&k, p);
        let replacement = k.create_owner("consumer", &[], &[]).unwrap();
        assert_ne!(replacement, c);
        assert_eq!(call(c, new, 3, None, None), RETIRED);
    })
    .unwrap();
}

#[test]
fn a_frame_can_pin_eight_distinct_children_including_new_ones() {
    let k = Kernel::new();
    let probe = Probe::new();
    k.turn(|| {
        let (provider, _, client, lease) = setup(&k, &probe);
        assert_eq!(call(client, lease, 5, None, None), LIMIT_EXCEEDED);
        assert_eq!(k.disposed_resources(client), 8);
        assert_eq!(k.usage(client).resources, 0);
        retire(&k, client);
        retire(&k, provider);
    })
    .unwrap();
}

struct Mail {
    seen: Vec<String>,
    unsub: ResultCode,
    reenter: ResultCode,
    k: Kernel,
}
unsafe extern "C" fn event_callback(
    owner: Handle,
    ctx: *mut c_void,
    sub: Handle,
    event: *const abi::Event,
) -> ResultCode {
    let m = unsafe { &mut *ctx.cast::<Mail>() };
    let event = unsafe { &*event };
    let Ok(id) = (unsafe { ffi::text(&event.id, 127) }) else {
        return BAD_ARGUMENT;
    };
    m.seen.push(id.into());
    if id == "sco.runtime.ready" {
        m.unsub = unsafe { ffi::TABLE.event_unsubscribe.unwrap()(owner, sub) };
        m.reenter = m.k.drain().err().unwrap_or(OK);
        let next = abi::Event {
            size: size_of::<abi::Event>() as u32,
            major: 1,
            minor: 0,
            id: abi::Bytes::new(b"test.next"),
            payload: abi::Bytes::new(&[]),
        };
        return unsafe { ffi::TABLE.event_emit.unwrap()(owner, &next) };
    }
    OK
}
#[test]
fn event_snapshot_does_not_reenter_and_unsubscribe_confirms_after_return() {
    let k = Kernel::new();
    let mut mail = Mail {
        seen: Vec::new(),
        unsub: OK,
        reenter: OK,
        k: k.clone(),
    };
    k.turn(|| {
        let owner = k.create_owner("listener", &[], &[]).unwrap();
        k.bind_event(owner, "test.next", 1).unwrap();
        let mut handles = vec![];
        for id in ["sco.runtime.ready", "test.next"] {
            let sub = abi::SubscriptionDesc {
                size: size_of::<abi::SubscriptionDesc>() as u32,
                major: 1,
                min_minor: 0,
                id: abi::Bytes::new(id.as_bytes()),
                ctx: std::ptr::from_mut(&mut mail).cast(),
                callback: Some(event_callback),
            };
            let mut h = 0;
            assert_eq!(
                unsafe { k.host_table().event_subscribe.unwrap()(owner, &sub, &mut h) },
                OK
            );
            handles.push(h);
        }
        start(&k, owner);
        k.emit_host("sco.runtime.ready", &[]).unwrap();
        k.drain().unwrap();
        assert_eq!(mail.seen, ["sco.runtime.ready"]);
        assert_eq!(mail.unsub, BUSY);
        assert_eq!(mail.reenter, BUSY);
        k.unsubscribe(owner, handles[0]).unwrap();
        k.drain().unwrap();
        assert_eq!(mail.seen, ["sco.runtime.ready", "test.next"]);
        k.begin_stopping().unwrap();
        assert_eq!(
            k.emit_host("sco.runtime.tick", &0u64.to_le_bytes()),
            Err(CLOSED)
        );
        k.emit_host("sco.runtime.stopping", &[]).unwrap();
        k.drain().unwrap();
        retire(&k, owner);
    })
    .unwrap();
}

unsafe extern "C" fn inventory_fixture(
    provider: Handle,
    ctx: *mut c_void,
    _: Handle,
    ordinal: u32,
    request: *const c_void,
    response: *mut c_void,
) -> ResultCode {
    let probe = unsafe { &*ctx.cast::<Probe>() };
    probe.entered.fetch_add(1, SeqCst);
    let host = &ffi::TABLE;
    unsafe {
        match ordinal {
            inventory::OPEN => host.resource_create.unwrap()(
                provider,
                1,
                41,
                &raw mut (*response.cast::<abi::InventoryContainer>()).container,
            ),
            inventory::CLOSE => {
                let container = (*request.cast::<abi::InventoryContainer>()).container;
                host.resource_close.unwrap()(provider, 1, container)
            }
            inventory::COUNT | inventory::READ => {
                let container = if ordinal == inventory::COUNT {
                    (*request.cast::<abi::InventoryContainer>()).container
                } else {
                    (*request.cast::<abi::InventoryIndex>()).container
                };
                let mut cookie = 0;
                let code = host.resource_get.unwrap()(provider, 1, container, &mut cookie);
                if code != OK {
                    return code;
                }
                if ordinal == inventory::COUNT {
                    (*response.cast::<abi::InventoryCountResult>()).count = cookie as u32;
                    OK
                } else {
                    abi::copy_out(response.cast(), &[]).err().unwrap_or(OK)
                }
            }
            _ => BAD_ARGUMENT,
        }
    }
}

unsafe extern "C" fn kv_fixture(
    _: Handle,
    ctx: *mut c_void,
    _: Handle,
    ordinal: u32,
    _: *const c_void,
    response: *mut c_void,
) -> ResultCode {
    let probe = unsafe { &*ctx.cast::<Probe>() };
    probe.entered.fetch_add(1, SeqCst);
    match ordinal {
        kv::GET => unsafe { abi::copy_out(response.cast(), &[]).err().unwrap_or(OK) },
        kv::SET | kv::DELETE => OK,
        _ => BAD_ARGUMENT,
    }
}

fn open_inventory(owner: Handle, lease: Handle, out: &mut abi::InventoryContainer) -> ResultCode {
    let request = abi::InventoryOpenRequest {
        size: size_of::<abi::InventoryOpenRequest>() as u32,
        reserved: 0,
        key: abi::Bytes::new(b"fixture"),
    };
    unsafe {
        ffi::TABLE.interface_call.unwrap()(
            owner,
            lease,
            inventory::OPEN,
            (&raw const request).cast(),
            std::ptr::from_mut(out).cast(),
        )
    }
}

fn count_inventory(
    owner: Handle,
    lease: Handle,
    container: &abi::InventoryContainer,
) -> (ResultCode, u32) {
    let mut result = abi::InventoryCountResult {
        size: size_of::<abi::InventoryCountResult>() as u32,
        count: 0,
    };
    let code = unsafe {
        ffi::TABLE.interface_call.unwrap()(
            owner,
            lease,
            inventory::COUNT,
            std::ptr::from_ref(container).cast(),
            (&raw mut result).cast(),
        )
    };
    (code, result.count)
}

fn kv_get(owner: Handle, lease: Handle) -> ResultCode {
    let key = abi::KvKey {
        size: size_of::<abi::KvKey>() as u32,
        reserved: 0,
        key: abi::Bytes::new(b"fixture"),
    };
    let mut out = abi::Out::probe();
    unsafe {
        ffi::TABLE.interface_call.unwrap()(
            owner,
            lease,
            kv::GET,
            (&raw const key).cast(),
            (&raw mut out).cast(),
        )
    }
}

struct FinalCalls {
    inventory_lease: Handle,
    kv_lease: Handle,
    container: abi::InventoryContainer,
    count: u32,
    observed: Option<[(&'static str, ResultCode); 9]>,
}

unsafe extern "C" fn final_calls(
    owner: Handle,
    ctx: *mut c_void,
    _: Handle,
    event: *const abi::Event,
) -> ResultCode {
    if unsafe { ffi::text(&(*event).id, 127) } != Ok(runtime_event::STOPPING.id) {
        return BAD_ARGUMENT;
    }
    let calls = unsafe { &mut *ctx.cast::<FinalCalls>() };
    let inv = calls.inventory_lease;
    let kv_lease = calls.kv_lease;
    let (counted, count) = count_inventory(owner, inv, &calls.container);
    calls.count = count;
    let index = abi::InventoryIndex {
        size: size_of::<abi::InventoryIndex>() as u32,
        index: 0,
        container: calls.container.container,
    };
    let key = abi::KvKey {
        size: size_of::<abi::KvKey>() as u32,
        reserved: 0,
        key: abi::Bytes::new(b"fixture"),
    };
    let entry = abi::KvEntry {
        size: size_of::<abi::KvEntry>() as u32,
        reserved: 0,
        key: key.key,
        value: abi::Bytes::new(b"new value"),
    };
    let mut new_container = calls.container;
    let worker = std::thread::Builder::new()
        .spawn(move || kv_get(owner, kv_lease))
        .ok()
        .and_then(|thread| thread.join().ok())
        .unwrap_or(FAILED);
    let call = ffi::TABLE.interface_call.unwrap();
    let mut item = abi::Out::probe();
    calls.observed = Some(unsafe {
        [
            ("count", counted),
            (
                "read",
                call(
                    owner,
                    inv,
                    inventory::READ,
                    (&raw const index).cast(),
                    (&raw mut item).cast(),
                ),
            ),
            ("get", kv_get(owner, kv_lease)),
            ("open", open_inventory(owner, inv, &mut new_container)),
            (
                "set",
                call(
                    owner,
                    kv_lease,
                    kv::SET,
                    (&raw const entry).cast(),
                    null_mut(),
                ),
            ),
            (
                "delete",
                call(
                    owner,
                    kv_lease,
                    kv::DELETE,
                    (&raw const key).cast(),
                    null_mut(),
                ),
            ),
            ("worker get", worker),
            (
                "close",
                call(
                    owner,
                    inv,
                    inventory::CLOSE,
                    (&raw const calls.container).cast(),
                    null_mut(),
                ),
            ),
            (
                "closed resource",
                count_inventory(owner, inv, &calls.container).0,
            ),
        ]
    });
    OK
}

#[test]
fn only_reviewed_methods_in_final_host_notification_can_use_live_leases() {
    let k = Kernel::new();
    let inv_probe = Probe::new();
    let kv_probe = Probe::new();
    k.turn(|| {
        k.register_contract(&INVENTORY).unwrap();
        k.register_contract(&KV).unwrap();
        let provider = k
            .create_owner(
                "provider",
                &[],
                &[(INVENTORY.id, INVENTORY.major), (KV.id, KV.major)],
            )
            .unwrap();
        publish_contract(&k, provider, &inv_probe, &INVENTORY, inventory_fixture);
        publish_contract(&k, provider, &kv_probe, &KV, kv_fixture);
        start(&k, provider);
        let client = k
            .create_owner("consumer", &[INVENTORY.id, KV.id], &[])
            .unwrap();
        let (inventory_lease, _) = k.acquire(client, INVENTORY.id, INVENTORY.major, 0).unwrap();
        let (kv_lease, _) = k.acquire(client, KV.id, KV.major, 0).unwrap();
        let mut calls = FinalCalls {
            inventory_lease,
            kv_lease,
            container: abi::InventoryContainer {
                size: size_of::<abi::InventoryContainer>() as u32,
                reserved: 0,
                container: 0,
            },
            count: 0,
            observed: None,
        };
        start(&k, client);
        assert_eq!(
            open_inventory(client, inventory_lease, &mut calls.container),
            OK
        );
        let sub = abi::SubscriptionDesc {
            size: size_of::<abi::SubscriptionDesc>() as u32,
            major: 1,
            min_minor: 0,
            id: abi::Bytes::new(runtime_event::STOPPING.id.as_bytes()),
            ctx: (&raw mut calls).cast(),
            callback: Some(final_calls),
        };
        let mut subscription = 0;
        assert_eq!(
            unsafe { ffi::TABLE.event_subscribe.unwrap()(client, &sub, &mut subscription) },
            OK
        );
        k.begin_stopping().unwrap();
        assert_eq!(kv_get(client, kv_lease), CLOSED);
        assert_eq!(
            k.invoke_callback(client, || kv_get(client, kv_lease)).code,
            CLOSED
        );
        k.emit_host(runtime_event::STOPPING.id, &[]).unwrap();
        k.drain().unwrap();
        assert_eq!(
            calls.observed,
            Some([
                ("count", OK),
                ("read", OK),
                ("get", OK),
                ("open", CLOSED),
                ("set", CLOSED),
                ("delete", CLOSED),
                ("worker get", CLOSED),
                ("close", OK),
                ("closed resource", RETIRED),
            ])
        );
        assert_eq!(calls.count, 41);
        assert_eq!(kv_get(client, kv_lease), CLOSED);
        k.close_dispatch().unwrap();
        assert_eq!(kv_get(client, kv_lease), CLOSED);
        assert_eq!(inv_probe.entered.load(SeqCst), 5);
        assert_eq!(kv_probe.entered.load(SeqCst), 1);
        assert_eq!(k.disposed_resources(client), 1);
        assert_eq!(
            unsafe { ffi::TABLE.interface_release.unwrap()(client, kv_lease) },
            OK
        );
        assert_eq!(kv_get(client, kv_lease), RETIRED);
        retire(&k, client);
        retire(&k, provider);
    })
    .unwrap();
}

#[test]
fn stopping_seal_blocks_new_resources_in_a_pinned_reader() {
    let k = Kernel::new();
    let mut probe = Probe::new();
    let (entered, arrived) = mpsc::sync_channel(1);
    let (release, resume) = mpsc::sync_channel(1);
    probe.barriers = Some((entered, Mutex::new(resume)));
    k.turn(|| {
        let (provider, _, client, lease) = setup(&k, &probe);
        let mut token = Token::new(0);
        assert_eq!(call(client, lease, 0, None, Some(&mut token)), OK);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| call(client, lease, 1, Some(&token), None));
            arrived.recv_timeout(Duration::from_secs(5)).unwrap();
            k.begin_stopping().unwrap();
            release.send(()).unwrap();
            assert_eq!(worker.join().unwrap(), OK);
        });
        assert_eq!(probe.late_create.load(SeqCst), CLOSED);
        assert_eq!(k.usage(client).resources, 1);
        assert_eq!(
            unsafe { ffi::TABLE.interface_release.unwrap()(client, lease) },
            OK
        );
        assert_eq!(k.disposed_resources(client), 1);
        retire(&k, client);
        retire(&k, provider);
    })
    .unwrap();
}

#[test]
fn diagnostic_probe_preserves_code_and_remains_readable_after_retirement() {
    let k = Kernel::new();
    k.turn(|| {
        let owner = k.create_owner("client", &[], &[]).unwrap();
        start(&k, owner);
        retire(&k, owner);
        let mut unused = abi::Out::probe();
        assert_eq!(
            unsafe { k.host_table().host_version.unwrap()(owner, &mut unused) },
            RETIRED
        );
        let mut diag = abi::Diagnostic {
            size: size_of::<abi::Diagnostic>() as u32,
            code: 456,
        };
        let mut buf = abi::Out::probe();
        assert_eq!(
            unsafe { k.host_table().diagnostic_read.unwrap()(owner, &mut diag, &mut buf) },
            BUFFER_TOO_SMALL
        );
        assert_eq!(diag.code, 456);
        let mut bytes = vec![0; buf.len as usize];
        buf = abi::Out::new(&mut bytes);
        assert_eq!(
            unsafe { k.host_table().diagnostic_read.unwrap()(owner, &mut diag, &mut buf) },
            OK
        );
        assert_eq!(diag.code, RETIRED);
        assert!(std::str::from_utf8(&bytes)
            .unwrap()
            .contains("host_version"));
        assert_eq!(
            unsafe { k.host_table().diagnostic_read.unwrap()(0, &mut diag, &mut buf) },
            NOT_FOUND
        );
    })
    .unwrap();
}

#[test]
fn managed_frames_reject_another_self_even_for_diagnostics_and_status_is_per_owner() {
    let k = Kernel::new();
    k.turn(|| {
        let a = k.create_owner("a", &[], &[]).unwrap();
        let b = k.create_owner("b", &[], &[]).unwrap();
        for (owner, kind, status) in [
            (a, abi::REPORT_STATUS, "loading"),
            (b, abi::REPORT_DEGRADED, "missing optional interface"),
            (a, abi::REPORT_DEGRADED, "optional interface not ready"),
            (a, abi::REPORT_STATUS, "ready"),
            (a, abi::REPORT_INFO, "observation"),
        ] {
            let out = k.invoke_callback(owner, || unsafe {
                ffi::TABLE.report.unwrap()(owner, kind, &abi::Bytes::new(status.as_bytes()))
            });
            assert_eq!(out.code, OK);
        }
        let messages = k.reports();
        assert_eq!(
            messages
                .iter()
                .map(|r| (r.owner, r.kind, r.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (a, abi::REPORT_STATUS, "ready"),
                (b, abi::REPORT_DEGRADED, "missing optional interface"),
                (a, abi::REPORT_INFO, "observation"),
            ]
        );
        let out = k.invoke_callback(a, || {
            let mut data = abi::Out::probe();
            assert_eq!(
                unsafe { ffi::TABLE.host_version.unwrap()(b, &mut data) },
                RETIRED
            );
            let mut diag = abi::Diagnostic {
                size: size_of::<abi::Diagnostic>() as u32,
                code: 987,
            };
            assert_eq!(
                unsafe { ffi::TABLE.diagnostic_read.unwrap()(b, &mut diag, &mut data) },
                RETIRED
            );
            assert_eq!(diag.code, 987);
            OK
        });
        assert_eq!(out.code, OK);
        retire(&k, a);
        retire(&k, b);
        let replacement = k.create_owner("a", &[], &[]).unwrap();
        assert_ne!(replacement, a);
        assert!(k.reports().iter().all(|r| r.owner != replacement));
        let outcome = k.invoke_callback(replacement, || unsafe {
            let report = ffi::TABLE.report.unwrap();
            assert_eq!(
                report(replacement, abi::REPORT_STATUS, &abi::Bytes::new(&[0xff])),
                BAD_ARGUMENT
            );
            report(replacement, abi::REPORT_STATUS, &abi::Bytes::new(b""))
        });
        assert_eq!(outcome.code, OK);
        assert!(k
            .reports()
            .iter()
            .any(|r| r.owner == replacement && r.kind == abi::REPORT_STATUS && r.text.is_empty()));
        assert!(k
            .reports()
            .iter()
            .any(|r| r.owner == a && r.kind == abi::REPORT_STATUS && r.text == "ready"));
        retire(&k, replacement);
    })
    .unwrap();
}

#[test]
fn managed_callback_panic_releases_the_pin_and_leaves_the_peer_callable() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("unknown panic payload destructor must not run");
        }
    }

    let k = Kernel::new();
    k.turn(|| {
        let failed = k.create_owner("failing", &[], &[]).unwrap();
        let peer = k.create_owner("peer", &[], &[]).unwrap();
        start(&k, failed);
        start(&k, peer);
        let mut pins_in_callback = 0;
        let outcome = k.invoke_callback(failed, || {
            pins_in_callback = k.usage(failed).in_flight;
            std::panic::panic_any(PanicOnDrop);
        });
        assert_eq!(pins_in_callback, 1);
        assert_eq!(outcome.code, 4);
        assert_eq!(k.usage(failed).in_flight, 0);
        retire(&k, failed);
        assert!(k.owner_id(failed).is_none());
        assert_eq!(k.invoke_callback(peer, || OK).code, 0);
        retire(&k, peer);
    })
    .unwrap();
}
