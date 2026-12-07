// SPDX-License-Identifier: GPL-3.0-only
//! Fresh-process cost of three locked replays on externally built release hosts.
#![cfg(any(windows, target_os = "linux"))]

use sco_contracts::{runtime_event, NOT_FOUND, OK, PERMISSION_DENIED};
use sco_package::{
    pack, read_manifest, resolve, sha256_file, Candidate, HostDescription, Kind, Lock, Store,
};
use sco_runtime::RunReport;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const READY: &[u8] = b"SCO_COST_ACTIVATION_COMMITTED_V1\n";
const ACTIVATION: &str = "observe:activation-committed";
const WORKLOAD: &str = "observe:workload-complete";
const AUDIT: &str = "inventory-audit";
const PROVIDER: &str = "sim-fixture";
const FIXTURE_RECIPE: &str = "inventory-fixed-v1";
const FIXTURE_SHA256: &str = "1f30c87f8eab7d6877af4d526f36a646fbce7c084bee48a1a102b609b2987ef9";
const OUTPUT: &str = "host-plugin-output";
const INVENTORY: &str = "game.inventory.read";
const REPORT: &str = "sco.plugin.output";
const EXPECTED: &str = "Inventory audit \"starter\": 2 rows, 2 distinct keys, 0 repeated rows; matches for \"amber\": 1";
const PERMUTATIONS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];
const REPEATS: usize = 4;
const MARKER_LIMIT: Duration = Duration::from_secs(5);

type Checked<T> = Result<T, &'static str>;

fn require(condition: bool, failure: &'static str) -> Checked<()> {
    condition.then_some(()).ok_or(failure)
}

fn input(name: &str) -> PathBuf {
    PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("supply {name}")))
        .canonicalize()
        .unwrap_or_else(|_| panic!("unavailable {name}"))
}

fn describe(exe: &Path) -> HostDescription {
    let output = Command::new(exe).arg("--describe-target").output().unwrap();
    assert!(output.status.success(), "target description failed");
    let host: HostDescription = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(host.target.host_sha256, sha256_file(exe).unwrap());
    assert_eq!(host.target.host, "sco-host");
    assert!(host.target.game_build.is_none());
    assert!(host.builtins.iter().any(|m| m.plugin.id == PROVIDER));
    host
}

fn stage_audit(root: &Path, store: &Store, guest: &Path) -> Candidate {
    let stage = root.join("audit-package");
    fs::create_dir_all(stage.join("payload")).unwrap();
    fs::copy(guest, stage.join("payload/inventory_audit.wasm")).unwrap();
    fs::write(
        stage.join("sco-extension.toml"),
        include_str!("../../../examples/hello-wasm/examples/inventory-audit/sco-extension.toml"),
    )
    .unwrap();
    let archive = root.join("inventory-audit.sco.zip");
    let pin = pack(&stage, &archive).unwrap();
    Candidate::installed(&store.install_archive(&archive, &pin).unwrap()).unwrap()
}

struct Route<'a> {
    name: &'static str,
    exe: &'a Path,
    store: &'a Path,
    dir: PathBuf,
    profile: PathBuf,
    lock_path: PathBuf,
    lock: Lock,
}

impl<'a> Route<'a> {
    fn stage(
        root: &Path,
        name: &'static str,
        exe: &'a Path,
        host: &HostDescription,
        store: &'a Path,
        audit: Option<(&Candidate, &str)>,
    ) -> Self {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        let profile = dir.join("sco-extension.toml");
        let mut text = r#"schema = 1
[plugin]
id = "wasm-cost"
name = "Wasm cost"
kind = "profile"
version = "1.0.0"
license = "GPL-3.0-only"
[platform]
sdk = "3.0.0"
target = "any"
[dependencies]
sim-fixture = "1.0.0"
"#
        .to_owned();
        if audit.is_some() {
            text.push_str("inventory-audit = \"1.0.0\"\nhost-plugin-output = \"1.0.0\"\n");
        }
        text.push_str("[profile]\nhost = \"sco-host\"\n[profile.providers]\n\"game.inventory.read@2\" = \"sim-fixture\"\n");
        if let Some((_, container)) = audit {
            text.push_str(&format!(
                "\"sco.plugin.output@1\" = \"host-plugin-output\"\n\
                 [profile.config.inventory-audit]\ncontainer = {container:?}\nwatch = \"amber\"\n"
            ));
        }
        fs::write(&profile, text).unwrap();
        let candidates: Vec<_> = host
            .builtins
            .iter()
            .cloned()
            .map(|manifest| Candidate {
                manifest,
                pin: None,
            })
            .chain(audit.map(|(candidate, _)| candidate.clone()))
            .collect();
        let lock = resolve(&read_manifest(&profile).unwrap(), &host.target, &candidates).unwrap();
        let lock_path = dir.join("sco.lock.json");
        lock.write_new(&lock_path).unwrap();
        let mut owners = lock.activation_order.clone();
        owners.sort_unstable();
        if audit.is_some() {
            assert_eq!(owners, [OUTPUT, AUDIT, PROVIDER]);
            for (interface, provider, version) in
                [(INVENTORY, PROVIDER, "2.0"), (REPORT, OUTPUT, "1.0")]
            {
                assert!(lock.bindings.iter().any(|b| b.consumer == AUDIT
                    && b.interface == interface
                    && b.required
                    && b.provider.as_deref() == Some(provider)
                    && b.version.as_deref() == Some(version)
                    && b.unbound.is_none()));
            }
        } else {
            assert_eq!(owners, [PROVIDER]);
        }
        Self {
            name,
            exe,
            store,
            dir,
            profile,
            lock_path,
            lock,
        }
    }

