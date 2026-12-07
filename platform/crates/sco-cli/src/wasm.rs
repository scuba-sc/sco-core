// SPDX-License-Identifier: GPL-3.0-only
use sco_package::wasm_bundle::{Installed, Pin, Store, ENABLE_HINT, TARGETS};
use sco_package::{Kind, Lock};
use serde_json::{json, to_writer};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type Result<T, E = String> = std::result::Result<T, E>;
const TARGET: &str = env!("SCO_BUILD_TARGET");
const USAGE: &str = "sco wasm status [--json]\nsco wasm enable [--yes]\nsco wasm import <bundle-file>\nsco wasm remove";
include!(concat!(env!("OUT_DIR"), "/wasm_index.rs"));
const RUN_USAGE: &str = "sco run [--yes] --profile <path> --install-root <directory> --lock <path> --report <path> [--admit-native <digest>]... [--deny-capability <extension-id>:<interface-id>]...";

fn abi() -> String {
    format!("{}.{}", sco_abi::ABI_MAJOR, sco_abi::ABI_MINOR)
}

fn pin() -> Result<Option<Pin>> {
    let pin = EMBEDDED_INDEX
        .map(serde_json::from_str::<Pin>)
        .transpose()
        .map_err(|e| format!("invalid built-in Wasm bundle index: {e}"))?;
    if let Some(pin) = &pin {
        pin.validate(TARGET, &abi())?;
    }
    Ok(pin)
}

fn home() -> Result<PathBuf> {
    if let Some(root) = env::var_os("SCO_WASM_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(root));
    }
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_DATA_HOME")
        .filter(|v| Path::new(v).is_absolute())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    Ok(base
        .filter(|p| p.is_absolute())
        .ok_or("cannot locate per-user data directory")?
        .join("sco/wasm"))
}

pub fn command(args: &[OsString]) -> Result<u8> {
    if matches!(args, [] | [_]) && args.first().is_none_or(|v| is_help(v)) {
        println!("{USAGE}");
        return Ok(0);
    }
    let json = matches!(args, [cmd, flag] if cmd == "status" && flag == "--json");
    let is_status = json || matches!(args, [cmd] if cmd == "status");
    if !is_status
        && !matches!(args, [cmd] if cmd == "enable" || cmd == "remove")
        && !matches!(args, [cmd, flag] if cmd == "import" || (cmd == "enable" && flag == "--yes"))
    {
        return Err(format!("invalid Wasm command\n{USAGE}"));
    }
    let pin = pin()?;
    if is_status {
        let Some(pin) = pin else {
            return status(json, "unavailable", None, None);
        };
        let store = Store::open(&home()?, &pin, TARGET, &abi())?;
        let installed = store.installed()?;
        return status(
            json,
            if installed.is_some() {
                "installed"
            } else {
                "available"
            },
            Some(&pin),
            installed,
        );
    }
    let pin = pin.ok_or(
        "this SDK has no built-in Wasm bundle pin for its target and ABI; use a matching SDK",
    )?;
    let store = Store::open(&home()?, &pin, TARGET, &abi())?;
    match args {
        [cmd, path] if cmd == "import" => print_installed(&store.import(Path::new(path))?),
        [cmd] if cmd == "remove" => println!(
            "{}",
            if store.remove()? {
                "Removed Wasm bundle."
            } else {
                "No Wasm bundle installed."
            }
        ),
        _ => print_installed(&enable(&store, &pin, args.len() == 2)?),
    }
    Ok(0)
}

fn is_help(arg: &OsStr) -> bool {
    arg == "--help" || arg == "-h"
}

fn status(
    json_output: bool,
    state: &str,
    pin: Option<&Pin>,
    installed: Option<Installed>,
) -> Result<u8> {
    if json_output {
        let mut stdout = io::stdout().lock();
        let value = json!({
            "schema": 1, "status": state, "target": TARGET, "host_abi": abi(),
            "bytes": pin.map(|p| p.bytes), "source": pin.and_then(|p| p.source.as_deref()),
            "sha256": pin.map(|p| &p.sha256), "host": installed.as_ref().map(|i| &i.host),
            "manifest": installed.as_ref().map(|i| &i.manifest),
        });
        to_writer(&mut stdout, &value).map_err(|e| e.to_string())?;
        writeln!(stdout).map_err(|e| e.to_string())?;
    } else if let Some(installed) = &installed {
        print_installed(installed);
    } else if let Some(pin) = pin {
        println!(
            "Wasm host not installed for {TARGET} ABI {}: {} bytes, SHA-256 {}. Source: {}.",
            abi(),
            pin.bytes,
            pin.sha256,
            pin.source.as_deref().unwrap_or("offline import")
        );
    } else {
        println!(
            "No pinned Wasm bundle is available in this SDK for {TARGET} ABI {}.",
            abi()
        );
    }
    Ok(0)
}

fn print_installed(installed: &Installed) {
    println!(
        "Verified Wasm host {} (bundle SHA-256 {}).",
        installed.host.display(),
        installed.sha256
    );
}

