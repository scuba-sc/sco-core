// SPDX-License-Identifier: GPL-3.0-only
//! Scalar inventory comparison. The native caller is synthetic, not a loaded plugin.
use std::cell::Cell;
use std::ffi::{c_void, OsString};
use std::fs::{self, OpenOptions};
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::Command;
use std::ptr;

use sco_abi::{
    Bytes, DropResourceFn, InterfaceCallFn, InterfaceRequest, InventoryContainer,
    InventoryCountResult, InventoryOpenRequest, InvokeFn, LeaseInfo, ProviderDesc,
};
use sco_contracts::{
    inventory, Contract, Handle, ResultCode, EXTENSION_FAILED, INVENTORY, LIMIT_EXCEEDED, OK,
};
use sco_kernel::{Kernel, Usage};
use sco_plugin_wasm::ComponentEngine;
use sco_runtime::{retire_owner, stage_provider, BuiltinProvider, ProviderHost};
use sco_sim::Inventory;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const COMMAND: &str = "wasm-cost-scalar";
const USAGE: &str = "usage: cargo run --release --locked -p xtask --features wasm-qualification -- wasm-cost-scalar --component PATH --json PATH";
const BLOCKS: u32 = 24;
const WARMUP: usize = 5;
const TIMED: usize = 50;
const ITERATIONS: u32 = 1_000;
const MIN_SERVICE_TICKS: u64 = 100;
const COUNT_RESULT: u32 = 2;

type Result<T, E = String> = std::result::Result<T, E>;
type TimedBatch = (std::result::Result<u32, ResultCode>, Option<u64>);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Route {
    NativeCheckedAbi,
    WasmWit,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
struct Entries {
    count: u64,
    other: u64,
}

#[derive(Deserialize, Serialize)]
struct Batch {
    elapsed_ticks: Option<u64>,
    result_sum: u32,
    provider_entries: Entries,
    successful_count_calls: u32,
    fewer_than_100_ticks: Option<bool>,
}

#[derive(Deserialize, Serialize)]
struct Run {
    block: u32,
    route: Route,
    timer: Timer,
    setup_entries: Entries,
    first_count: Batch,
    warmup: Vec<Batch>,
    service: Vec<Batch>,
    no_service: Batch,
    service_mean_ns_per_call: Option<f64>,
}

#[derive(Serialize)]
struct Metric {
    route: Route,
    successful_timed_calls: u64,
    mean_ns_per_call: f64,
}

#[derive(Serialize)]
struct FailedRun {
    block: u32,
    route: Route,
}

#[derive(Serialize)]
struct Report {
    schema: u32,
    lane: &'static str,
    build_profile: &'static str,
    target_os: &'static str,
    target_arch: &'static str,
    component_sha256: String,
    component_bytes: usize,
    workspace_lock_sha256: String,
    provider_id: &'static str,
    provider_recipe: &'static str,
    provider_initial_state_sha256: String,
    engine: &'static str,
    process_model: &'static str,
    timing_scope: &'static str,
    timer_limitation: &'static str,
    planned_paired_blocks: u32,
    valid_paired_blocks: usize,
    iterations_per_batch: u32,
    warmup_batches_per_run: usize,
    service_batches_per_run: usize,
    minimum_service_ticks: u64,
    expected_batch_sum: u32,
    // Block 0 is practice and has no timed samples. Array order is actual launch order.
    runs: Vec<Run>,
    metrics: Option<[Metric; 2]>,
    failed_run: Option<FailedRun>,
}

pub(crate) fn cli(args: &[OsString]) -> Result<()> {
    match args {
        [flag, component, json_flag, json] if flag == "--component" && json_flag == "--json" => {
            compare(Path::new(component), Path::new(json))
        }
        [flag, block, route, component, digest] if flag == "--worker" => {
            let block = block
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&block| block <= BLOCKS)
                .ok_or("invalid scalar worker block")?;
            let route = match route.to_str() {
                Some("native") => Route::NativeCheckedAbi,
                Some("wasm") => Route::WasmWit,
                _ => return Err("invalid scalar worker route".into()),
            };
            let run = worker(
                block,
                route,
                Path::new(component),
                digest.to_str().ok_or("invalid component digest")?,
            )?;
            serde_json::to_writer(std::io::stdout().lock(), &run).map_err(|e| e.to_string())
        }
        _ => Err(USAGE.into()),
    }
}

