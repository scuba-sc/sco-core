// SPDX-License-Identifier: GPL-3.0-only

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::receipt::{Receipt, Subcases};
use crate::scenarios;
use crate::support::{self, successful, Explain, Failure, Result, Suite};

#[derive(Serialize)]
struct PilotReport {
    commit: String,
    lane: &'static str,
    scenarios: Vec<Receipt>,
}

pub(crate) fn run(path: Option<&Path>) -> std::result::Result<(), String> {
    run_pilot(path).map_err(|error| error.to_string())
}

fn run_pilot(path: Option<&Path>) -> Result<()> {
    let suite = Suite::new()?;
    let default_path = suite.builds.target_dir().join("pilot.json");
    let path = path.unwrap_or(&default_path);
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(support::workspace_root())
        .output()
        .explain("reading the pilot checkout commit")?;
    let output = successful(output, "git rev-parse --verify HEAD")?;
    let commit = String::from_utf8(output.stdout).explain("decoding the Git commit")?;
    let mut report = PilotReport {
        commit: commit.trim().to_owned(),
        lane: "synthetic_native_windows_x64",
        scenarios: Vec::with_capacity(scenarios::ALL.len()),
    };

    for scenario in scenarios::ALL {
        let mut subcases = Subcases::new(scenario.cases);
        let outcome = (scenario.run)(&suite, &mut subcases);
        let receipt = subcases.finish(scenario.id, outcome);
        if receipt.passed() {
            println!("PASS {}", scenario.id);
        } else {
            println!(
                "FAIL {}: {}",
                scenario.id,
                receipt.detail.replace(['\r', '\n'], " ")
            );
        }
        report.scenarios.push(receipt);
    }

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).explain(format_args!("creating {}", parent.display()))?;
    }
    let file = File::create(path).explain(format_args!("creating {}", path.display()))?;
    serde_json::to_writer_pretty(file, &report)
        .explain(format_args!("writing {}", path.display()))?;
    if report.scenarios.iter().all(Receipt::passed) {
        Ok(())
    } else {
        Err(Failure::new(format_args!(
            "pilot scenario failures; receipt: {}",
            path.display()
        )))
    }
}
