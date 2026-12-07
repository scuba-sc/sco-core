// SPDX-License-Identifier: GPL-3.0-only
mod native_bench;
#[cfg(all(windows, target_arch = "x86_64"))]
mod pilot;
#[cfg(all(windows, target_arch = "x86_64"))]
mod receipt;
#[cfg(all(windows, target_arch = "x86_64"))]
mod scenarios;
#[cfg(all(windows, target_arch = "x86_64"))]
mod support;
mod wasm_bundle;
#[cfg(all(
    feature = "wasm-qualification",
    target_arch = "x86_64",
    any(windows, target_os = "linux")
))]
mod wasm_cost_scalar;
#[cfg(all(feature = "wasm-qualification", windows, target_arch = "x86_64"))]
mod wasm_qualification;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest_dir.join("../..");
    let mut cargo = Command::new(cargo_path());
    cargo.current_dir(&workspace);
    match args.as_slice() {
        [command] if command == "workspace-baseline" => python_task(manifest_dir, &workspace, "baseline.py", &[]),
        [command, flag] if command == "workspace-baseline" && flag == "--move-original" => {
            python_task(manifest_dir, &workspace, "baseline.py", &["--move-original"])
        }
        [command] if command == "header" => header(&workspace, false),
        [command, flag] if command == "header" && flag == "--check" => header(&workspace, true),
        [command] if command == "abi-layout" => successful(
            cargo.args(["test", "--locked", "-p", "sco-abi", "--test", "header", "--test", "raw"]),
            "ABI 2 declaration witnesses",
        ),
        [command] if command == "architecture" => neutral_graph(&mut cargo),
        [command] if command == "native-author" => python_task(manifest_dir, &workspace, "native_author.py", &[]),
        [command] if command == "inventory" => python_task(manifest_dir, &workspace, "inventory.py", &[]),
        [command, flag] if command == "inventory" && flag == "--check" => {
            python_task(manifest_dir, &workspace, "inventory.py", &["--check"])
        }
        [command, flag] if command == "inventory" && flag == "--guest" => {
            python_task(manifest_dir, &workspace, "inventory.py", &["--guest"])
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        [command] if command == "pilot" => pilot::run(None, false),
        #[cfg(all(windows, target_arch = "x86_64"))]
        [command, flag, path] if command == "pilot" && matches!(flag.to_str(), Some("--json" | "--public-json")) => {
            pilot::run(Some(Path::new(path)), flag == "--public-json")
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        [command, ..] if command == "pilot" => Err("installed native pilot requires Windows x64".into()),
        [command, options @ ..] if command == "bench" => native_bench::cli(options),
        [command, options @ ..] if command == "wasm-bundle" => wasm_bundle::run(&workspace, options),
        #[cfg(all(feature = "wasm-qualification", target_arch = "x86_64", any(windows, target_os = "linux")))]
        [command, options @ ..] if command == "wasm-cost-scalar" => wasm_cost_scalar::cli(options),
        #[cfg(not(all(feature = "wasm-qualification", target_arch = "x86_64", any(windows, target_os = "linux"))))]
        [command, ..] if command == "wasm-cost-scalar" => Err("Wasm scalar timing requires Windows or Linux x64 and --features wasm-qualification".into()),
        #[cfg(all(feature = "wasm-qualification", windows, target_arch = "x86_64"))]
        [command] if command == "wasm-qualify" => wasm_qualification::run(None),
        #[cfg(all(feature = "wasm-qualification", windows, target_arch = "x86_64"))]
        [command, flag, path] if command == "wasm-qualify" && flag == "--json" => {
            wasm_qualification::run(Some(Path::new(path)))
        }
        #[cfg(not(all(feature = "wasm-qualification", windows, target_arch = "x86_64")))]
        [command, ..] if command == "wasm-qualify" => Err("experimental Wasm qualification requires Windows x64 and `cargo run -p xtask --features wasm-qualification -- wasm-qualify`".into()),
        _ => Err("usage: cargo xtask <workspace-baseline [--move-original] | header [--check] | abi-layout | architecture | inventory [--check | --guest] | native-author | pilot [--json PATH | --public-json PATH] | bench [--calls N] [--json PATH] | wasm-qualify [--json PATH] | wasm-cost-scalar --component PATH --json PATH | wasm-bundle --target TRIPLE --out DIR [--source HTTPS-URL]>".into()),
    }
}

fn python_task(
    manifest: &Path,
    workspace: &Path,
    script: &str,
    args: &[&str],
) -> Result<(), String> {
    let python = env::var_os("PYTHON").unwrap_or_else(|| "python".into());
    let cargo = cargo_path();
    successful(
        Command::new(python)
            .current_dir(workspace)
            .arg(manifest.join("src/workspace").join(script))
            .arg(cargo)
            .args(args),
        script,
    )
}

fn cargo_path() -> PathBuf {
    env::var_os("CARGO").map_or_else(|| PathBuf::from("cargo"), PathBuf::from)
}

fn header(workspace: &Path, check: bool) -> Result<(), String> {
    let path = workspace.join("platform/include/sco_abi2.h");
    let generated = sco_abi::header::generate();
    if check {
        let checked = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        if checked != generated.as_bytes() {
            return Err(format!(
                "{} is stale; run cargo xtask header",
                path.display()
            ));
        }
        Ok(())
    } else {
        fs::write(&path, generated).map_err(|error| format!("{}: {error}", path.display()))
    }
}

fn neutral_graph(cargo: &mut Command) -> Result<(), String> {
    let leaves = [
        "sco-contracts",
        "sco-abi",
        "sco-provider-api",
        "sco-kernel",
        "sco-sdk",
    ];
    let mut args = vec![
        "tree",
        "--locked",
        "--all-features",
        "--edges",
        "all",
        "--target",
        "all",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ];
    for leaf in leaves {
        args.extend(["--package", leaf]);
    }
    let output = cargo
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Cargo dependency resolution: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let graph = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    for name in graph
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        if name.starts_with("sco-") && !leaves.contains(&name) {
            return Err(format!("forbidden dependency of a neutral crate: {name}"));
        }
    }
    print!("{graph}");
    Ok(())
}

fn successful(command: &mut Command, stage: &str) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|error| format!("{stage}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{stage}: {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_check_refuses_missing_and_stale_files_without_writing() {
        let workspace = env::temp_dir().join(format!("sco-header-check-{}", std::process::id()));
        fs::create_dir(&workspace).unwrap();
        let include = workspace.join("platform/include");
        fs::create_dir_all(&include).unwrap();
        let path = include.join("sco_abi2.h");
        let missing_refused = header(&workspace, true).is_err() && !path.exists();
        let stale = sco_abi::header::generate().replace("uint32_t", "int32_t");
        fs::write(&path, &stale).unwrap();
        let stale_refused = header(&workspace, true).unwrap_err().contains("stale");
        let unchanged = fs::read(&path).unwrap() == stale.as_bytes();
        fs::remove_dir_all(workspace).unwrap();

        assert!(missing_refused);
        assert!(stale_refused && unchanged);
    }
}