fn compare(component: &Path, json: &Path) -> Result<()> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = fs::read(component).map_err(|e| format!("read component: {e}"))?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let component_bytes = bytes.len();
    drop(bytes);
    let fixture = Inventory::fixture();
    let mut report = Report {
        schema: 2,
        lane: "synthetic_inventory_scalar_count",
        build_profile: if cfg!(debug_assertions) { "debug" } else { "optimized" },
        target_os: std::env::consts::OS,
        target_arch: std::env::consts::ARCH,
        component_sha256: digest,
        component_bytes,
        workspace_lock_sha256: format!("{:x}", Sha256::digest(include_bytes!("../../../Cargo.lock"))),
        provider_id: fixture.id(),
        provider_recipe: fixture.recipe_id(),
        provider_initial_state_sha256: fixture.initial_state_digest(),
        engine: "workspace-locked Wasmtime/Cranelift; fuel and epoch interruption enabled",
        process_model: "sequential fresh same-executable process per route and block; native is an in-process checked ABI caller, not a DLL or shared-library load; no game or stock installed host",
        timing_scope: "outer HOST callback including batch entry/exit, metered loop and identical provider counter increments; fuel/epoch arming before the timer; first_count is one checked COUNT after committed setup, before warmups, and is excluded from service samples; no-service control not subtracted",
        timer_limitation: "native monotonic clock, nominal resolution only; elapsed includes descheduling; no OS pinning, boot-cold claim or watchdog around the child process",
        planned_paired_blocks: BLOCKS,
        valid_paired_blocks: 0,
        iterations_per_batch: ITERATIONS,
        warmup_batches_per_run: WARMUP,
        service_batches_per_run: TIMED,
        minimum_service_ticks: MIN_SERVICE_TICKS,
        expected_batch_sum: COUNT_RESULT * ITERATIONS,
        runs: Vec::with_capacity(2 * (BLOCKS as usize + 1)),
        metrics: None,
        failed_run: None,
    };
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(json)
        .map_err(|e| format!("create scalar receipt: {e}"))?;
    let mut result = Ok(());
    'blocks: for block in 0..=BLOCKS {
        let order = if block % 2 == 1 {
            ["native", "wasm"]
        } else {
            ["wasm", "native"]
        };
        for name in order {
            let route = if name == "native" {
                Route::NativeCheckedAbi
            } else {
                Route::WasmWit
            };
            let run = (|| {
                let output = Command::new(&executable)
                    .args([COMMAND, "--worker", &block.to_string(), name])
                    .arg(component)
                    .arg(&report.component_sha256)
                    .output()
                    .map_err(|e| format!("launch scalar child: {e}"))?;
                if !output.status.success() {
                    return Err(format!(
                        "{}: {}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
                serde_json::from_slice::<Run>(&output.stdout)
                    .map_err(|e| format!("read scalar child receipt: {e}"))
            })();
            match run {
                Ok(run) => report.runs.push(run),
                Err(e) => {
                    report.failed_run = Some(FailedRun { block, route });
                    result = Err(format!("scalar block {block}, {route:?}: {e}"));
                    break 'blocks;
                }
            }
        }
    }
    report.valid_paired_blocks = (report.runs.len() / 2).saturating_sub(1);
    if result.is_ok() {
        report.metrics = Some([Route::NativeCheckedAbi, Route::WasmWit].map(|route| {
            let mut ns = 0.0;
            let mut successful_timed_calls = 0;
            for run in report
                .runs
                .iter()
                .filter(|r| r.route == route && r.block != 0)
            {
                let mut ticks = 0;
                for batch in &run.service {
                    ticks += batch.elapsed_ticks.expect("measured service batch");
                    successful_timed_calls += u64::from(batch.successful_count_calls);
                }
                ns += ticks as f64 * 1e9 / run.timer.ticks_per_second as f64;
            }
            Metric {
                route,
                successful_timed_calls,
                mean_ns_per_call: ns / successful_timed_calls as f64,
            }
        }));
    }
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, &report)
        .map_err(|e| format!("write scalar receipt: {e}"))?;
    writeln!(writer)
        .and_then(|()| writer.flush())
        .map_err(|e| format!("flush scalar receipt: {e}"))?;
    result
}

