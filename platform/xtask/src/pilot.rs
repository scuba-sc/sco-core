// SPDX-License-Identifier: GPL-3.0-only

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::receipt::{Receipt, Subcases};
use crate::scenarios;
use crate::support::{self, successful, Explain, Failure, Result, Suite};

#[derive(Serialize)]
struct PilotReport<T> {
    commit: String,
    source_tree: String,
    source_state: &'static str,
    lane: &'static str,
    scenarios: Vec<T>,
}

struct Source {
    commit: String,
    tree: String,
    clean: bool,
}

fn git(args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(support::workspace_root())
        .output()
        .explain("reading the pilot source state")?;
    let output = successful(output, "reading the pilot source state")?;
    String::from_utf8(output.stdout).explain("decoding the pilot source state")
}

fn source() -> Result<Source> {
    let identifiers = git(&["rev-parse", "HEAD", "HEAD^{tree}"])?;
    let (commit, tree) = identifiers
        .trim()
        .split_once('\n')
        .ok_or_else(|| Failure::new("Git did not identify the source tree"))?;
    Ok(Source {
        commit: commit.trim_end().into(),
        tree: tree.into(),
        clean: git(&["status", "--porcelain=v1", "--untracked-files=all"])?.is_empty(),
    })
}

pub(crate) fn run(path: Option<&Path>, public: bool) -> std::result::Result<(), String> {
    run_pilot(path, public).map_err(|error| error.to_string())
}

fn run_pilot(path: Option<&Path>, public: bool) -> Result<()> {
    let suite = Suite::new()?;
    let default_path = suite.builds.target_dir().join("pilot.json");
    let path = path.unwrap_or(&default_path);
    let before = source()?;
    let mut scenarios = Vec::with_capacity(scenarios::ALL.len());

    for scenario in scenarios::ALL {
        let mut subcases = Subcases::new(scenario.cases);
        let outcome = (scenario.run)(&suite, &mut subcases);
        let receipt = subcases.finish(scenario.id, outcome);
        if receipt.passed() {
            println!("PASS {}", scenario.id);
        } else if public {
            println!("FAIL {}", scenario.id);
        } else {
            println!(
                "FAIL {}: {}",
                scenario.id,
                receipt.detail.replace(['\r', '\n'], " ")
            );
        }
        scenarios.push(receipt);
    }

    let after = source()?;
    let source_state = if before.commit != after.commit || before.tree != after.tree {
        "changed"
    } else if before.clean && after.clean {
        "clean"
    } else {
        "dirty"
    };
    let report = PilotReport {
        commit: before.commit,
        source_tree: before.tree,
        source_state,
        lane: "synthetic_native_windows_x64",
        scenarios,
    };
    let passed = report.scenarios.iter().all(Receipt::passed);

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).explain(format_args!("creating {}", parent.display()))?;
    }
    let file = File::create(path).explain(format_args!("creating {}", path.display()))?;
    let written = if public {
        serde_json::to_writer_pretty(
            file,
            &PilotReport {
                commit: report.commit,
                source_tree: report.source_tree,
                source_state,
                lane: report.lane,
                scenarios: report.scenarios.iter().map(Receipt::public).collect(),
            },
        )
    } else {
        serde_json::to_writer_pretty(file, &report)
    };
    written.explain("writing pilot receipt")?;
    if passed {
        Ok(())
    } else {
        Err(Failure::new(format_args!(
            "pilot scenario failures; receipt: {}",
            path.display()
        )))
    }
}
