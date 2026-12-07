// SPDX-License-Identifier: GPL-3.0-only
//! Fresh-process cost of locked replays on externally built release hosts.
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
const NATIVE: &str = "hello-rust";
const KV_PROVIDER: &str = "standard-kv";
const KV: &str = "sco.kv";
const NATIVE_REPORTS: &[&str] = &["hello:kv=ready;inventory=amber,flint", "hello:tick"];
const PROVIDER: &str = "sim-fixture";
const FIXTURE_RECIPE: &str = "inventory-fixed-v1";
const FIXTURE_SHA256: &str = "1f30c87f8eab7d6877af4d526f36a646fbce7c084bee48a1a102b609b2987ef9";
const OUTPUT: &str = "host-plugin-output";
const INVENTORY: &str = "game.inventory.read";
const REPORT: &str = "sco.plugin.output";
const EXPECTED: &str = "Inventory audit \"starter\": 2 rows, 2 distinct keys, 0 repeated rows; matches for \"amber\": 1";
const BLOCKS: usize = 24;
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

fn stage_plugin(root: &Path, store: &Store, id: &str, payload: &Path, manifest: &str) -> Candidate {
    let stage = root.join(id);
    fs::create_dir_all(stage.join("payload")).unwrap();
    fs::copy(
        payload,
        stage.join("payload").join(payload.file_name().unwrap()),
    )
    .unwrap();
    fs::write(stage.join("sco-extension.toml"), manifest).unwrap();
    let archive = root.join(format!("{id}.sco.zip"));
    let pin = pack(&stage, &archive).unwrap();
    Candidate::installed(&store.install_archive(&archive, &pin).unwrap()).unwrap()
}

#[derive(Clone, Copy)]
enum Workload<'a> {
    Empty,
    Audit(&'a Candidate, &'a str, &'a str),
    Native(&'a Candidate, &'a str),
}

impl<'a> Workload<'a> {
    fn plugin(self) -> Option<(&'a Candidate, &'a str)> {
        match self {
            Self::Audit(pkg, sha, _) | Self::Native(pkg, sha) => Some((pkg, sha)),
            Self::Empty => None,
        }
    }
}

struct Route<'a> {
    name: &'static str,
    exe: &'a Path,
    store: &'a Path,
    dir: PathBuf,
    profile: PathBuf,
    lock_path: PathBuf,
    lock: Lock,
    workload: Workload<'a>,
}

