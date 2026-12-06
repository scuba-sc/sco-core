// SPDX-License-Identifier: GPL-3.0-only

use crate::receipt::Subcases;
use crate::support::host::{extension_row, ordered_trace, retired, status};
use crate::support::{require, successful, workspace_root, Explain, Failure, Result, Suite};
use sco_runtime::{RunReport, StatusKind};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) const CASES: &[(&str, &str)] = &[
    ("new-exit", "0"),
    ("build-exit", "0"),
    ("check-exit", "0"),
    ("test-exit", "0"),
    ("synthetic-first-load", "stopped"),
];

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let root = suite.scenario("cli-workflow")?;
    let project = root.directory().join("author project");
    fs::create_dir(&project).explain("creating empty author directory")?;
    let sdk = workspace_root().join("platform/crates/sco-sdk");
    let executable = suite.builds.cli()?;
    let host = suite.host()?;
    let report_path = root.directory().join("cli-host-report.json");
    let mut staged = None;
    let mut first_load = None;
    for (verb, case, tag) in [
        ("new", "new-exit", "project-created"),
        ("build", "build-exit", "artifact-built"),
        ("check", "check-exit", "static-checked"),
        ("test", "test-exit", "synthetic-observed"),
    ] {
        let mut cli = Command::new(&executable);
        cli.current_dir(&project).arg(verb).arg("--json");
        match verb {
            "new" => {
                cli.args(["--id", "pilot-author", "--cap", "sco.kv@1.0"])
                    .arg("--sdk")
                    .arg(&sdk);
            }
            "check" => {
                cli.arg("--built");
            }
            "test" => {
                cli.arg("--host")
                    .arg(host)
                    .arg("--report")
                    .arg(&report_path);
            }
            _ => {}
        }
        let output = cli.output().explain(format_args!("starting sco {verb}"))?;
        let exit = output
            .status
            .code()
            .map_or_else(|| output.status.to_string(), |n| n.to_string());
        cases.verify(case, exit, || {
            let output = successful(output, &format!("sco {verb}"))?;
            let result: Value =
                serde_json::from_slice(&output.stdout).explain("reading CLI action result")?;
            require(
                result["schema"] == 1
                    && result["action"] == verb
                    && result["ok"] == true
                    && result["exit_code"] == 0
                    && result["evidence"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == tag)),
                format_args!("sco {verb} did not return its {tag} result: {result}"),
            )?;
            if verb == "build" {
                let artifact = result["artifacts"]
                    .as_array()
                    .and_then(|a| a.iter().find(|v| v["role"] == "native-entry"))
                    .ok_or_else(|| Failure::new("sco build did not identify its staged DLL"))?;
                let path = artifact["path"]
                    .as_str()
                    .ok_or_else(|| Failure::new("sco build omitted the staged DLL path"))?;
                let path = fs::canonicalize(path).explain("resolving staged DLL")?;
                let digest = sco_package::sha256_file(&path).explain("hashing staged DLL")?;
                require(
                    artifact["sha256"] == digest,
                    "sco build's staged SHA-256 disagreed with the DLL",
                )?;
                staged = Some((path, digest));
            } else if verb == "test" {
                first_load = Some(result["first_load"].clone());
            }
            Ok(())
        })?;
    }
    let (staged, staged_sha256) =
        staged.ok_or_else(|| Failure::new("missing staged DLL evidence"))?;
    let witness = first_load.ok_or_else(|| Failure::new("missing CLI first-load witness"))?;
    // Independent of the CLI's verdict, decode the report written by its actual child.
    let report: RunReport =
        serde_json::from_slice(&fs::read(&report_path).explain("opening first-load report")?)
            .explain("decoding first-load host report")?;
    let row = extension_row(&report, "pilot-author")?;
    cases.verify_extension("synthetic-first-load", &report.state, row, || {
        require(
            report.schema == 1 && report.extensions.len() == 1,
            "expected one extension in a schema-1 first-load report",
        )?;
        ordered_trace(&report, &["running", "stopping", "stopped"])?;
        retired(row, false)?;
        status(row, StatusKind::Status, "hello.ready=ready")?;
        let store_entry = Path::new("store")
            .join("sha256")
            .join(&row.digest)
            .join("payload/extension.dll");
        require(
            row.version == "0.1.0"
                && row.execution_authorized
                && row.owner.is_some_and(|owner| owner != 0)
                && row.in_flight == 0
                && row.remaining_entries == 0
                && row.entry_sha256.as_deref() == Some(staged_sha256.as_str())
                && witness["binary_sha256"] == staged_sha256
                && witness["package_sha256"] == row.digest
                && witness["profile"] == report.profile
                && row.loaded_path.as_ref().is_some_and(|path| {
                    path != &staged
                        && path.ends_with(&store_entry)
                        && Some(path.as_path())
                            == witness["installed_entry"].as_str().map(Path::new)
                }),
            "first-load did not retire the installed DLL or match its independently hashed stage",
        )?;
        require(
            matches!(&report.providers[..], [p] if p.id == "standard-kv" && p.interface == "sco.kv"
            && (p.major, p.minor) == (1, 0) && p.owner.is_some() && p.state == "retired"),
            "first-load did not run the selected KV provider",
        )
    })?;
    Ok(format!(
        "All four CLI commands exited 0; the synthetic host mapped installed pilot-author@0.1.0 {} (entry SHA-256 {staged_sha256}), reported typed status hello.ready=ready, and retired and unloaded the plugin.",
        report.extensions[0].digest
    ))
}
