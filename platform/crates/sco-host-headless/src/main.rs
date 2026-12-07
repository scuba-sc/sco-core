// SPDX-License-Identifier: GPL-3.0-only
//! Explicit, one-run development host. Nothing in the install root is discovered by scanning.
mod locked;

use sco_package::{read_manifest, Manifest, Store};
use sco_runtime::{RunOptions, RunReport, Selection};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HOST: &str = "sco-host";
const USAGE: &str = "sco-host --describe-target\nsco-host --profile <sco-extension.toml> --install-root <directory> (--lock <sco.lock.json> | --lab-selection <selection.json>) --report <report.json> [--admit-native <digest>]... [--deny-capability <extension-id>:<interface-id>]...";

type Result<T, E = String> = std::result::Result<T, E>;

// The runtime rejects overlapping runs in one process; these unit cases exercise it serially.
#[cfg(test)]
static TEST_RUNTIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

enum GraphInput {
    Lock(PathBuf),
    LabSelection(PathBuf),
}

struct Launch {
    profile: PathBuf,
    store: PathBuf,
    graph: GraphInput,
    report: PathBuf,
    options: RunOptions,
}

fn arguments(mut args: impl Iterator<Item = OsString>) -> Result<Launch> {
    let mut paths = BTreeMap::new();
    let mut options = RunOptions::default();
    while let Some(flag) = args.next() {
        let flag = flag.into_string().map_err(|_| "non-UTF-8 option name")?;
        let value = args
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("missing value after {flag}"))?;
        match flag.as_str() {
            "--profile" | "--install-root" | "--lock" | "--lab-selection" | "--report" => {
                if paths.insert(flag.clone(), PathBuf::from(value)).is_some() {
                    return Err(format!("duplicate {flag}"));
                }
            }
            "--admit-native" => {
                let digest = value.into_string().map_err(|_| "non-UTF-8 digest")?;
                if digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    || !options.trusted_native.insert(digest)
                {
                    return Err(
                        "native admission requires a distinct lowercase SHA-256 digest".into(),
                    );
                }
            }
            "--deny-capability" => {
                let value = value.to_str().ok_or("non-UTF-8 capability denial")?;
                let (owner, interface) = value
                    .split_once(':')
                    .ok_or("expected --deny-capability extension-id:interface-id")?;
                if owner.is_empty()
                    || interface.is_empty()
                    || !options
                        .denied_capabilities
                        .entry(owner.into())
                        .or_default()
                        .insert(interface.into())
                {
                    return Err(format!("empty or duplicate denial {value}"));
                }
            }
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let graph = match (paths.remove("--lock"), paths.remove("--lab-selection")) {
        (Some(path), None) => GraphInput::Lock(path),
        (None, Some(path)) => GraphInput::LabSelection(path),
        _ => return Err("supply exactly one of --lock or --lab-selection".into()),
    };
    let mut take = |name| paths.remove(name).ok_or_else(|| format!("missing {name}"));
    Ok(Launch {
        profile: take("--profile")?,
        store: take("--install-root")?,
        graph,
        report: take("--report")?,
        options,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabSelection {
    schema: u32,
    #[serde(deserialize_with = "unique_objects")]
    objects: BTreeMap<String, String>,
}

fn unique_objects<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Objects;
    impl<'de> Visitor<'de> for Objects {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a bounded map of unique selected IDs to digest pins")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut objects = BTreeMap::new();
            while let Some((id, digest)) = map.next_entry::<String, String>()? {
                if objects.len() == 1024 {
                    return Err(A::Error::custom(
                        "object count exceeds the 1024-owner limit",
                    ));
                }
                if objects.insert(id, digest).is_some() {
                    return Err(A::Error::custom("duplicate selected object ID"));
                }
            }
            Ok(objects)
        }
    }
    deserializer.deserialize_map(Objects)
}

fn lab_selection(path: &Path) -> Result<LabSelection> {
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let file =
        File::open(path).map_err(|e| format!("opening selection {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len > MAX_BYTES {
        return Err("selection exceeds 16 MiB".into());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    BufReader::new(file)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("selection exceeds 16 MiB".into());
    }
    let selected: LabSelection = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid selection {}: {e}", path.display()))?;
    if selected.schema != 1 {
        return Err(format!(
            "unsupported development selection schema {}",
            selected.schema
        ));
    }
    Ok(selected)
}

fn execute(launch: &mut Launch, manifest: &Manifest) -> Result<RunReport> {
    let profile = manifest
        .profile
        .as_ref()
        .ok_or("--profile does not name a profile package")?;
    let store = Store::new(&launch.store);
    // Choose by explicit CLI mode, never by filename, JSON shape or a failed lock read/replay.
    let (objects, lock) = match &launch.graph {
        GraphInput::Lock(path) => {
            let (lock, objects) = locked::replay(path, manifest, &store)?;
            (objects, Some(lock))
        }
        GraphInput::LabSelection(path) => (lab_selection(path)?.objects, None),
    };
    let builtins = locked::providers(profile, lock.as_ref(), &mut launch.options)?;
    let selection = match &lock {
        Some(lock) => Selection::Replayed {
            lock,
            objects: &objects,
        },
        None => Selection::Lab(&objects),
    };
    // SAFETY: this development host assumes an operator-controlled store and authorizes only
    // explicit digests, independently of selection. Native execution is not sandboxed.
    Ok(unsafe {
        sco_runtime::run(
            manifest,
            HOST,
            &store,
            selection,
            builtins,
            locked::CONTRACTS,
            &launch.options,
        )
    })
}

fn launch(mut input: Launch) -> Result<bool> {
    // Never replace a prior receipt or modify an input/store object as a side effect of a run.
    let parent = input
        .report
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent =
        fs::canonicalize(parent).map_err(|e| format!("report parent {}: {e}", parent.display()))?;
    let objects = input.store.join("store");
    match fs::canonicalize(&objects) {
        Ok(objects) if parent.starts_with(&objects) => {
            return Err("the run report must be outside the immutable store".into());
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!(
                "checking immutable store {}: {error}",
                objects.display()
            ));
        }
        _ => {}
    }
    let mut output = BufWriter::new(
        File::create_new(&input.report)
            .map_err(|e| format!("creating fresh report {}: {e}", input.report.display()))?,
    );
    let report = match read_manifest(&input.profile) {
        Err(error) => {
            let mut report = RunReport::preparing("");
            report.abort(error.to_string());
            report
        }
        Ok(manifest) => execute(&mut input, &manifest).unwrap_or_else(|reason| {
            let mut report = RunReport::preparing(&manifest.plugin.id);
            report.abort(reason);
            report
        }),
    };
    serde_json::to_writer_pretty(&mut output, &report)
        .map_err(|e| format!("encoding report: {e}"))?;
    output
        .write_all(b"\n")
        .and_then(|()| output.flush())
        .map_err(|e| format!("writing report: {e}"))?;
    let stopped = report.state == "stopped";
    if !stopped {
        for diagnostic in &report.diagnostics {
            eprintln!("{diagnostic}");
        }
    }
    Ok(stopped)
}

fn print_target() -> Result<bool> {
    let description = locked::describe()?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &description)
        .map_err(|e| format!("encoding target description: {e}"))?;
    writeln!(stdout).map_err(|e| format!("writing target description: {e}"))?;
    Ok(true)
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.peek().is_some_and(|arg| arg == "--version") {
        println!("{HOST} {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let result = if args.next_if(|arg| arg == "--describe-target").is_some() {
        if args.next().is_some() {
            Err("--describe-target takes no launch options".into())
        } else {
            print_target()
        }
    } else {
        arguments(args).and_then(launch)
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{HOST}: {error}\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(flags: &[&str], path: &Path) -> Result<Launch> {
        let paths = [
            "--profile",
            "sco-extension.toml",
            "--install-root",
            ".",
            "--report",
            "report",
        ];
        arguments(
            paths.into_iter().map(OsString::from).chain(
                flags
                    .iter()
                    .flat_map(|&flag| [OsString::from(flag), path.as_os_str().to_owned()]),
            ),
        )
    }

    #[test]
    fn strict_and_lab_inputs_are_mutually_exclusive() {
        assert!(input(&["--lock", "--lab-selection"], Path::new("graph")).is_err());
        assert!(input(&[], Path::new("graph")).is_err());
    }

    #[test]
    fn a_strict_failure_never_runs_the_lab_selection() {
        let _runtime = TEST_RUNTIME.lock().unwrap();
        let manifest = toml::from_str::<Manifest>(
            "schema=1\n[plugin]\nid='empty'\nname='Empty'\nversion='1.0.0'\nkind='profile'\n\
             license='GPL-3.0-only'\n[platform]\nsdk='3.0.0'\ntarget='any'\n[profile]\nhost='sco-host'",
        ).unwrap();
        let (path, mut file) = (0..)
            .find_map(|i| {
                let path =
                    env::temp_dir().join(format!("sco-host-graph-{}-{i}.json", std::process::id()));
                match File::create_new(&path) {
                    Ok(file) => Some((path, file)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                    Err(e) => panic!("create test input: {e}"),
                }
            })
            .unwrap();
        file.write_all(br#"{ "schema":1, "objects":{} }"#).unwrap();
        drop(file);
        let run = |flag| execute(&mut input(&[flag], &path).unwrap(), &manifest);
        let strict = run("--lock").unwrap_err();
        let lab = run("--lab-selection").unwrap();
        #[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
        {
            let host = locked::describe().unwrap();
            #[cfg(not(feature = "synthetic"))]
            assert!(host.builtins.is_empty());
            #[cfg(feature = "synthetic")]
            assert_eq!(
                host.builtins
                    .iter()
                    .map(|m| m.plugin.id.as_str())
                    .collect::<Vec<_>>(),
                ["sim-fixture", "sim-seeded", "standard-kv"]
            );
            let mut bytes = sco_package::resolve(&manifest, &host.target, &[])
                .unwrap()
                .bytes()
                .unwrap();
            fs::write(&path, &bytes).unwrap();
            let report = run("--lock").unwrap();
            assert_eq!(report.state, "stopped");
            assert!(report.providers.is_empty() && report.extensions.is_empty());
            bytes.push(b'\n'); // Same graph and pins, no longer the canonical transport.
            fs::write(&path, &bytes).unwrap();
            let refused = run("--lock").unwrap_err();
            assert!(refused.contains("PKG-013"), "{refused}");
        }
        fs::remove_file(&path).unwrap();
        assert!(strict.contains("PKG-013"), "{strict}");
        assert_eq!(lab.state, "stopped");
        assert!(lab.providers.is_empty() && lab.extensions.is_empty());
    }

    #[test]
    fn duplicate_pin_cannot_select_different_bytes_for_the_same_name() {
        assert!(serde_json::from_str::<LabSelection>(
            r#"{"schema":1,"objects":{"sample":"first","sample":"second"}}"#,
        )
        .is_err());
    }
}
