// SPDX-License-Identifier: GPL-3.0-only
//! Timing of checked native ABI COUNT against the stock synthetic provider, not a game SLA.
use sco_abi::{
    Bytes, InterfaceRequest, InventoryContainer, InventoryCountResult, InventoryOpenRequest,
    LeaseInfo,
};
use sco_contracts::{inventory, Handle, ResultCode, EXTENSION_FAILED, INVENTORY, OK};
use sco_kernel::Kernel;
use sco_runtime::{retire_owner, stage_provider};
use sco_sim::Inventory;
use serde::Serialize;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::hint::black_box;
use std::num::NonZeroU64;
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

const MAX_CALLS: u64 = 1_200_000;

#[derive(Serialize)]
struct Metric {
    id: &'static str,
    value: f64,
    unit: &'static str,
    runs: u64,
}

#[derive(Serialize)]
struct Report {
    schema: u32,
    route: &'static str,
    build_profile: &'static str,
    target_os: &'static str,
    target_arch: &'static str,
    metrics: [Metric; 1],
}

pub(crate) fn cli(args: &[OsString]) -> Result<(), String> {
    let mut calls = None;
    let mut report = None;
    let (options, remainder) = args.as_chunks::<2>();
    for pair in options {
        match pair[0].to_str() {
            Some("--calls") if calls.is_none() => {
                calls = Some(
                    pair[1]
                        .to_str()
                        .and_then(|n| n.parse::<NonZeroU64>().ok())
                        .filter(|n| n.get() <= MAX_CALLS)
                        .ok_or("bench --calls expects 1..=1200000")?,
                );
            }
            Some("--json") if report.is_none() && !pair[1].is_empty() => {
                report = Some(Path::new(&pair[1]));
            }
            _ => return Err("usage: cargo xtask bench [--calls N] [--json PATH]".into()),
        }
    }
    if !remainder.is_empty() {
        return Err("usage: cargo xtask bench [--calls N] [--json PATH]".into());
    }
    let calls = calls.unwrap_or_else(|| NonZeroU64::new(MAX_CALLS).unwrap());
    let measured = run(calls)?;
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "optimized"
    };
    println!(
        "{:.3} ns/call across {} timed successful calls ({profile}, synthetic native ABI COUNT; no module mapped)",
        measured.value, measured.runs,
    );
    if let Some(path) = report {
        let write = || -> Result<(), Box<dyn std::error::Error>> {
            let file = OpenOptions::new().write(true).create_new(true).open(path)?;
            serde_json::to_writer_pretty(
                file,
                &Report {
                    schema: 1,
                    route: "matched-source synthetic provider via checked native ABI",
                    build_profile: profile,
                    target_os: std::env::consts::OS,
                    target_arch: std::env::consts::ARCH,
                    metrics: [measured],
                },
            )?;
            Ok(())
        };
        write().map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

fn run(calls: NonZeroU64) -> Result<Metric, String> {
    let mut provider = Box::new(Inventory::fixture());
    let kernel = Kernel::new();
    let elapsed = kernel
        .turn(|| -> Result<Duration, String> {
            let publication_owner = result(
                "create provider owner",
                kernel.create_owner(
                    "benchmark-provider",
                    &[],
                    &[(INVENTORY.id, INVENTORY.major)],
                ),
            )?;
            result(
                "begin provider activation",
                kernel.begin_activation(publication_owner),
            )?;
            // SAFETY: the boxed fixture has stable backing and no unmanaged workers; its kernel
            // is dropped before it, and the path below retires the consumer before the provider.
            let (publication, outcome) = result("stage provider", unsafe {
                stage_provider(&kernel, publication_owner, provider.as_mut())
            })?;
            result("publish provider", code(outcome.code))?;
            if publication == 0 {
                return Err("provider did not publish an interface".into());
            }
            result("commit provider", kernel.commit(publication_owner))?;
            let consumer = result(
                "create consumer owner",
                kernel.create_owner("benchmark-consumer", &[INVENTORY.id], &[]),
            )?;
            result(
                "begin consumer activation",
                kernel.begin_activation(consumer),
            )?;
            result("commit consumer", kernel.commit(consumer))?;

            let mut elapsed = Duration::ZERO;
            let outcome =
                kernel.invoke_callback(consumer, || match measure(&kernel, consumer, calls) {
                    Ok(duration) => {
                        elapsed = duration;
                        OK
                    }
                    Err(code) => code,
                });
            // SAFETY: these matched-source owners have no outstanding private callbacks; the
            // fixture is retained for the lifetime of both retirement attempts.
            unsafe {
                retire_owner(&kernel, consumer, None).map_err(retirement_error)?;
                retire_owner(&kernel, publication_owner, None).map_err(retirement_error)?;
            }
            result("checked COUNT loop", code(outcome.code))?;
            Ok(elapsed)
        })
        .map_err(|code| format!("enter HOST turn: result {code}"))??;
    Ok(Metric {
        id: "native-checked-count-ns",
        value: elapsed.as_secs_f64() * 1e9 / calls.get() as f64,
        unit: "ns",
        runs: calls.get(),
    })
}

fn measure(kernel: &Kernel, owner: Handle, calls: NonZeroU64) -> Result<Duration, ResultCode> {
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
    // SAFETY: all ABI records are complete aligned values that live through each checked call.
    unsafe { code(host.interface_acquire.unwrap()(owner, &request, &mut lease))? };
    let invoke = host.interface_call.unwrap();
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
    // SAFETY: input and response extents for OPEN, COUNT and CLOSE match the advertised
    // inventory records; finish by releasing the owned lease, even if a read was refused.
    let (measured, release) = unsafe {
        let measured = (|| {
            code(invoke(
                owner,
                lease.lease,
                inventory::OPEN,
                ptr::from_ref(&open).cast(),
                ptr::from_mut(&mut container).cast(),
            ))?;
            let mut out = InventoryCountResult {
                size: size_of::<InventoryCountResult>() as u32,
                count: 0,
            };
            let check = |out: &mut InventoryCountResult| {
                code(invoke(
                    owner,
                    lease.lease,
                    inventory::COUNT,
                    ptr::from_ref(&container).cast(),
                    ptr::from_mut(out).cast(),
                ))?;
                if black_box(out.count) != 2 {
                    return Err(EXTENSION_FAILED);
                }
                Ok(())
            };
            check(&mut out)?;
            let start = Instant::now();
            for _ in 0..calls.get() {
                check(&mut out)?;
            }
            let elapsed = start.elapsed();
            code(invoke(
                owner,
                lease.lease,
                inventory::CLOSE,
                ptr::from_ref(&container).cast(),
                ptr::null_mut(),
            ))?;
            Ok(elapsed)
        })();
        let release = code(host.interface_release.unwrap()(owner, lease.lease));
        (measured, release)
    };
    measured.and_then(|duration| release.map(|()| duration))
}

fn code(code: ResultCode) -> Result<(), ResultCode> {
    if code == OK {
        Ok(())
    } else {
        Err(code)
    }
}

fn result<T>(stage: &str, result: Result<T, ResultCode>) -> Result<T, String> {
    result.map_err(|code| format!("{stage}: result {code}"))
}

fn retirement_error((stage, code, detail): (&str, ResultCode, String)) -> String {
    format!("{stage}: {detail} (result {code})")
}
