// SPDX-License-Identifier: GPL-3.0-only
use sco_package::wasm_bundle::{self as bundle, Release, ARCHIVE, INDEX, NOTICES, TARGETS};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

type Result<T, E = String> = std::result::Result<T, E>;
const HOST: &str = "sco-host-headless";
const FEATURES: &str = "sco-host-headless/wasm,sco-host-headless/synthetic";
const ADAPTER: &str = "sco-plugin-wasm";
const USAGE: &str = "cargo xtask wasm-bundle --target <x86_64-pc-windows-msvc|x86_64-unknown-linux-gnu> --out <new-directory> [--source <HTTPS-URL>] [--timings]";

#[derive(Deserialize)]
struct Metadata {
    target_directory: PathBuf,
    build_directory: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    source: Option<String>,
    repository: Option<String>,
    license: Option<String>,
    license_file: Option<PathBuf>,
}

fn command(mut cmd: Command, stage: &str) -> Result<Vec<u8>> {
    let output = cmd.output().map_err(|e| format!("{stage}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{stage}: {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output.stdout)
}

fn git(workspace: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut git = Command::new("git");
    git.current_dir(workspace).args(args);
    command(git, "reading committed source identity")
}

fn metadata(workspace: &Path, target: &str) -> Result<Metadata> {
    let mut cargo = Command::new(super::cargo_path());
    cargo.current_dir(workspace).args([
        "metadata",
        "--locked",
        "--format-version",
        "1",
        "--filter-platform",
        target,
        "--features",
        FEATURES,
    ]);
    serde_json::from_slice(&command(cargo, "resolving exact Cargo graph")?)
        .map_err(|e| e.to_string())
}

fn reproducible_flags(workspace: &Path, target: &str, metadata: &Metadata) -> OsString {
    let mut args = Vec::new();
    let mut remap = |path: &Path, replacement: &str| {
        let path = path.to_string_lossy();
        args.push(format!("--remap-path-prefix={path}={replacement}"));
        #[cfg(windows)]
        {
            let plain = path.strip_prefix(r"\\?\").unwrap_or(&path);
            if plain != path {
                args.push(format!("--remap-path-prefix={plain}={replacement}"));
            }
            for spelling in [plain.replace('\\', "/"), plain.replace('/', "\\")] {
                if spelling != plain {
                    args.push(format!("--remap-path-prefix={spelling}={replacement}"));
                }
            }
        }
    };
    remap(workspace, "/src/sco-core");
    let cargo_home = env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|p| PathBuf::from(p).join(".cargo"))
    });
    if let Some(home) = cargo_home {
        remap(&home, "/src/cargo");
    }
    // Generated Rust under OUT_DIR can retain source locations in release builds.
    // Keep the paths stable even when the compilation and artifacts use separate roots.
    remap(&metadata.target_directory, "/build/sco-target");
    if metadata.build_directory != metadata.target_directory {
        remap(&metadata.build_directory, "/build/sco-intermediate");
    }
    if target == TARGETS[0] {
        args.push("-Clink-arg=/Brepro".into());
        // Unoptimized Cranelift needs a larger native compilation stack than
        // the MSVC default. This does not change Wasmtime's guest stack limit.
        args.push("-Clink-arg=/STACK:8388608".into());
    }
    args.join("\u{1f}").into()
}

fn build(
    workspace: &Path,
    target: &str,
    metadata: &Metadata,
    timings: bool,
) -> Result<(PathBuf, BTreeSet<String>)> {
    let mut cargo = Command::new(super::cargo_path());
    cargo.current_dir(workspace).arg("build");
    if timings {
        cargo.arg("--timings");
    }
    let mut child = cargo
        .args([
            "--locked",
            "--profile",
            if target == TARGETS[0] {
                "wasm-host-msvc"
            } else {
                "wasm-host"
            },
            "--target",
            target,
            "-p",
            HOST,
            "--features",
            FEATURES,
            "--bin",
            "sco-host",
            "--message-format=json-render-diagnostics",
        ])
        .env(
            "CARGO_ENCODED_RUSTFLAGS",
            reproducible_flags(workspace, target, metadata),
        )
        .env_remove("RUSTFLAGS")
        .env("CARGO_INCREMENTAL", "0")
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting locked host build: {e}"))?;
    let mut ids = BTreeSet::new();
    let mut executable = None;
    let stdout = child.stdout.take().expect("piped build JSON");
    let messages = (|| {
        for line in BufReader::new(stdout).lines() {
            let line = line.map_err(|e| e.to_string())?;
            let value: serde_json::Value = serde_json::from_str(&line)
                .map_err(|e| format!("reading Cargo build message: {e}"))?;
            if value["reason"] != "compiler-artifact" {
                continue;
            }
            let id = value["package_id"]
                .as_str()
                .ok_or("Cargo artifact missing package ID")?;
            ids.insert(id.to_owned());
            if value["target"]["name"] == "sco-host" {
                if let Some(path) = value["executable"].as_str() {
                    executable = Some(PathBuf::from(path));
                }
            }
        }
        Ok::<(), String>(())
    })();
    let status = child
        .wait()
        .map_err(|e| format!("waiting for host build: {e}"))?;
    messages?;
    if !status.success() {
        return Err(format!("locked Wasm host build failed: {status}"));
    }
    Ok((
        executable.ok_or("Cargo did not emit the Wasm-enabled sco-host executable")?,
        ids,
    ))
}