fn enable(store: &Store<'_>, pin: &Pin, yes: bool) -> Result<Installed> {
    if let Some(installed) = store.installed()? {
        return Ok(installed);
    }
    let source = pin
        .source
        .as_deref()
        .ok_or("this SDK pins an offline bundle; run `sco wasm import <bundle-file>`")?;
    eprintln!(
        "Optional Wasm host, {} ABI {}: {} bytes\nSource: {source}\nSHA-256: {}",
        pin.target, pin.host_abi, pin.bytes, pin.sha256
    );
    if !yes {
        let stdin = io::stdin();
        if !stdin.is_terminal() {
            return Err(
                "Wasm bundle download needs explicit consent; rerun with `--yes` if approved"
                    .into(),
            );
        }
        eprint!("Download and install for this user? [y/N] ");
        io::stderr().flush().map_err(|e| e.to_string())?;
        let mut answer = String::new();
        stdin.read_line(&mut answer).map_err(|e| e.to_string())?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err("Wasm bundle download declined; host not started".into());
        }
    }
    let curl = system_curl()?;
    let path = store.download_path()?;
    let receipt = (|| {
        // System curl provides OS/distribution TLS trust. The compiled SHA-256, not the
        // transport or a fetched manifest, is the authority to execute these bytes.
        let mut command = Command::new(curl);
        command.args([
            "--disable",
            "--globoff",
            "--silent",
            "--show-error",
            "--fail",
            "--proto",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "300",
            "--max-filesize",
            &pin.bytes.to_string(),
        ]);
        // Schannel ignores curl's usual CA-bundle environment variable unless
        // passed explicitly. Keep this process-scoped; never modify trust stores.
        if let Some(ca) = env::var_os("CURL_CA_BUNDLE").filter(|value| !value.is_empty()) {
            command.arg("--cacert").arg(ca);
        }
        let status = command
            .arg("--output")
            .arg(&path)
            .arg("--")
            .arg(source)
            .stdin(Stdio::null())
            .status()
            .map_err(|e| {
                format!(
                    "cannot download with system curl: {e}; use `sco wasm import <bundle-file>`"
                )
            })?;
        if !status.success() {
            let received = path.metadata().map_or(0, |m| m.len());
            return Err(format!("Wasm bundle download failed ({status}): received {received}/{} bytes; nothing installed", pin.bytes));
        }
        store.import(&path)
    })();
    fs::remove_file(path).map_err(|e| format!("clearing Wasm download staging: {e}"))?;
    receipt
}

fn system_curl() -> Result<PathBuf> {
    #[cfg(windows)]
    let path = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("cannot locate Windows system curl; use offline import")?
        .join("System32/curl.exe");
    #[cfg(not(windows))]
    let path = PathBuf::from("/usr/bin/curl");
    Ok(path)
}

pub fn run(args: &[OsString]) -> Result<u8> {
    if matches!(args, [flag] if is_help(flag)) {
        println!("{RUN_USAGE}");
        return Ok(0);
    }
    let mut args = args.iter();
    let mut pass = Vec::new();
    let (mut yes, mut lock, mut profile, mut root, mut report) = (false, None, false, false, false);
    while let Some(flag) = args.next() {
        if flag == "--yes" && !yes {
            yes = true;
            continue;
        }
        let value = args
            .next()
            .filter(|v| !v.is_empty() && !v.as_encoded_bytes().starts_with(b"--"))
            .ok_or_else(|| {
                format!(
                    "missing value after {}\n{RUN_USAGE}",
                    flag.to_string_lossy()
                )
            })?;
        match flag.to_str() {
            Some("--profile") if !profile => profile = true,
            Some("--install-root") if !root => root = true,
            Some("--report") if !report => report = true,
            Some("--lock") if lock.is_none() => lock = Some(Path::new(value)),
            Some("--admit-native" | "--deny-capability") => {}
            _ => {
                return Err(format!(
                    "unknown or duplicate host option {}\n{RUN_USAGE}",
                    flag.to_string_lossy()
                ))
            }
        }
        pass.extend([flag, value]);
    }
    let lock = lock
        .filter(|_| profile && root && report)
        .ok_or(RUN_USAGE)?;
    let lock = Lock::read(lock).map_err(|e| e.to_string())?;
    if lock.packages.iter().any(|p| p.kind == Kind::Wasm) {
        let pin = pin()?
            .ok_or_else(|| format!("{ENABLE_HINT}; this SDK has no trusted Wasm bundle pin"))?;
        let store = Store::open(&home()?, &pin, TARGET, &abi())?;
        let installed = enable(&store, &pin, yes)?;
        // Keep the install lock for the entire child run, so another `sco` cannot remove it.
        run_host(&installed.host, &pass)
    } else {
        let host = env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name(sco_package::wasm_bundle::host_name(TARGET));
        if !TARGETS.contains(&TARGET) {
            return Err(format!("unsupported host target {TARGET}"));
        }
        run_host(&host, &pass)
    }
}

fn run_host(host: &Path, args: &[&OsString]) -> Result<u8> {
    let status = Command::new(host)
        .args(args)
        .status()
        .map_err(|e| format!("starting {}: {e}", host.display()))?;
    Ok(status
        .code()
        .and_then(|code| code.try_into().ok())
        .unwrap_or(1))
}
