// SPDX-License-Identifier: GPL-3.0-only
//! Hosted acceptance: a verified installed bundle consumes an independently built guest.
use sco_contracts::{EXTENSION_FAILED, NOT_FOUND, OK, PERMISSION_DENIED};
use sco_package::{pack, read_manifest, resolve, sha256_file, Candidate, HostDescription, Store};
use sco_runtime::{ExtensionReport, RunReport};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const AUDIT: &str = "inventory-audit";
const FAULT: &str = "faulting-inventory";
const MANIFEST: &str =
    include_str!("../../../examples/hello-wasm/examples/inventory-audit/sco-extension.toml");

fn input(name: &str) -> PathBuf {
    PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("supply {name}")))
}

fn run(command: &mut Command, accepted: bool) -> Output {
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert_eq!(
        output.status.success(),
        accepted,
        "{command:?} exited {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

struct Lane {
    root: PathBuf,
    cli: PathBuf,
    wasm_home: PathBuf,
    store: Store,
    host: HostDescription,
    bundle_sha256: String,
    release: Value,
    packages: Vec<(Candidate, String)>,
}

struct Case<'a> {
    name: &'a str,
    provider: &'a str,
    container: &'a str,
    fault: Option<&'a str>,
    denied: Option<&'a str>,
}

impl Lane {
    fn cli(&self) -> Command {
        let mut cmd = Command::new(&self.cli);
        cmd.env("SCO_WASM_HOME", &self.wasm_home);
        cmd
    }

    fn case(&self, case: Case<'_>, stock_refusal: bool) -> RunReport {
        let Case {
            name,
            provider,
            container,
            fault,
            denied,
        } = case;
        let dir = self.root.join(name);
        fs::create_dir(&dir).unwrap();
        let profile = dir.join("sco-extension.toml");
        let mut text = format!(
            r#"schema = 1
[plugin]
id = "audit-qualification"
name = "Audit qualification"
kind = "profile"
version = "1.0.0"
license = "GPL-3.0-only"
[platform]
sdk = "3.0.0"
target = "any"
[dependencies]
{AUDIT} = "1.0.0"
{provider} = "1.0.0"
host-plugin-output = "1.0.0"
"#
        );
        if fault.is_some() {
            text.push_str(&format!("{FAULT} = \"1.0.0\"\n"));
        }
        text.push_str(&format!(
            r#"[profile]
host = "sco-host"
[profile.providers]
"game.inventory.read@2" = "{provider}"
"sco.plugin.output@1" = "host-plugin-output"
[profile.config.{AUDIT}]
container = "{container}"
watch = "amber"
"#
        ));
        if provider == "sim-seeded" {
            text.push_str("[profile.config.sim-seeded]\nseed = 0\n");
        }
        if let Some(fault) = fault {
            text.push_str(&format!("[profile.config.{FAULT}]\nfault = {fault:?}\n"));
        }
        fs::write(&profile, text).unwrap();
        let candidates: Vec<_> = self
            .packages
            .iter()
            .map(|(c, _)| c.clone())
            .chain(
                self.host
                    .builtins
                    .iter()
                    .cloned()
                    .map(|manifest| Candidate {
                        manifest,
                        pin: None,
                    }),
            )
            .collect();
        let lock = dir.join("sco.lock.json");
        resolve(
            &read_manifest(&profile).unwrap(),
            &self.host.target,
            &candidates,
        )
        .unwrap()
        .write_new(&lock)
        .unwrap();
        let store = self.root.join("install");
        let args = [
            ("--profile", &profile),
            ("--install-root", &store),
            ("--lock", &lock),
        ];
        let mut stock_exit = None;
        if stock_refusal {
            let mut stock = Command::new(env!("CARGO_BIN_EXE_sco-host"));
            for (flag, arg) in args {
                stock.arg(flag).arg(arg);
            }
            let path = dir.join("stock.json");
            stock_exit = run(stock.arg("--report").arg(&path), false).status.code();
            let report: RunReport = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(report.state, "failed");
            assert!(report.extensions.is_empty());
            assert!(
                report
                    .diagnostics
                    .iter()
                    .any(|line| line.contains("sco wasm enable")),
                "{report:?}"
            );
        }
        let mut cli = self.cli();
        cli.arg("run");
        for (flag, arg) in args {
            cli.arg(flag).arg(arg);
        }
        if let Some(capability) = denied {
            cli.args(["--deny-capability", &format!("{AUDIT}:{capability}")]);
        }
        let receipt = dir.join("run.json");
        let exit = run(cli.arg("--report").arg(&receipt), true).status.code();
        let report: RunReport = serde_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
        assert_eq!(report.state, "stopped", "{report:?}");
        for row in &report.extensions {
            let (_, sha256) = self
                .packages
                .iter()
                .find(|(pkg, _)| pkg.manifest.plugin.id == row.id)
                .unwrap();
            if row.initialised {
                assert_eq!(row.entry_sha256.as_ref(), Some(sha256));
                assert!(row.unloaded, "{row:?}");
                assert_eq!(row.retirement, "retired");
                assert_eq!((row.remaining_entries, row.in_flight), (0, 0));
            }
        }
        // Public receipt: never include installation paths or raw untrusted diagnostic text.
        let rows: Vec<_> = report.extensions.iter().map(|row| {
            let cause = ["UnreachableCodeReached", "OutOfFuel"].into_iter()
                .find(|cause| row.diagnostics.iter().any(|line| line.contains(cause)));
            json!({
                "id": row.id, "package_sha256": row.digest, "entry_sha256": row.entry_sha256,
                "result": row.result, "stage": row.stage, "observations": row.observations,
                "activated": row.activated, "initialised": row.initialised,
                "owner_created": row.owner.is_some(), "resources_disposed": row.resources_disposed,
                "remaining_entries": row.remaining_entries, "in_flight": row.in_flight,
                "retirement": row.retirement, "unloaded": row.unloaded, "trap_cause": cause,
            })
        }).collect();
        let evidence = json!({
            "schema": 1, "bundle_sha256": self.bundle_sha256, "release": self.release,
            "target": self.host.target, "case": name, "exit": exit, "stock_exit": stock_exit,
            "stock_enable_hint_seen": stock_refusal, "provider": provider,
            "denied": denied, "phase_trace": report.phase_trace, "extensions": rows,
        });
        fs::write(
            dir.join("evidence.json"),
            serde_json::to_vec_pretty(&evidence).unwrap(),
        )
        .unwrap();
        report
    }

    fn install(&self, id: &str, guest: &Path, sha256: &str) -> (Candidate, String) {
        assert_eq!(sha256_file(guest).unwrap(), sha256);
        let stage = self.root.join(id);
        fs::create_dir_all(stage.join("payload")).unwrap();
        let name = guest.file_name().unwrap();
        fs::copy(guest, stage.join("payload").join(name)).unwrap();
        let manifest = if id == AUDIT {
            MANIFEST.to_owned()
        } else {
            MANIFEST
                .replace("id = \"inventory-audit\"", "id = \"faulting-inventory\"")
                .replace("inventory_audit.wasm", "inventory_fault.wasm")
        };
        fs::write(stage.join("sco-extension.toml"), manifest).unwrap();
        let archive = self.root.join(format!("{id}.sco.zip"));
        let pin = pack(&stage, &archive).unwrap();
        let object = self.store.install_archive(&archive, &pin).unwrap();
        (Candidate::installed(&object).unwrap(), sha256.to_owned())
    }
}

fn extension<'a>(report: &'a RunReport, id: &str) -> &'a ExtensionReport {
    report.extensions.iter().find(|row| row.id == id).unwrap()
}