impl<'a> Route<'a> {
    fn stage(
        root: &Path,
        name: &'static str,
        exe: &'a Path,
        host: &HostDescription,
        store: &'a Path,
        workload: Workload<'a>,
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
        if let Some((pkg, _)) = workload.plugin() {
            let plugin = &pkg.manifest.plugin;
            text.push_str(&format!("{} = {:?}\n", plugin.id, plugin.version));
        }
        text.push_str(match workload {
            Workload::Audit(..) => "host-plugin-output = \"1.0.0\"\n",
            Workload::Native(..) => "standard-kv = \"1.0.0\"\n",
            Workload::Empty => "",
        });
        text.push_str("[profile]\nhost = \"sco-host\"\n[profile.providers]\n\"game.inventory.read@2\" = \"sim-fixture\"\n");
        match workload {
            Workload::Audit(_, _, container) => text.push_str(&format!(
                "\"sco.plugin.output@1\" = \"host-plugin-output\"\n\
                 [profile.config.inventory-audit]\ncontainer = {container:?}\nwatch = \"amber\"\n"
            )),
            Workload::Native(..) => text.push_str("\"sco.kv@1\" = \"standard-kv\"\n"),
            Workload::Empty => {}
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
            .chain(workload.plugin().map(|(candidate, _)| candidate.clone()))
            .collect();
        let lock = resolve(&read_manifest(&profile).unwrap(), &host.target, &candidates).unwrap();
        let lock_path = dir.join("sco.lock.json");
        lock.write_new(&lock_path).unwrap();
        let mut owners = lock.activation_order.clone();
        owners.sort_unstable();
        let (expected_owners, bindings): (&[&str], &[_]) = match workload {
            Workload::Audit(..) => (
                &[OUTPUT, AUDIT, PROVIDER],
                &[(INVENTORY, PROVIDER, "2.0"), (REPORT, OUTPUT, "1.0")],
            ),
            Workload::Native(..) => (
                &[NATIVE, PROVIDER, KV_PROVIDER],
                &[(INVENTORY, PROVIDER, "2.0"), (KV, KV_PROVIDER, "1.0")],
            ),
            Workload::Empty => (&[PROVIDER], &[]),
        };
        assert_eq!(owners, expected_owners);
        if let Some((pkg, _)) = workload.plugin() {
            for &(interface, provider, version) in bindings {
                assert!(lock
                    .bindings
                    .iter()
                    .any(|b| b.consumer == pkg.manifest.plugin.id
                        && b.interface == interface
                        && b.required
                        && b.provider.as_deref() == Some(provider)
                        && b.version.as_deref() == Some(version)
                        && b.unbound.is_none()));
            }
        }
        Self {
            name,
            exe,
            store,
            dir,
            profile,
            lock_path,
            lock,
            workload,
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
        if let Workload::Native(..) = self.workload {
            child.args(["--admit-native", self.package_pin().unwrap()]);
        }
        child
    }

    fn package_pin(&self) -> Option<&str> {
        self.workload
            .plugin()?
            .0
            .pin
            .as_ref()
            .map(|pin| pin.sha256.as_str())
    }

    fn is_audit(&self) -> bool {
        matches!(self.workload, Workload::Audit(..))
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
            "plugin": self.workload.plugin().map(|(pkg, sha256)| json!({
                "id": pkg.manifest.plugin.id, "kind": pkg.manifest.plugin.kind,
                "entry_sha256": sha256, "package_sha256": self.package_pin(),
            })),
        })
    }