    fn command(&self, report: &Path) -> Command {
        let mut child = Command::new(self.exe);
        child
            .arg("--observe-cost")
            .arg("--profile")
            .arg(&self.profile)
            .arg("--install-root")
            .arg(self.store)
            .arg("--lock")
            .arg(&self.lock_path)
            .arg("--report")
            .arg(report)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        child
    }

    fn audit_pin(&self) -> Option<&str> {
        self.lock
            .packages
            .iter()
            .find(|p| p.id == AUDIT)?
            .sha256
            .as_deref()
    }

    fn receipt(&self) -> Value {
        json!({
            "route": self.name,
            "host": self.lock.target,
            "host_binary_bytes": fs::metadata(self.exe).unwrap().len(),
            "profile_sha256": sha256_file(&self.profile).unwrap(),
            "lock_sha256": sha256_file(&self.lock_path).unwrap(),
            "provider_manifest_sha256": self.lock.packages.iter().find(|p| p.id == PROVIDER).unwrap().manifest_sha256,
            "activation_order": self.lock.activation_order,
            "bindings": self.lock.bindings,
        })
    }

    fn report(&self, report: &Path, guest_sha: &str) -> Checked<()> {
        let report = read_report(report)?;
        require(
            report.state == "stopped" && report.profile == self.lock.profile.id,
            "run_not_stopped",
        )?;
        require(
            report.providers.len() == self.lock.providers.len(),
            "provider_count",
        )?;
        let mut owners = Vec::new();
        for provider in &report.providers {
            let (expected, configuration_matches) = match provider.interface.as_str() {
                INVENTORY => (
                    (PROVIDER, 2),
                    provider.configuration.len() == 2
                        && provider.configuration.get("recipe").map(String::as_str)
                            == Some(FIXTURE_RECIPE)
                        && provider
                            .configuration
                            .get("initial_state_sha256")
                            .map(String::as_str)
                            == Some(FIXTURE_SHA256),
                ),
                REPORT if self.audit_pin().is_some() => {
                    ((OUTPUT, 1), provider.configuration.is_empty())
                }
                _ => return Err("unexpected_provider_interface"),
            };
            require(
                (provider.id.as_str(), provider.major, provider.minor)
                    == (expected.0, expected.1, 0)
                    && configuration_matches
                    && provider.state == "retired",
                "provider_identity_or_state",
            )?;
            let owner = provider
                .owner
                .filter(|&id| id != 0)
                .ok_or("provider_owner_missing")?;
            require(!owners.contains(&owner), "provider_owner_repeated")?;
            require(
                report
                    .providers
                    .iter()
                    .filter(|row| row.interface == provider.interface)
                    .count()
                    == 1,
                "provider_interface_repeated",
            )?;
            owners.push(owner);
        }
        if let Some(pin) = self.audit_pin() {
            let [row] = report.extensions.as_slice() else {
                return Err("audit_missing_or_additional_extensions");
            };
            require(
                row.id == AUDIT
                    && row.digest == pin
                    && row.entry_sha256.as_deref() == Some(guest_sha)
                    && row
                        .owner
                        .is_some_and(|owner| owner != 0 && !owners.contains(&owner)),
                "audit_artifact_or_owner",
            )?;
            require(
                row.execution_authorized
                    && row.initialised
                    && row.activated
                    && row.result == OK
                    && !row.degraded
                    && row.retirement == "retired"
                    && row.unloaded
                    && (row.resources_disposed, row.remaining_entries, row.in_flight) == (1, 0, 0),
                "audit_lifecycle",
            )?;
            require(row.observations == [EXPECTED], "audit_output")?;
        } else {
            require(report.extensions.is_empty(), "unexpected_extension")?;
        }

        let mut phase = vec!["preparing".to_owned(), "starting".to_owned()];
        phase.extend(
            self.lock
                .activation_order
                .iter()
                .map(|id| format!("activate:{id}")),
        );
        phase.extend(["running", ACTIVATION, runtime_event::READY.id].map(str::to_owned));
        if self.audit_pin().is_some() {
            phase.push(format!("ready:{AUDIT}"));
        }
        phase.extend(
            [
                runtime_event::TICK.id,
                WORKLOAD,
                "stopping",
                runtime_event::STOPPING.id,
                "closing",
            ]
            .map(str::to_owned),
        );
        phase.extend(
            self.lock
                .activation_order
                .iter()
                .rev()
                .map(|id| format!("retire:{id}")),
        );
        phase.push("stopped".to_owned());
        require(report.phase_trace == phase, "unexpected_phase_sequence")
    }
}