fn audit(report: &RunReport, expected: &str) {
    let row = extension(report, AUDIT);
    assert!(row.activated, "{row:?}");
    assert_eq!(row.result, OK, "{row:?}");
    assert_eq!(row.observations, [expected]);
    assert_eq!(row.resources_disposed, 1);
}

#[test]
#[ignore = "requires the verified per-target host bundle and the shared guest artifacts"]
fn inventory_audit_from_verified_bundle() {
    let root = input("SCO_WASM_TEST_DIR");
    fs::create_dir(&root).unwrap();
    let cli = input("SCO_WASM_TEST_CLI");
    let wasm_home = root.join("wasm-home");
    let bundle = input("SCO_WASM_TEST_BUNDLE");
    run(
        Command::new(&cli)
            .env("SCO_WASM_HOME", &wasm_home)
            .args(["wasm", "import"])
            .arg(&bundle),
        true,
    );
    let status = run(
        Command::new(&cli)
            .env("SCO_WASM_HOME", &wasm_home)
            .args(["wasm", "status", "--json"]),
        true,
    );
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["status"], "installed");
    let bundle_sha256 = sha256_file(&bundle).unwrap();
    assert_eq!(status["sha256"], bundle_sha256);
    let installed: Value = serde_json::from_slice(
        &fs::read(
            status["manifest"]
                .as_str()
                .expect("verified installed manifest path"),
        )
        .unwrap(),
    )
    .unwrap();
    let release = installed["release"].clone();
    assert_eq!(
        release["source_commit"],
        env::var("SCO_WASM_TEST_SOURCE_COMMIT").unwrap()
    );
    let host_path = PathBuf::from(
        status["host"]
            .as_str()
            .expect("verified installed host path"),
    );
    let description = run(Command::new(&host_path).arg("--describe-target"), true);
    let host: HostDescription = serde_json::from_slice(&description.stdout).unwrap();
    assert_eq!(host.target.host_sha256, sha256_file(&host_path).unwrap());
    let guests = input("SCO_WASM_TEST_GUESTS");
    let mut lane = Lane {
        store: Store::new(root.join("install")),
        root,
        cli,
        wasm_home,
        host,
        bundle_sha256,
        release,
        packages: Vec::new(),
    };
    for (id, artifact) in [
        (AUDIT, "inventory_audit.wasm"),
        (FAULT, "inventory_fault.wasm"),
    ] {
        let expected = fs::read_to_string(guests.join(format!("{artifact}.sha256"))).unwrap();
        let package = lane.install(id, &guests.join(artifact), expected.trim());
        lane.packages.push(package);
    }
    const FIXED: &str = "Inventory audit \"starter\": 2 rows, 2 distinct keys, 0 repeated rows; matches for \"amber\": 1";
    let fixed = |name| Case {
        name,
        provider: "sim-fixture",
        container: "starter",
        fault: None,
        denied: None,
    };
    audit(&lane.case(fixed("fixed"), true), FIXED);
    audit(&lane.case(Case { provider: "sim-seeded", ..fixed("seeded") }, false),
        "Inventory audit \"starter\": 5 rows, 4 distinct keys, 1 repeated rows; matches for \"amber\": 2");
    audit(&lane.case(Case { container: "empty", ..fixed("empty") }, false),
        "Inventory audit \"empty\": 0 rows, 0 distinct keys, 0 repeated rows; matches for \"amber\": 0");
    let missing = lane.case(
        Case {
            container: "not-present",
            ..fixed("missing")
        },
        false,
    );
    let missing = extension(&missing, AUDIT);
    assert_eq!(missing.result, NOT_FOUND);
    assert!(!missing.activated && missing.observations.is_empty());
    for (name, capability) in [
        ("deny-inventory", "game.inventory.read"),
        ("deny-output", "sco.plugin.output"),
    ] {
        let report = lane.case(
            Case {
                denied: Some(capability),
                ..fixed(name)
            },
            false,
        );
        let row = extension(&report, AUDIT);
        assert_eq!(
            (row.result, row.stage.as_str()),
            (PERMISSION_DENIED, "bindings"),
            "{row:?}"
        );
        assert!(
            !row.initialised && !row.activated && row.owner.is_none(),
            "{row:?}"
        );
        assert_eq!((row.resources_disposed, row.remaining_entries), (0, 0));
        assert!(row.observations.is_empty());
    }
    for (mode, cause) in [("trap", "UnreachableCodeReached"), ("fuel", "OutOfFuel")] {
        let report = lane.case(
            Case {
                fault: Some(mode),
                ..fixed(mode)
            },
            false,
        );
        let bad = extension(&report, FAULT);
        assert!(bad.activated && bad.observations.is_empty(), "{bad:?}");
        assert_eq!(
            (bad.result, bad.stage.as_str(), bad.resources_disposed),
            (EXTENSION_FAILED, "ready", 1)
        );
        assert!(
            bad.diagnostics.iter().any(|line| line.contains(cause)),
            "{bad:?}"
        );
        let retired = report
            .phase_trace
            .iter()
            .position(|phase| phase == "retire:faulting-inventory")
            .unwrap();
        let healthy_ready = report
            .phase_trace
            .iter()
            .position(|phase| phase == "ready:inventory-audit")
            .unwrap();
        assert!(retired < healthy_ready, "{:?}", report.phase_trace);
        audit(&report, FIXED);
    }
}