fn worker(block: u32, route: Route, component: &Path, digest: &str) -> Result<Run> {
    let timer = Timer::new()?;
    let mut fixture = CountedFixture::new();
    let kernel = Kernel::new();
    abi(
        "HOST turn",
        kernel.turn(|| {
            let publisher = abi(
                "create provider",
                kernel.create_owner("scalar-provider", &[], &[(INVENTORY.id, INVENTORY.major)]),
            )?;
            abi(
                "begin provider activation",
                kernel.begin_activation(publisher),
            )?;
            // SAFETY: both boxed parts of the fixture outlive the kernel, and there are no
            // unmanaged callbacks. Publication and retirement both run on this HOST lane.
            let (publication, published) = abi("stage sim-fixture", unsafe {
                stage_provider(&kernel, publisher, &mut fixture)
            })?;
            abi("publish sim-fixture", code(published.code))?;
            if publication == 0 {
                return Err("sim-fixture did not publish inventory".into());
            }
            abi("commit provider", kernel.commit(publisher))?;
            let owner = abi(
                "create consumer",
                kernel.create_owner("scalar-consumer", &[INVENTORY.id], &[]),
            )?;
            abi("begin consumer activation", kernel.begin_activation(owner))?;
            let measured = (|| {
                let probe = &fixture.probe.entries;
                match route {
                    Route::NativeCheckedAbi => {
                        let native = abi(
                            "open starter",
                            callback(&kernel, owner, || NativeCount::open(&kernel, owner))?,
                        )?;
                        abi("commit native consumer", kernel.commit(owner))?;
                        let run =
                            measure(block, route, timer, probe, |iterations, service, timed| {
                                time_batch(&kernel, owner, timed, || {
                                    native.batch(iterations, service)
                                })
                            });
                        let closed = callback(&kernel, owner, || native.close())
                            .and_then(|code| abi("close starter and release lease", code));
                        run.and_then(|run| closed.map(|()| run))
                    }
                    Route::WasmWit => {
                        let bytes =
                            fs::read(component).map_err(|e| format!("read component: {e}"))?;
                        if format!("{:x}", Sha256::digest(&bytes)) != digest {
                            return Err("component changed after controller hash".into());
                        }
                        let engine = ComponentEngine::new()
                            .map_err(|e| format!("create metered engine: {e:#}"))?;
                        let prepared = engine
                            .prepare(&bytes)
                            .map_err(|e| format!("compile and link component: {e:#}"))?;
                        let mut guest =
                            callback(&kernel, owner, || prepared.instantiate(&kernel, owner))?
                                .map_err(|e| format!("instantiate component: {e:#}"))?;
                        let active = callback(&kernel, owner, || guest.activate())?
                            .map_err(|e| format!("activate component: {e:#}"))?;
                        // The existing guest's untimed activation checks its inventory witnesses,
                        // then retains one starter handle for every service batch in this run.
                        abi("component activation result", active)?;
                        abi("commit Wasm consumer", kernel.commit(owner))?;
                        measure(block, route, timer, probe, |iterations, service, timed| {
                            let armed =
                                guest.arm_batch().map_err(|e| format!("arm batch: {e:#}"))?;
                            let (guest_result, elapsed) =
                                time_batch(&kernel, owner, timed, || {
                                    armed.call(iterations, service)
                                })?;
                            Ok((
                                guest_result.map_err(|e| format!("batch failed: {e:#}"))?,
                                elapsed,
                            ))
                        })
                    }
                }
            })();
            for handle in [owner, publisher] {
                // SAFETY: the route has dropped its private state; checked callbacks are synchronous.
                unsafe { retire_owner(&kernel, handle, None) }
                    .map_err(|(stage, code, detail)| format!("{stage}: result {code}: {detail}"))?;
                if kernel.usage(handle) != Usage::default() {
                    return Err("retirement retained kernel entries".into());
                }
            }
            measured
        }),
    )?
}

