// SPDX-License-Identifier: GPL-3.0-only
use sco_package::{read_manifest, resolve, Candidate, HostDescription, Lock, Origin};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn describe(exe: &Path) -> HostDescription {
    let description = Command::new(exe).arg("--describe-target").output().unwrap();
    assert!(description.status.success(), "{:?}", description);
    serde_json::from_slice(&description.stdout).unwrap()
}

#[test]
#[ignore = "requires the pinned SDK and its actual installed host from the hosted delivery check"]
fn locked_host_selects_exact_binary_without_package_kind_heuristics() {
    let root = PathBuf::from(std::env::var_os("SCO_ROUTE_RECEIPTS").unwrap());
    fs::create_dir(&root).unwrap();
    let cmd = PathBuf::from(env!("CARGO_BIN_EXE_sco"));
    let stock = cmd.with_file_name(if cfg!(windows) {
        "sco-host.exe"
    } else {
        "sco-host"
    });
    let optional_exe = PathBuf::from(std::env::var_os("SCO_ROUTE_WASM_HOST").unwrap());
    let stock = describe(&stock).target;
    let bundle = describe(&optional_exe);
    let optional = bundle.target;
    assert_ne!(stock.host_sha256, optional.host_sha256);
    let unpinned = PathBuf::from(std::env::var_os("SCO_ROUTE_UNPINNED_CLI").unwrap());
    let sibling = unpinned.with_file_name(if cfg!(windows) {
        "sco-host.exe"
    } else {
        "sco-host"
    });
    let pinned = unpinned.with_file_name(cmd.file_name().unwrap());
    fs::copy(&cmd, &pinned).unwrap();
    fs::copy(&optional_exe, sibling).unwrap();
    let profile = root.join("sco-extension.toml");
    let text = format!("schema=1\n[plugin]\nid='route-witness'\nname='Route witness'\nkind='profile'\nversion='1.0.0'\nlicense='GPL-3.0-only'\n[platform]\nsdk='{}'\ntarget='any'\n[profile]\nhost='sco-host'\n", stock.sdk);
    fs::write(&profile, &text).unwrap();
    let manifest = read_manifest(&profile).unwrap();
    let store = root.join("objects");
    let unrelated = root.join("untouched-store");
    let run =
        |exe: &Path, label: &str, lock: &Lock, root_override: Option<&Path>| -> (Output, PathBuf) {
            let report = root.join(format!("{label}.report.json"));
            let lock_file = root.join(format!("{label}.lock.json"));
            lock.write_new(&lock_file).unwrap();
            let mut launch = Command::new(exe);
            launch
                .args(["run", "--profile"])
                .arg(&profile)
                .arg("--install-root")
                .arg(&store)
                .arg("--lock")
                .arg(lock_file)
                .arg("--report")
                .arg(&report);
            if let Some(path) = root_override {
                launch.env("SCO_WASM_HOME", path);
            }
            (launch.output().unwrap(), report)
        };
    for (label, target, root_override) in [
        ("stock", &stock, Some(unrelated.as_path())),
        ("optional", &optional, None),
    ] {
        let lock = resolve(&manifest, target, &[]).unwrap();
        assert!(lock.packages.is_empty());
        let exe = if label == "stock" { &cmd } else { &pinned };
        let (output, report) = run(exe, label, &lock, root_override);
        assert!(
            output.status.success(),
            "{label}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_reader(fs::File::open(report).unwrap()).unwrap();
        assert_eq!(report["state"], "stopped");
    }
    let mut unknown = resolve(&manifest, &optional, &[]).unwrap();
    unknown.target.host_sha256 = "0".repeat(64);
    let (output, report) = run(&pinned, "unknown", &unknown, Some(unrelated.as_path()));
    assert!(!output.status.success() && !report.exists());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("matches neither the trusted stock host nor the built-in Wasm bundle pin"));
    assert!(
        !unrelated.exists(),
        "stock and unknown locks must not enter the Wasm store"
    );

    let optional_lock = resolve(&manifest, &optional, &[]).unwrap();
    let missing_store = root.join("missing-store");
    let (output, report) = run(&pinned, "no-consent", &optional_lock, Some(&missing_store));
    assert!(!output.status.success() && !report.exists());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("needs explicit consent"),
        "the matching Wasm sibling must not bypass consent: {output:?}"
    );

    let (output, report) = run(&unpinned, "no-pin", &optional_lock, Some(&unrelated));
    assert!(!output.status.success() && !report.exists() && !unrelated.exists());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("built-in Wasm bundle pin"),
        "the Wasm sibling must not launch without a pin: {output:?}"
    );

    let stock_lock = resolve(&manifest, &stock, &[]).unwrap();
    let (output, report) = run(&pinned, "replaced-stock", &stock_lock, Some(&unrelated));
    assert!(!output.status.success() && !report.exists() && !unrelated.exists());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("does not match the built-in SHA-256"),
        "a stock lock must not launch a replaced sibling: {output:?}"
    );

    let provider = bundle
        .builtins
        .into_iter()
        .find(|m| m.plugin.id == "standard-kv")
        .unwrap();
    let interface = provider.provides.as_ref().unwrap().keys().next().unwrap();
    fs::write(&profile, format!("{text}[dependencies]\nstandard-kv='{}'\n[profile.providers]\n'{interface}'='standard-kv'\n", provider.plugin.version)).unwrap();
    let manifest = read_manifest(&profile).unwrap();
    let builtin = resolve(
        &manifest,
        &optional,
        &[Candidate {
            manifest: provider,
            pin: None,
        }],
    )
    .unwrap();
    assert_eq!(builtin.packages.len(), 1);
    assert_eq!(builtin.packages[0].origin, Origin::Builtin);
    let (output, report) = run(&pinned, "builtin", &builtin, None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_reader(fs::File::open(report).unwrap()).unwrap();
    assert_eq!(report["state"], "stopped");
    assert_eq!(report["providers"][0]["id"], "standard-kv");
    assert_eq!(report["providers"][0]["state"], "retired");
}