    fn report(&self, report: &Path) -> Checked<()> {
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
                REPORT if self.is_audit() => ((OUTPUT, 1), provider.configuration.is_empty()),
                KV if matches!(self.workload, Workload::Native(..)) => {
                    ((KV_PROVIDER, 1), provider.configuration.is_empty())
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
        if let Some((pkg, entry_sha)) = self.workload.plugin() {
            let [row] = report.extensions.as_slice() else {
                return Err("plugin_missing_or_additional_extensions");
            };
            require(
                row.id == pkg.manifest.plugin.id
                    && Some(row.digest.as_str()) == self.package_pin()
                    && row.entry_sha256.as_deref() == Some(entry_sha)
                    && row
                        .owner
                        .is_some_and(|owner| owner != 0 && !owners.contains(&owner)),
                "plugin_artifact_or_owner",
            )?;
            let (expected, disposed) = if self.is_audit() {
                (&[EXPECTED][..], 1)
            } else {
                (NATIVE_REPORTS, 3)
            };
            require(
                row.execution_authorized
                    && row.initialised
                    && row.activated
                    && row.result == OK
                    && !row.degraded
                    && row.retirement == "retired"
                    && row.unloaded
                    && (row.resources_disposed, row.remaining_entries, row.in_flight)
                        == (disposed, 0, 0),
                "plugin_lifecycle",
            )?;
            require(row.observations == expected, "plugin_output")?;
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
        if self.is_audit() {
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

fn sample(route: &Route<'_>, ordinal: usize, clock: Clock) -> Checked<Value> {
    let report = route.dir.join(format!("run-{ordinal}.json"));
    let output = launch(route.command(&report), clock);
    let validated = route.report(&report);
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
                route.is_audit() && wasm.compile_and_prelink_ns > 0 && wasm.instantiate_ns > 0
            }
            None => !route.is_audit(),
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

// Every route occupies every position equally often on both targets. Windows
// runs each of the 24 four-route permutations; Linux repeats six orders four times.
fn route_orders(count: usize) -> Vec<Vec<usize>> {
    fn permute(order: &mut [usize], at: usize, orders: &mut Vec<Vec<usize>>) {
        if at == order.len() {
            orders.push(order.to_vec());
        } else {
            for next in at..order.len() {
                order.swap(at, next);
                permute(order, at + 1, orders);
                order.swap(at, next);
            }
        }
    }
    let mut orders = Vec::new();
    permute(&mut (0..count).collect::<Vec<_>>(), 0, &mut orders);
    orders.iter().cloned().cycle().take(BLOCKS).collect()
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
    let store = Store::new(&install);
    let audit = stage_plugin(
        &work,
        &store,
        AUDIT,
        &guest,
        include_str!("../../../examples/hello-wasm/examples/inventory-audit/sco-extension.toml"),
    );
    let native = cfg!(all(windows, target_arch = "x86_64")).then(|| {
        let dll = input("SCO_COST_NATIVE_REFERENCE");
        let sha256 = sha256_file(&dll).unwrap();
        let candidate = stage_plugin(
            &work,
            &store,
            NATIVE,
            &dll,
            include_str!("../../../examples/hello-rust/sco-extension.toml"),
        );
        (candidate, sha256, fs::metadata(dll).unwrap().len())
    });
    let mut routes = vec![
        Route::stage(
            &work,
            "stock-native-only",
            &stock,
            &stock_host,
            &install,
            Workload::Empty,
        ),
        Route::stage(
            &work,
            "wasm-enabled-empty",
            &wasm,
            &wasm_host,
            &install,
            Workload::Empty,
        ),
        Route::stage(
            &work,
            "wasm-enabled-audit",
            &wasm,
            &wasm_host,
            &install,
            Workload::Audit(&audit, &guest_sha, "starter"),
        ),
    ];
    if let Some((candidate, sha256, _)) = &native {
        routes.push(Route::stage(
            &work,
            "stock-native-reference",
            &stock,
            &stock_host,
            &install,
            Workload::Native(candidate, sha256),
        ));
    }
    let missing = Route::stage(
        &work,
        "missing-container",
        &wasm,
        &wasm_host,
        &install,
        Workload::Audit(&audit, &guest_sha, "not-present"),
    );
    let identities: Vec<_> = routes.iter().map(Route::receipt).collect();
    assert_eq!(
        identities[0]["profile_sha256"],
        identities[1]["profile_sha256"]
    );
    assert!(identities
        .iter()
        .all(|r| r["provider_manifest_sha256"] == identities[0]["provider_manifest_sha256"]));
    let clock = Clock::new();
    let mut complete = true;
    let orders = route_orders(routes.len());
    let mut block = |ordinal: usize, order: &[usize]| {
        order.iter().map(|&i| {
            let route = &routes[i];
            json!({"route": route.name, "observation": recorded(sample(route, ordinal, clock), &mut complete)})
        }).collect::<Vec<_>>()
    };
    let practice = block(0, &orders[0]);
    let blocks: Vec<_> = orders
        .iter()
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
            "workload": "same finite locked host lifecycle and fixed starter contents; native reference checks inventory and KV in activation and reports its first tick; Wasm reads and summarizes starter with watch=amber in ready; not instruction-equivalent",
        },
        "workspace_cargo_lock_sha256": sha256_file(&crate_dir.join("../../../Cargo.lock")).unwrap(),
        "guest_cargo_lock_sha256": sha256_file(&crate_dir.join("../../examples/hello-wasm/Cargo.lock")).unwrap(),
        "guest": {"sha256": guest_sha, "target": "wasm32-wasip2", "bytes": fs::metadata(&guest).unwrap().len(), "package_sha256": routes[2].package_pin().unwrap()},
        "matched_native": match &native {
            Some((_, _, bytes)) => json!({
                "status": "measured", "native_route": "stock-native-reference", "wasm_route": "wasm-enabled-audit",
                "native_entry_bytes": bytes,
                "native_cargo_lock_sha256": sha256_file(&crate_dir.join("../../examples/hello-rust/Cargo.lock")).unwrap(),
            }),
            None => json!({"status": "unmeasured", "reason": "the native ABI 2 inventory reference DLL is loadable only on Windows x64"}),
        },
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