fn time_batch<T>(
    kernel: &Kernel,
    owner: Handle,
    timed: bool,
    batch: impl FnOnce() -> T,
) -> Result<(T, Option<u64>)> {
    let start = timed.then(clock_tick).transpose()?;
    let observed = callback(kernel, owner, batch);
    let elapsed_ticks = start
        .map(|start| {
            clock_tick()?
                .checked_sub(start)
                .ok_or_else(|| String::from("scalar timer went backwards"))
        })
        .transpose()?;
    Ok((observed?, elapsed_ticks))
}

fn measure(
    block: u32,
    route: Route,
    timer: Timer,
    entries: &Cell<Entries>,
    mut batch: impl FnMut(u32, bool, bool) -> Result<TimedBatch>,
) -> Result<Run> {
    let setup_entries = entries.get();
    let mut sample = |iterations: u32, service: bool, timed: bool| -> Result<Batch> {
        let before = entries.get();
        let (observed, elapsed_ticks) = batch(iterations, service, timed)?;
        let sum = abi("batch result", observed)?;
        let after = entries.get();
        let count = after.count - before.count;
        let other = after.other - before.other;
        let expected_entries = if service { iterations } else { 0 };
        if sum != COUNT_RESULT * iterations || count != u64::from(expected_entries) || other != 0 {
            return Err(format!(
                "invalid batch: sum {sum}, COUNT entries {count}, other entries {other}"
            ));
        }
        let fewer_than_100_ticks =
            elapsed_ticks.map(|ticks| ticks < MIN_SERVICE_TICKS * timer.resolution_ticks);
        if service && iterations == ITERATIONS && fewer_than_100_ticks == Some(true) {
            return Err("service batch spanned fewer than 100 timer ticks".into());
        }
        Ok(Batch {
            elapsed_ticks,
            result_sum: sum,
            provider_entries: Entries { count, other },
            successful_count_calls: expected_entries,
            fewer_than_100_ticks,
        })
    };
    let first_count = sample(1, true, block != 0)?;
    let mut warmup = Vec::with_capacity(WARMUP);
    for _ in 0..WARMUP {
        warmup.push(sample(ITERATIONS, true, false)?);
    }
    let mut service = Vec::with_capacity(TIMED);
    for _ in 0..TIMED {
        service.push(sample(ITERATIONS, true, block != 0)?);
    }
    let no_service = sample(ITERATIONS, false, block != 0)?;
    let service_mean_ns_per_call = (block != 0).then(|| {
        let ticks: u64 = service.iter().filter_map(|batch| batch.elapsed_ticks).sum();
        ticks as f64 * 1e9 / timer.ticks_per_second as f64 / (TIMED as f64 * f64::from(ITERATIONS))
    });
    Ok(Run {
        block,
        route,
        timer,
        setup_entries,
        first_count,
        warmup,
        service,
        no_service,
        service_mean_ns_per_call,
    })
}

fn callback<T>(kernel: &Kernel, owner: Handle, call: impl FnOnce() -> T) -> Result<T> {
    let mut value = None;
    let outcome = kernel.invoke_callback(owner, || {
        value = Some(call());
        OK
    });
    abi("enter checked consumer callback", code(outcome.code))?;
    value.ok_or_else(|| "consumer callback did not return".into())
}

fn code(code: ResultCode) -> std::result::Result<(), ResultCode> {
    if code == OK {
        Ok(())
    } else {
        Err(code)
    }
}

fn abi<T>(stage: &str, result: std::result::Result<T, ResultCode>) -> Result<T> {
    result.map_err(|code| format!("{stage}: result {code}"))
}

struct NativeCount {
    invoke: InterfaceCallFn,
    release: sco_abi::InterfaceReleaseFn,
    owner: Handle,
    lease: Handle,
    container: InventoryContainer,
}

