// SPDX-License-Identifier: GPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::receipt::Subcases;
use crate::support::host::{extension_row, hello, retired, FIXTURE};
use crate::support::{require, successful, workspace_root, Explain, Result, Suite};

fn cmake(cwd: &Path, args: &[&str]) -> Result<()> {
    let label = format!("cmake {}", args.join(" "));
    let explicit = std::env::var_os("CMAKE");
    let mut command = Command::new(explicit.as_deref().unwrap_or(std::ffi::OsStr::new("cmake")));
    let output = match command.args(args).current_dir(cwd).output() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && explicit.is_none() => {
            Command::new("python")
                .args(["-m", "cmake"])
                .args(args)
                .current_dir(cwd)
                .output()
        }
        other => other,
    }
    .explain(&label)?;
    successful(output, &label)?;
    Ok(())
}

fn build_c(root: &Path, example: &Path) -> Result<PathBuf> {
    let source = root.join("source");
    fs::create_dir(&source).explain("creating empty C source directory")?;
    for name in ["hello.c", "CMakeLists.txt"] {
        fs::copy(example.join(name), source.join(name)).explain(format_args!("staging {name}"))?;
    }
    let header = "sco_abi2.h";
    fs::copy(
        workspace_root().join("platform/include").join(header),
        source.join(header),
    )
    .explain("staging public ABI header")?;
    // Use the installed MSVC generator (or the active developer shell's explicit generator).
    // A common output directory keeps the verified DLL path independent of generator layout.
    let mut args = vec![
        "-S",
        "source",
        "-B",
        "build",
        "-DCMAKE_BUILD_TYPE=Release",
        "-DCMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE=out",
    ];
    if std::env::var("CMAKE_GENERATOR")
        .map_or(true, |generator| generator.starts_with("Visual Studio"))
    {
        args.extend(["-A", "x64"]);
    }
    cmake(root, &args)?;
    cmake(
        root,
        &[
            "--build", "build", "--config", "Release", "--target", "hello_c",
        ],
    )?;
    Ok(root.join("build/out/hello_c.dll"))
}

pub(super) const CASES: &[(&str, &str)] = &[
    ("c-consumer", "0"),
    ("rust-oracle", "0"),
    ("parity", "true"),
];

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut c = suite.scenario("c-plugin")?;
    let example = workspace_root().join("platform/examples/hello-c");
    let library = build_c(c.directory(), &example)?;
    c.install_built("hello-c", &example, &library)?;
    let c_report = c.run("hello-parity", FIXTURE, Default::default())?;
    let native = extension_row(&c_report, "hello-c")?;
    cases.verify_extension("c-consumer", native.result, native, || {
        retired(native, false)
    })?;

    // The oracle runs now, in another process/store, not from a saved Rust receipt.
    let mut rust = suite.scenario("c-plugin-rust-oracle")?;
    rust.install("hello-rust")?;
    let rust_report = rust.run("hello-parity", FIXTURE, Default::default())?;
    let oracle = extension_row(&rust_report, "hello-rust")?;
    cases.verify_extension("rust-oracle", oracle.result, oracle, || {
        hello(&rust_report).map(|_| ())
    })?;
    cases.verify("parity", native.observations == oracle.observations, || {
        require(
            c_report.diagnostics.is_empty() && rust_report.diagnostics.is_empty(),
            format_args!(
                "unexpected host diagnostics: C {:?}, Rust {:?}",
                c_report.diagnostics, rust_report.diagnostics
            ),
        )?;
        require(
            native.diagnostics.is_empty(),
            format_args!(
                "C observations {:?}, diagnostics {:?}; Rust observations {:?}",
                native.observations, native.diagnostics, oracle.observations
            ),
        )?;
        require(
            native.resources_disposed == 3
                && native.resources_disposed == oracle.resources_disposed,
            format_args!(
                "expected empty and both starter snapshots disposed; C {}, Rust {}",
                native.resources_disposed, oracle.resources_disposed
            ),
        )?;
        // run() checked each binding's ID, contract version and retirement against FIXTURE.
        // Compare the remaining provider input (configuration), never process-local owner tokens.
        for provider in &rust_report.providers {
            let actual = c_report
                .providers
                .iter()
                .find(|p| p.interface == provider.interface);
            require(
                actual.map(|p| &p.configuration) == Some(&provider.configuration),
                format_args!("{} configuration differed between C and Rust", provider.id),
            )?;
        }
        Ok(())
    })?;
    Ok(format!(
        "Isolated C11/MSVC build; installed C {} and Rust {} matched {:?}; ABI result {}, {} snapshots disposed each, both retired and unloaded.",
        native.digest, oracle.digest, native.observations, native.result, native.resources_disposed
    ))
}