fn notices(workspace: &Path, output: &Path, packages: &[&Package], wasmtime: &str) -> Result<()> {
    let mut out = BufWriter::new(File::create_new(output).map_err(|e| e.to_string())?);
    let mut groups = BTreeMap::<String, Vec<u8>>::new();
    writeln!(
        out,
        "SCO opt-in Wasm host: locked Cargo build dependency notices\n"
    )
    .map_err(|e| e.to_string())?;
    for package in packages {
        let expression = package
            .license
            .as_deref()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                format!(
                    "no licence expression for {} {}",
                    package.name, package.version
                )
            })?;
        let dir = package
            .manifest_path
            .parent()
            .ok_or("Cargo manifest has no parent")?;
        let mut files = BTreeMap::new();
        if package.source.is_none() {
            if !dir
                .canonicalize()
                .map_err(|e| e.to_string())?
                .starts_with(workspace)
                || expression != "GPL-3.0-only"
            {
                return Err(format!("unexpected local package {}", package.name));
            }
            files.insert("SCO/LICENSE".into(), workspace.join("LICENSE"));
        } else {
            if let Some(license) = &package.license_file {
                let path = dir.join(license);
                let name = path
                    .strip_prefix(dir)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or_else(|| format!("invalid explicit notice for {}", package.name))?;
                files.insert(name.replace('\\', "/"), path);
            }
            for entry in dir.read_dir().map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE"]
                    .iter()
                    .any(|p| name.to_ascii_uppercase().starts_with(p))
                    && entry.file_type().map_err(|e| e.to_string())?.is_file()
                {
                    files.insert(name, entry.path());
                }
            }
            let upstream = package.repository.as_deref().is_some_and(|url| {
                url == "https://github.com/bytecodealliance/wasmtime"
                    || url.starts_with("https://github.com/bytecodealliance/wasmtime/tree/")
            }) || matches!(
                package.name.as_str(),
                "cranelift-assembler-x64"
                    | "cranelift-assembler-x64-meta"
                    | "wasmtime-internal-core"
            );
            if files.is_empty() && expression == "Apache-2.0 WITH LLVM-exception" && upstream {
                // Some workspace crates omit the shared upstream text from their tarballs.
                let path =
                    workspace.join(format!("platform/notices/wasmtime-{wasmtime}-LICENSE.txt"));
                files.insert("Wasmtime upstream workspace LICENSE".into(), path);
            }
        }
        if files.is_empty() {
            return Err(format!(
                "missing locked licence notices for {} {} ({expression})",
                package.name, package.version
            ));
        }
        writeln!(
            out,
            "{} {} | {} | {expression}",
            package.name,
            package.version,
            package.source.as_deref().unwrap_or("SCO workspace")
        )
        .map_err(|e| e.to_string())?;
        for (name, path) in files {
            let bytes = fs::read(&path)
                .map_err(|e| format!("notice {} for {}: {e}", name, package.name))?;
            if bytes.is_empty() {
                return Err(format!("empty notice {name} for {}", package.name));
            }
            let digest = sco_package::sha256_bytes(&bytes);
            writeln!(out, "  {name}: SHA-256 {digest}").map_err(|e| e.to_string())?;
            groups.entry(digest).or_insert(bytes);
        }
    }
    for (digest, content) in groups {
        writeln!(out, "\n=== SHA-256 {digest} ===")
            .and_then(|()| out.write_all(&content))
            .and_then(|()| writeln!(out))
            .map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}

