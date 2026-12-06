// SPDX-License-Identifier: GPL-3.0-only
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args != ["workspace-baseline"] && args != ["workspace-baseline", "--move-original"] {
        eprintln!("usage: cargo xtask workspace-baseline [--move-original]");
        return ExitCode::FAILURE;
    }
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest_dir.join("../..");
    let python = env::var_os("PYTHON").unwrap_or_else(|| "python".into());
    let cargo = env::var_os("CARGO").map_or_else(|| PathBuf::from("cargo"), PathBuf::from);
    match Command::new(python)
        .current_dir(workspace)
        .arg(manifest_dir.join("src/workspace/baseline.py"))
        .arg(cargo)
        .args(&args[1..])
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("workspace-baseline: cannot start Python: {error}");
            ExitCode::FAILURE
        }
    }
}
