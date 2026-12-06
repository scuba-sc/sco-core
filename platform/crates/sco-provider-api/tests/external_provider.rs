// SPDX-License-Identifier: GPL-3.0-only
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("sco-provider-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cargo(&self, args: &[&str]) -> String {
        let result = Command::new(env!("CARGO"))
            .current_dir(&self.0)
            .env("CARGO_TARGET_DIR", self.0.join("target"))
            .args(args)
            .output()
            .unwrap();
        let stdout = String::from_utf8(result.stdout).unwrap();
        assert!(
            result.status.success(),
            "cargo {args:?} ({}):\n{stdout}\n{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
        println!("cargo {args:?}: {}\n{stdout}", result.status);
        stdout
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_sources(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_sources(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn stage_package(from: &Path, to: &Path) {
    copy_sources(&from.join("src"), &to.join("src"));
    fs::copy(from.join("Cargo.toml"), to.join("Cargo.toml")).unwrap();
}

#[test]
fn isolated_provider_registers_calls_and_retires() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fixture = crates.join("../qualification/provider-api");
    let scratch = Scratch::new();
    stage_package(&fixture, &scratch.0);
    stage_package(&fixture.join("provider"), &scratch.0.join("provider"));
    fs::copy(fixture.join("Cargo.lock"), scratch.0.join("Cargo.lock")).unwrap();
    for name in ["sco-abi", "sco-contracts", "sco-provider-api"] {
        stage_package(&crates.join(name), &scratch.0.join("kit").join(name));
    }

    let tree = scratch.cargo(&[
        "tree",
        "--locked",
        "--offline",
        "--all-features",
        "-p",
        "external-provider",
        "-e",
        "normal,build,dev",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ]);
    let packages: BTreeSet<_> = tree
        .lines()
        .map(|line| line.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        packages,
        BTreeSet::from([
            "external-provider",
            "sco-abi",
            "sco-contracts",
            "sco-provider-api",
        ])
    );

    let receipt = scratch.cargo(&[
        "run",
        "--locked",
        "--offline",
        "--quiet",
        "-p",
        "provider-api-qualification",
    ]);
    assert_eq!(
        receipt.lines().collect::<Vec<_>>(),
        [
            "accepted value=734 resource=501; descriptors=1 entries=1 disposals=1",
            "refused revision=2.0 result=2 descriptors=0 entries=0 disposals=0",
            "refused revision=1.1 result=2 descriptors=0 entries=0 disposals=0",
        ]
    );
}