pub(super) fn run(workspace: &Path, args: &[OsString]) -> Result<()> {
    let (mut target, mut output, mut source) = (None, None, None);
    let mut timings = false;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        if flag == "--timings" && !timings {
            timings = true;
            continue;
        }
        let value = args.next().ok_or(USAGE)?;
        match flag.to_str() {
            Some("--target") if target.is_none() => target = value.to_str(),
            Some("--out") if output.is_none() => output = Some(PathBuf::from(value)),
            Some("--source") if source.is_none() => {
                source = Some(value.to_str().ok_or(USAGE)?.to_owned())
            }
            _ => return Err(USAGE.into()),
        }
    }
    let target = target.filter(|t| TARGETS.contains(t)).ok_or(USAGE)?;
    let output = std::path::absolute(output.ok_or(USAGE)?).map_err(|e| e.to_string())?;
    if output.exists() {
        return Err(format!(
            "bundle output already exists: {}",
            output.display()
        ));
    }
    let workspace = workspace.canonicalize().map_err(|e| e.to_string())?;
    let workspace = std::path::absolute(workspace).map_err(|e| e.to_string())?;
    if !git(
        &workspace,
        &["status", "--porcelain", "--untracked-files=normal"],
    )?
    .is_empty()
    {
        return Err("bundle requires a clean committed source tree, including Cargo.lock".into());
    }
    let commit =
        String::from_utf8(git(&workspace, &["rev-parse", "HEAD"])?).map_err(|e| e.to_string())?;
    let metadata = metadata(&workspace, target)?;
    let host_build_started = Instant::now();
    let (artifact, ids) = build(&workspace, target, &metadata, timings)?;
    let host_build_elapsed = host_build_started.elapsed();
    let mut packages = metadata
        .packages
        .iter()
        .filter(|p| ids.contains(&p.id))
        .collect::<Vec<_>>();
    if packages.len() != ids.len() {
        return Err(
            "Cargo metadata does not cover every package compiled into the bundle build".into(),
        );
    }
    packages.sort_unstable_by(|a, b| {
        (&a.name, &a.version, &a.source).cmp(&(&b.name, &b.version, &b.source))
    });
    let exact = |name: &str| {
        let mut matches = packages.iter().copied().filter(|p| p.name == name);
        match (matches.next(), matches.next()) {
            (Some(package), None) => Ok(package),
            _ => Err(format!("Wasm bundle requires one compiled {name}")),
        }
    };
    let adapter = exact(ADAPTER)?;
    let wasmtime = exact("wasmtime")?;
    fs::create_dir(&output).map_err(|e| format!("creating {}: {e}", output.display()))?;
    let stage = output.join("payload");
    let result = (|| {
        fs::create_dir(&stage).map_err(|e| e.to_string())?;
        fs::copy(artifact, stage.join(bundle::host_name(target))).map_err(|e| e.to_string())?;
        // Use the committed lock bytes, independent of checkout line-ending filters.
        fs::write(
            stage.join("Cargo.lock"),
            git(&workspace, &["show", "HEAD:Cargo.lock"])?,
        )
        .map_err(|e| e.to_string())?;
        notices(
            &workspace,
            &stage.join(NOTICES),
            &packages,
            &wasmtime.version,
        )?;
        let release = Release {
            bundle_version: env!("CARGO_PKG_VERSION").into(),
            target: target.into(),
            host_abi: format!("{}.{}", sco_abi::ABI_MAJOR, sco_abi::ABI_MINOR),
            adapter_crate: adapter.name.clone(),
            adapter_version: adapter.version.clone(),
            wasmtime_version: wasmtime.version.clone(),
            source_commit: commit.trim_end().into(),
        };
        let pin = bundle::create(&stage, &output.join(ARCHIVE), release, source)?;
        let json = serde_json::to_vec_pretty(&pin).map_err(|e| e.to_string())?;
        fs::write(output.join(INDEX), json).map_err(|e| e.to_string())?;
        fs::remove_dir_all(&stage).map_err(|e| e.to_string())?;
        println!(
            "Wasm host bundle {} bytes, SHA-256 {}",
            pin.bytes, pin.sha256
        );
        println!(
            "Wasm host release build ns: {}",
            host_build_elapsed.as_nanos()
        );
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(output);
    }
    result
}
