// SPDX-License-Identifier: GPL-3.0-only
use sco_package::wasm_bundle::{host_name, Installed, Pin, Store, TARGETS};
use sco_package::{sha256_file, Kind, Lock};
use serde_json::{json, to_writer};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

type Result<T, E = String> = std::result::Result<T, E>;
const TARGET: &str = env!("SCO_BUILD_TARGET");
const STOCK_HOST_SHA256: Option<&str> = option_env!("SCO_STOCK_HOST_SHA256");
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
    let (path, mut file) = store.download_file()?;
    let transfer = download(curl, source, pin.bytes, &mut file);
    drop(file);
    let receipt = transfer.and_then(|()| store.import(&path));
    fs::remove_file(path).map_err(|e| format!("clearing Wasm download staging: {e}"))?;
    receipt
}

fn download(curl: PathBuf, source: &str, expected: u64, file: &mut fs::File) -> Result<()> {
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
    ]);
    // Schannel ignores curl's usual CA-bundle environment variable unless
    // passed explicitly. Keep this process-scoped; never modify trust stores.
    if let Some(ca) = env::var_os("CURL_CA_BUNDLE").filter(|value| !value.is_empty()) {
        command.arg("--cacert").arg(ca);
    }
    let mut child = command
        .arg("--")
        .arg(source)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!("cannot download with system curl: {e}; use `sco wasm import <bundle-file>`")
        })?;
    // The validated pin bounds `expected`. Read one extra byte to detect overflow
    // even when the HTTP response does not declare its size.
    let mut stdout = child.stdout.take().expect("curl stdout is piped");
    let transfer = io::copy(&mut stdout.by_ref().take(expected + 1), file)
        .map_err(|e| format!("Wasm bundle download failed while copying: {e}"))
        .and_then(|received| {
            if received > expected {
                Err(format!(
                    "Wasm bundle download exceeded SDK byte cap: expected {expected} bytes, received at least {received}; nothing installed"
                ))
            } else {
                Ok(received)
            }
        });
    if transfer.is_err() {
        let _ = child.kill();
    }
    drop(stdout);
    let status = child.wait();
    let received = transfer?;
    let status = status.map_err(|e| format!("waiting for system curl: {e}"))?;
    if !status.success() {
        return Err(format!(
            "Wasm bundle download failed ({status}): received {received}/{expected} bytes; nothing installed"
        ));
    }
    if received != expected {
        return Err(format!(
            "truncated Wasm bundle: expected {expected} bytes, observed {received}"
        ));
    }
    Ok(())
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
    let target = Lock::read(lock).map_err(|e| e.to_string())?.target;
    let host_sha256 = target.host_sha256.as_str();
    if !TARGETS.contains(&TARGET) {
        return Err(format!("unsupported host target {TARGET}"));
    }
    let pin = match host_route(host_sha256, &target.kinds, STOCK_HOST_SHA256, pin()?)? {
        HostRoute::Stock => {
            let host = env::current_exe()
                .map_err(|e| e.to_string())?
                .with_file_name(host_name(TARGET));
            let digest = sha256_file(&host)
                .map_err(|e| format!("reading stock host {}: {e}", host.display()))?;
            if digest != host_sha256 {
                return Err(format!(
                    "stock host {} does not match the built-in SHA-256 {host_sha256}",
                    host.display()
                ));
            }
            let child = Command::new(&host)
                .args(pass)
                .spawn()
                .map_err(|e| format!("starting {}: {e}", host.display()))?;
            return wait_host(child);
        }
        HostRoute::Wasm(pin) => pin,
    };
    let store = Store::open(&home()?, &pin, TARGET, &abi())?;
    let child = match store.spawn(&pass)? {
        Some(child) => child,
        None => {
            enable(&store, &pin, yes)?;
            store
                .spawn(&pass)?
                .ok_or("verified Wasm bundle disappeared before launch")?
        }
    };
    // Keep the install lock for the entire child run, so another `sco` cannot remove it.
    wait_host(child)
}

#[derive(Debug)]
enum HostRoute {
    Stock,
    Wasm(Pin),
}

fn host_route(
    locked: &str,
    kinds: &[Kind],
    stock: Option<&str>,
    bundle: Option<Pin>,
) -> Result<HostRoute> {
    if let Some(pin) = bundle.filter(|pin| pin.host_sha256 == locked) {
        return Ok(HostRoute::Wasm(pin));
    }
    if kinds.contains(&Kind::Wasm) {
        return Err(format!(
            "locked Wasm host SHA-256 {locked} has no matching built-in Wasm bundle pin; use a matching SDK"
        ));
    }
    if stock == Some(locked) {
        return Ok(HostRoute::Stock);
    }
    Err(format!(
        "locked host SHA-256 {locked} matches neither the trusted stock host nor the built-in Wasm bundle pin; use a matching SDK"
    ))
}

fn wait_host(mut child: Child) -> Result<u8> {
    let status = child.wait().map_err(|e| format!("waiting for host: {e}"))?;
    Ok(status
        .code()
        .and_then(|code| code.try_into().ok())
        .unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const WASM: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn bundle_pin() -> Pin {
        Pin {
            schema: 2,
            target: TARGET.into(),
            host_abi: abi(),
            bytes: 64,
            sha256: "3".repeat(64),
            host_sha256: WASM.into(),
            source: None,
        }
    }

    #[test]
    fn matching_bundle_pin_takes_precedence_over_stock() {
        assert!(matches!(
            host_route(WASM, &[Kind::Wasm], Some(WASM), Some(bundle_pin())).unwrap(),
            HostRoute::Wasm(_)
        ));
    }

    #[test]
    fn stock_lock_uses_the_independently_pinned_stock_host() {
        assert!(matches!(
            host_route(STOCK, &[Kind::Native], Some(STOCK), Some(bundle_pin())).unwrap(),
            HostRoute::Stock
        ));
    }

    #[test]
    fn unpinned_wasm_lock_is_refused() {
        let error = host_route(WASM, &[Kind::Wasm], Some(STOCK), None).unwrap_err();
        assert!(error.contains("built-in Wasm bundle pin"));
    }

    #[test]
    fn wasm_lock_cannot_use_an_equal_stock_pin_without_a_bundle() {
        let error = host_route(WASM, &[Kind::Wasm], Some(WASM), None).unwrap_err();
        assert!(error.contains("no matching built-in Wasm bundle pin"));
    }
}