impl NativeCount {
    fn open(kernel: &Kernel, owner: Handle) -> std::result::Result<Self, ResultCode> {
        let host = kernel.host_table();
        let request = InterfaceRequest {
            size: size_of::<InterfaceRequest>() as u32,
            major: INVENTORY.major,
            min_minor: INVENTORY.minor,
            id: Bytes::new(INVENTORY.id.as_bytes()),
        };
        let mut lease = LeaseInfo {
            size: size_of::<LeaseInfo>() as u32,
            major: 0,
            minor: 0,
            lease: 0,
        };
        let open = InventoryOpenRequest {
            size: size_of::<InventoryOpenRequest>() as u32,
            reserved: 0,
            key: Bytes::new(b"starter"),
        };
        let mut container = InventoryContainer {
            size: size_of::<InventoryContainer>() as u32,
            reserved: 0,
            container: 0,
        };
        let invoke = host.interface_call.expect("checked call slot");
        let release = host.interface_release.expect("checked release slot");
        // SAFETY: the authenticated owner and complete, aligned ABI records stay live across each call.
        unsafe {
            code(host.interface_acquire.expect("checked acquire slot")(
                owner, &request, &mut lease,
            ))?;
            code(invoke(
                owner,
                lease.lease,
                inventory::OPEN,
                (&raw const open).cast(),
                (&raw mut container).cast(),
            ))?;
        }
        Ok(Self {
            invoke,
            release,
            owner,
            lease: lease.lease,
            container,
        })
    }

    #[inline(never)]
    fn batch(&self, iterations: u32, service: bool) -> std::result::Result<u32, ResultCode> {
        fn sum_counts(
            iterations: u32,
            mut count: impl FnMut() -> std::result::Result<u32, ResultCode>,
        ) -> std::result::Result<u32, ResultCode> {
            let mut sum = 0_u32;
            for _ in 0..iterations {
                sum = sum.checked_add(count()?).ok_or(LIMIT_EXCEEDED)?;
            }
            Ok(sum)
        }
        if service {
            sum_counts(iterations, || {
                let mut response = InventoryCountResult {
                    size: size_of::<InventoryCountResult>() as u32,
                    count: 0,
                };
                // SAFETY: complete COUNT records under the checked callback and one retained lease.
                code(unsafe {
                    (self.invoke)(
                        self.owner,
                        self.lease,
                        inventory::COUNT,
                        (&raw const self.container).cast(),
                        (&raw mut response).cast(),
                    )
                })?;
                Ok(response.count)
            })
        } else {
            sum_counts(iterations, || Ok(black_box(COUNT_RESULT)))
        }
    }

    fn close(self) -> std::result::Result<(), ResultCode> {
        // SAFETY: the authenticated owner still has its lease and complete CLOSE record.
        let (closed, released) = unsafe {
            let closed = (self.invoke)(
                self.owner,
                self.lease,
                inventory::CLOSE,
                (&raw const self.container).cast(),
                ptr::null_mut(),
            );
            (closed, (self.release)(self.owner, self.lease))
        };
        code(closed).and(code(released))
    }
}

struct Probe {
    entries: Cell<Entries>,
    ctx: *mut c_void,
    invoke: Option<InvokeFn>,
    dispose: Option<DropResourceFn>,
}

struct CountedFixture {
    inventory: Box<Inventory>,
    probe: Box<Probe>,
}

impl CountedFixture {
    fn new() -> Self {
        Self {
            inventory: Box::new(Inventory::fixture()),
            probe: Box::new(Probe {
                entries: Cell::default(),
                ctx: ptr::null_mut(),
                invoke: None,
                dispose: None,
            }),
        }
    }
}

// SAFETY: retain the original methods and context in stable storage, and forward both original
// ABI callbacks with unchanged arguments. The fixture's methods and disposer only run on HOST.
unsafe impl BuiltinProvider for CountedFixture {
    fn id(&self) -> &'static str {
        self.inventory.id()
    }
    fn contract(&self) -> &'static Contract {
        self.inventory.contract()
    }

    fn descriptor(&mut self, host: &ProviderHost) -> ProviderDesc {
        let mut desc = self.inventory.descriptor(host);
        self.probe.ctx = desc.ctx;
        self.probe.invoke = desc.invoke;
        self.probe.dispose = desc.drop_resource;
        desc.ctx = ptr::from_ref(self.probe.as_ref()).cast_mut().cast();
        desc.invoke = desc.invoke.map(|_| observe_invoke as InvokeFn);
        desc.drop_resource = desc
            .drop_resource
            .map(|_| forward_dispose as DropResourceFn);
        desc
    }
}