fn read_report(path: &Path) -> Checked<RunReport> {
    let bytes = fs::read(path).map_err(|_| "report_missing")?;
    fs::remove_file(path).map_err(|_| "report_cleanup_failed")?;
    serde_json::from_slice(&bytes).map_err(|_| "report_invalid")
}

#[derive(Clone, Copy)]
struct Clock {
    frequency_hz: u64,
    #[cfg(target_os = "linux")]
    origin: std::time::Instant,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(ticks: *mut i64) -> i32;
    fn QueryPerformanceFrequency(hertz: *mut i64) -> i32;
}

impl Clock {
    fn new() -> Self {
        #[cfg(windows)]
        {
            let mut hertz = 0;
            // SAFETY: the Win32 function writes one i64 to this live stack slot.
            assert_ne!(unsafe { QueryPerformanceFrequency(&mut hertz) }, 0);
            assert!(hertz > 0);
            Self {
                frequency_hz: hertz as u64,
            }
        }
        #[cfg(target_os = "linux")]
        Self {
            frequency_hz: 1_000_000_000,
            origin: std::time::Instant::now(),
        }
    }

    fn now(self) -> Checked<u64> {
        #[cfg(windows)]
        {
            let mut ticks = 0;
            // SAFETY: the Win32 function writes one i64 to this live stack slot.
            require(
                unsafe { QueryPerformanceCounter(&mut ticks) } != 0,
                "controller_clock_failed",
            )?;
            u64::try_from(ticks).map_err(|_| "controller_clock_failed")
        }
        #[cfg(target_os = "linux")]
        u64::try_from(self.origin.elapsed().as_nanos()).map_err(|_| "controller_clock_failed")
    }
}

struct ProcessOutput {
    first: Vec<u8>,
    arrival: u64,
    rest: Vec<u8>,
    status: ExitStatus,
}