unsafe extern "C" fn observe_invoke(
    provider: Handle,
    ctx: *mut c_void,
    consumer: Handle,
    ordinal: u32,
    request: *const c_void,
    response: *mut c_void,
) -> ResultCode {
    // SAFETY: the descriptor publishes a live Probe, and this runs on its only calling lane.
    let probe = unsafe { &*ctx.cast::<Probe>() };
    let mut counts = probe.entries.get();
    if ordinal == inventory::COUNT {
        counts.count = counts.count.wrapping_add(1);
    } else {
        counts.other = counts.other.wrapping_add(1);
    }
    probe.entries.set(counts);
    probe.invoke.map_or(EXTENSION_FAILED, |invoke| unsafe {
        invoke(provider, probe.ctx, consumer, ordinal, request, response)
    })
}

unsafe extern "C" fn forward_dispose(
    provider: Handle,
    ctx: *mut c_void,
    consumer: Handle,
    resource_type: u32,
    cookie: u64,
) -> ResultCode {
    // SAFETY: both contexts remain live until the original disposer returns.
    let probe = unsafe { &*ctx.cast::<Probe>() };
    probe.dispose.map_or(EXTENSION_FAILED, |dispose| unsafe {
        dispose(provider, probe.ctx, consumer, resource_type, cookie)
    })
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Timer {
    source: ClockSource,
    ticks_per_second: u64,
    resolution_ticks: u64,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
enum ClockSource {
    #[serde(rename = "QueryPerformanceCounter")]
    Qpc,
    #[serde(rename = "CLOCK_MONOTONIC")]
    Monotonic,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
    fn QueryPerformanceCounter(counter: *mut i64) -> i32;
}

#[cfg(windows)]
impl Timer {
    fn new() -> Result<Self> {
        let mut frequency = 0;
        // SAFETY: the destination is a live i64 for one LARGE_INTEGER result.
        if unsafe { QueryPerformanceFrequency(&mut frequency) } == 0 || frequency <= 0 {
            return Err("QueryPerformanceFrequency failed".into());
        }
        Ok(Self {
            source: ClockSource::Qpc,
            ticks_per_second: frequency as u64,
            resolution_ticks: 1,
        })
    }
}

#[cfg(windows)]
fn clock_tick() -> Result<u64> {
    let mut ticks = 0;
    // SAFETY: the destination is a live i64 for one LARGE_INTEGER result.
    if unsafe { QueryPerformanceCounter(&mut ticks) } == 0 || ticks < 0 {
        return Err("QueryPerformanceCounter failed".into());
    }
    Ok(ticks as u64)
}

#[cfg(target_os = "linux")]
const CLOCK_MONOTONIC: std::ffi::c_int = 1;

#[cfg(target_os = "linux")]
#[repr(C)]
struct Timespec {
    seconds: std::ffi::c_long,
    nanoseconds: std::ffi::c_long,
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn clock_getres(clock: std::ffi::c_int, value: *mut Timespec) -> std::ffi::c_int;
    fn clock_gettime(clock: std::ffi::c_int, value: *mut Timespec) -> std::ffi::c_int;
}

#[cfg(target_os = "linux")]
fn monotonic_ns(
    read: unsafe extern "C" fn(std::ffi::c_int, *mut Timespec) -> std::ffi::c_int,
) -> Result<u64> {
    let mut value = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    // SAFETY: on Linux x64 this is a complete timespec; both functions write it on success.
    if unsafe { read(CLOCK_MONOTONIC, &mut value) } != 0 {
        return Err(format!(
            "CLOCK_MONOTONIC: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(value.seconds as u64 * 1_000_000_000 + value.nanoseconds as u64)
}

#[cfg(target_os = "linux")]
impl Timer {
    fn new() -> Result<Self> {
        Ok(Self {
            source: ClockSource::Monotonic,
            ticks_per_second: 1_000_000_000,
            resolution_ticks: monotonic_ns(clock_getres)?,
        })
    }
}

#[cfg(target_os = "linux")]
fn clock_tick() -> Result<u64> {
    monotonic_ns(clock_gettime)
}