fn launch(mut command: Command, clock: Clock) -> Checked<(u64, ProcessOutput)> {
    thread::scope(|scope| {
        let (pipe_tx, pipe_rx) = mpsc::sync_channel(1);
        let (armed_tx, armed_rx) = mpsc::sync_channel(0);
        let (first_tx, first_rx) = mpsc::channel();
        let (rest_tx, rest_rx) = mpsc::channel();
        scope.spawn(move || {
            let mut first = Vec::with_capacity(READY.len());
            if armed_tx.send(()).is_err() {
                return;
            }
            let Ok(pipe) = pipe_rx.recv() else {
                return;
            };
            let mut reader = BufReader::new(pipe);
            let got = reader.read_until(b'\n', &mut first);
            let arrival = clock.now(); // Timestamp the actual pipe read, before parsing or validation.
            let first = got
                .map_err(|_| "marker_read_failed")
                .and_then(|_| Ok((first, arrival?)));
            if first_tx.send(first).is_err() {
                return;
            }
            let mut rest = Vec::new();
            let got = reader
                .read_to_end(&mut rest)
                .map_err(|_| "cost_report_read_failed");
            let _ = rest_tx.send(got.map(|_| rest));
        });
        armed_rx.recv().map_err(|_| "marker_reader_failed")?;
        let start = clock.now()?;
        let mut child = command.spawn().map_err(|_| "host_spawn_failed")?;
        let result = (|| {
            pipe_tx
                .send(child.stdout.take().unwrap())
                .map_err(|_| "marker_reader_failed")?;
            let (first, arrival) = first_rx
                .recv_timeout(MARKER_LIMIT)
                .map_err(|_| "marker_timeout")??;
            let rest = rest_rx
                .recv_timeout(MARKER_LIMIT)
                .map_err(|_| "cost_report_timeout")??;
            let status = child.wait().map_err(|_| "host_wait_failed")?;
            Ok((
                start,
                ProcessOutput {
                    first,
                    arrival,
                    rest,
                    status,
                },
            ))
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    })
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WasmPhases {
    compile_and_prelink_ns: u64,
    instantiate_ns: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    schema: u32,
    wasm: Option<WasmPhases>,
    peak_resident_bytes: u64,
    current_resident_bytes: u64,
}

fn sample(route: &Route<'_>, ordinal: usize, clock: Clock, guest_sha: &str) -> Checked<Value> {
    let report = route.dir.join(format!("run-{ordinal}.json"));
    let output = launch(route.command(&report), clock);
    let validated = route.report(&report, guest_sha);
    let (start, output) = output?;
    require(output.first == READY, "activation_marker_mismatch")?;
    require(output.status.success(), "observed_host_failed")?;
    let ticks = output
        .arrival
        .checked_sub(start)
        .filter(|&v| v > 0)
        .ok_or("nonpositive_controller_duration")?;
    require(
        ticks <= MARKER_LIMIT.as_secs() * clock.frequency_hz,
        "marker_timeout",
    )?;
    let observation: Observation =
        serde_json::from_slice(&output.rest).map_err(|_| "cost_report_invalid")?;
    require(observation.schema == 1, "cost_report_schema")?;
    require(
        observation.current_resident_bytes > 0
            && observation.peak_resident_bytes >= observation.current_resident_bytes,
        "process_memory_invalid",
    )?;
    require(
        match &observation.wasm {
            Some(wasm) => {
                route.audit_pin().is_some()
                    && wasm.compile_and_prelink_ns > 0
                    && wasm.instantiate_ns > 0
            }
            None => route.audit_pin().is_none(),
        },
        "component_phase_invalid",
    )?;
    validated?;
    Ok(json!({
        "startup_ticks": ticks,
        "wasm": observation.wasm,
        "peak_resident_bytes": observation.peak_resident_bytes,
        "current_resident_bytes": observation.current_resident_bytes,
        "exit_code": output.status.code(),
    }))
}

fn refusal(route: &Route<'_>, denial: Option<&str>, clock: Clock) -> Checked<Value> {
    let name = denial.unwrap_or("missing-container");
    let report = route.dir.join(format!("refused-{name}.json"));
    let mut host = route.command(&report);
    if let Some(id) = denial {
        host.args(["--deny-capability", &format!("{AUDIT}:{id}")]);
    }
    let output = launch(host, clock);
    let report = read_report(&report);
    let (_, output) = output?;
    let report = report?;
    require(
        output.status.code() == Some(1) && output.first.is_empty() && output.rest.is_empty(),
        "refusal_emitted_success",
    )?;
    require(
        report.state == "stopped"
            && !report.phase_trace.iter().any(|p| {
                matches!(p.as_str(), ACTIVATION | WORKLOAD) || p == "activate:inventory-audit"
            }),
        "refusal_reached_success_phase",
    )?;
    let [row] = report.extensions.as_slice() else {
        return Err("refusal_owner_row_missing");
    };
    let (code, stage, owner_created) = if denial.is_some() {
        (PERMISSION_DENIED, "bindings", false)
    } else {
        (NOT_FOUND, "activate", true)
    };
    require(
        row.id == AUDIT
            && row.result == code
            && row.stage == stage
            && !row.activated
            && row.observations.is_empty()
            && row.owner.is_some() == owner_created
            && row.initialised == owner_created,
        "refusal_outcome",
    )?;
    Ok(
        json!({"result": row.result, "stage": row.stage, "owner_created": owner_created, "marker_seen": false}),
    )
}

fn recorded(result: Checked<Value>, complete: &mut bool) -> Value {
    match result {
        Ok(value) => value,
        Err(code) => {
            *complete = false;
            json!({"invalid": code})
        }
    }
}

#[test]
#[ignore = "requires stock and verified installed release sco-host, and the standalone audit component"]
fn installed_wasm_startup_cost() {
    let root = input("SCO_COST_DIR");
    let stock = input("SCO_COST_STOCK");
    let wasm = input("SCO_COST_WASM");
    let guest = input("SCO_COST_AUDIT");
    let guest_sha = sha256_file(&guest).unwrap();
    let stock_host = describe(&stock);
    let wasm_host = describe(&wasm);
    assert!(!stock_host.target.kinds.contains(&Kind::Wasm));
    assert!(wasm_host.target.kinds.contains(&Kind::Wasm));
    assert_eq!(stock_host.target.target, wasm_host.target.target);
    assert_eq!(stock_host.target.runtime, wasm_host.target.runtime);
    assert_eq!(stock_host.target.abi, wasm_host.target.abi);

    let work = root.join("startup-work");
    fs::create_dir(&work).unwrap();
    let install = work.join("install");
    let audit = stage_audit(&work, &Store::new(&install), &guest);
    let routes = [
        Route::stage(
            &work,
            "stock-native-only",
            &stock,
            &stock_host,
            &install,
            None,
        ),
        Route::stage(
            &work,
            "wasm-enabled-empty",
            &wasm,
            &wasm_host,
            &install,
            None,
        ),
        Route::stage(
            &work,
            "wasm-enabled-audit",
            &wasm,
            &wasm_host,
            &install,
            Some((&audit, "starter")),
        ),
    ];
    let missing = Route::stage(
        &work,
        "missing-container",
        &wasm,
        &wasm_host,
        &install,
        Some((&audit, "not-present")),
    );
    let identities = routes.each_ref().map(Route::receipt);
    assert_eq!(
        identities[0]["profile_sha256"],
        identities[1]["profile_sha256"]
    );
    assert!(identities
        .iter()
        .all(|r| r["provider_manifest_sha256"] == identities[0]["provider_manifest_sha256"]));
    let clock = Clock::new();
    let mut complete = true;
    let mut block = |ordinal: usize, order: [usize; 3]| {
        order.map(|i| {
            let route = &routes[i];
            json!({"route": route.name, "observation": recorded(sample(route, ordinal, clock, &guest_sha), &mut complete)})
        })
    };
    let practice = block(0, PERMUTATIONS[0]);
    let blocks: Vec<_> = PERMUTATIONS
        .into_iter()
        .cycle()
        .take(REPEATS * PERMUTATIONS.len())
        .enumerate()
        .map(|(i, order)| block(i + 1, order))
        .collect();
    let inventory_denial = recorded(refusal(&routes[2], Some(INVENTORY), clock), &mut complete);
    let output_denial = recorded(refusal(&routes[2], Some(REPORT), clock), &mut complete);
    let missing_container = recorded(refusal(&missing, None, clock), &mut complete);
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let timing = json!({
        "schema": 1,
        "complete": complete,
        "measurements": {
            "startup_ticks": "controller monotonic time immediately before spawn through receipt of the flushed post-commit pre-ready marker; staged local file cache, excludes exit",
            "controller_clock": if cfg!(windows) { "QueryPerformanceCounter" } else { "Instant/monotonic nanoseconds" },
            "controller_ticks_per_second": clock.frequency_hz,
            "marker_timeout_ms": MARKER_LIMIT.as_millis(),
            "wasm.compile_and_prelink_ns": "first component compile and prelink with the in-process engine, excludes engine creation",
            "wasm.instantiate_ns": "first prepared instantiation, includes checked acquisitions and store construction, excludes compile/prelink and activation",
            "resident_bytes": "self-observed after ready and first tick, before stopping or retirement",
            "resident_source": if cfg!(windows) { "K32GetProcessMemoryInfo: PeakWorkingSetSize, WorkingSetSize" } else { "Linux procfs: VmHWM, VmRSS (KiB converted to bytes)" },
            "workload": "finite stock host lifecycle; audit route reads starter with watch=amber, not a scalar-call benchmark",
        },
        "workspace_cargo_lock_sha256": sha256_file(&crate_dir.join("../../../Cargo.lock")).unwrap(),
        "guest_cargo_lock_sha256": sha256_file(&crate_dir.join("../../examples/hello-wasm/Cargo.lock")).unwrap(),
        "guest": {"sha256": guest_sha, "target": "wasm32-wasip2", "bytes": fs::metadata(&guest).unwrap().len(), "package_sha256": routes[2].audit_pin().unwrap()},
        "inventory_provider": {"id": PROVIDER, "recipe": FIXTURE_RECIPE, "initial_state_sha256": FIXTURE_SHA256},
        "audit_report": EXPECTED,
        "routes": identities,
        "practice": practice,
        "blocks": blocks,
        "refusals": {"inventory_grant": inventory_denial, "output_grant": output_denial, "missing_container": missing_container, "missing_container_route": missing.receipt()},
    });
    serde_json::to_writer_pretty(
        File::create_new(root.join("startup.json")).unwrap(),
        &timing,
    )
    .unwrap();
    assert!(
        complete,
        "incomplete startup cost; see startup.json invalid observations"
    );
}
