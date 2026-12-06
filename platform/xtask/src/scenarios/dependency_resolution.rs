// SPDX-License-Identifier: GPL-3.0-only

use crate::receipt::Subcases;
use crate::support::{
    build::example_directory, host, install::stage_built, require, Explain, Result, ScenarioRoot,
    Suite,
};
use sco_package::{pack, read_manifest, resolve, Candidate, Installed, Lock, Store};
use std::{collections::BTreeMap, fs};

pub(super) const CASES: &[(&str, &str)] = &[
    ("canonical-lock-bytes-identical", "true"),
    ("backtracked-version", "1.0.0"),
    ("dependency-conflict", "PKG-006"),
    ("conflict-published-lock", "false"),
    ("locked-replay-order", "hello-rust,missing-required"),
];

/// The driver needs two real releases of the lexically first root. Its 2.0.0 package is a
/// distinct local fixture release of the same compiled DLL, not a claim about source rebuilds.
fn release(
    suite: &Suite,
    root: &ScenarioRoot<'_>,
    id: &'static str,
    version: &str,
    dependency: Option<(&str, &str)>,
) -> Result<Installed> {
    let project = example_directory(id);
    let dll = suite.builds.example(id, &project)?;
    let stage = root.directory().join(format!("{id}-{version}"));
    let mut manifest = stage_built(&stage, &project, &dll)?;
    manifest.plugin.version = version.into();
    if let Some((id, range)) = dependency {
        manifest.dependencies.insert(id.into(), range.into());
    }
    fs::write(
        stage.join("sco-extension.toml"),
        toml::to_string(&manifest).explain("encoding local release manifest")?,
    )
    .explain("writing release manifest")?;
    let archive = stage.with_file_name(format!(
        "{id}-{version}-{}.sco.zip",
        manifest.platform.target
    ));
    let pin = pack(&stage, &archive).explain("packing local release")?;
    Store::new(root.install_root())
        .install_archive(&archive, &pin)
        .explain("installing local release")
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let root = suite.scenario("dependency-resolution")?;
    // Ascending ID traversal tries hello-rust 2.0.0 *before* discovering missing-required's
    // additional <2.0.0 constraint. The profile also names the two actual built-ins explicitly.
    let newer = release(suite, &root, "hello-rust", "2.0.0", None)?;
    let selected = release(suite, &root, "hello-rust", "1.0.0", None)?;
    let viewer = release(
        suite,
        &root,
        "missing-required",
        "1.0.0",
        Some(("hello-rust", "<2.0.0")),
    )?;
    let host_desc = suite.description(true)?;
    let mut candidates: Vec<_> = host_desc
        .builtins
        .iter()
        .cloned()
        .map(|manifest| Candidate {
            manifest,
            pin: None,
        })
        .collect();
    for object in [&newer, &selected, &viewer] {
        candidates.push(Candidate::installed(object).explain("pinning installed local release")?);
    }
    let mut dependencies = BTreeMap::from([
        ("hello-rust", ">=1.0.0,<3.0.0"),
        ("missing-required", "1.0.0"),
        ("sim-fixture", "1.0.0"),
        ("standard-kv", "1.0.0"),
    ]);
    let providers = host::FIXTURE.iter().copied().collect();
    let profile_path = host::write_profile(
        root.directory(),
        "dependency-resolution",
        "sco-host",
        &dependencies,
        &providers,
        &Default::default(),
    )?;
    let profile = read_manifest(&profile_path).explain("reading solve profile")?;
    let first = resolve(&profile, &host_desc.target, &candidates)
        .explain("resolving local multi-release graph")?;
    candidates.reverse();
    let second = resolve(&profile, &host_desc.target, &candidates)
        .explain("resolving reversed candidate snapshot")?;
    let lock = root.directory().join("sco.lock.json");
    first
        .write_new(&lock)
        .explain("publishing exact resolved lock")?;
    let canonical = fs::read(&lock).explain("reading first lock bytes")?;
    cases.verify(
        "canonical-lock-bytes-identical",
        second.bytes().explain("encoding reversed-input lock")? == canonical,
        || {
            require(
                Lock::read(&lock).explain("reading canonical lock")? == first,
                "published lock did not round-trip to the first resolution",
            )
        },
    )?;
    let selected_node = first.packages.iter().find(|p| p.id == "hello-rust");
    let version = selected_node.map_or("not selected", |p| p.version.as_str());
    cases.verify("backtracked-version", version, || {
        require(
            selected_node.and_then(|p| p.sha256.as_deref()) == Some(selected.digest.as_str())
                && newer.digest != selected.digest,
            "late companion constraint did not select the older release's object",
        )?;
        require(
            first
                .dependencies
                .iter()
                .any(|e| e.consumer == "missing-required" && e.dependency == "hello-rust"),
            "lock omitted extension-to-extension dependency",
        )?;
        require(
            first.bindings.iter().any(|b| {
                b.consumer == "missing-required"
                    && b.interface == "game.inventory.read"
                    && b.required
                    && b.provider.as_deref() == Some("sim-fixture")
                    && b.version.as_deref() == Some("2.0")
            }),
            "lock omitted exact required capability binding",
        )?;
        require(
            first.activation_order
                == [
                    "sim-fixture",
                    "standard-kv",
                    "hello-rust",
                    "missing-required",
                ],
            format_args!(
                "incorrect prerequisite-first order: {:?}",
                first.activation_order
            ),
        )
    })?;

    let bad_dir = root.directory().join("unsatisfiable");
    fs::create_dir(&bad_dir).explain("creating separate failed-solve directory")?;
    dependencies.insert("hello-rust", "=2.0.0");
    let bad_path = host::write_profile(
        &bad_dir,
        "conflict-profile",
        "sco-host",
        &dependencies,
        &providers,
        &Default::default(),
    )?;
    let bad = read_manifest(&bad_path).explain("reading conflicting manifest")?;
    let proposed = bad_dir.join("sco.lock.json");
    let conflict = resolve(&bad, &host_desc.target, &candidates);
    let code = conflict.as_ref().map_or_else(|e| e.code(), |_| "resolved");
    let reason = match conflict.and_then(|lock| lock.write_new(&proposed)) {
        Err(error) => error.to_string(),
        Ok(()) => "resolver accepted conflicting dependency ranges and published a lock".to_owned(),
    };
    let refusal = cases.verify("dependency-conflict", code, || {
        require(
            [
                "hello-rust",
                "=2.0.0",
                "<2.0.0",
                "conflict-profile",
                "missing-required",
            ]
            .iter()
            .all(|s| reason.contains(s)),
            format_args!("wrong conflict or missing origin: {reason}"),
        )
    });
    let publication = cases.verify(
        "conflict-published-lock",
        proposed
            .try_exists()
            .explain("checking unsuccessful lock publication")?,
        || {
            require(
                fs::read(&lock).explain("checking prior lock contents")? == canonical,
                "failed solve altered the prior canonical lock",
            )
        },
    );
    refusal.and(publication)?;

    let report = root.run_locked(&profile_path, &lock, &[&selected.digest, &viewer.digest])?;
    let order = report
        .extensions
        .iter()
        .map(|e| e.id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    cases.verify("locked-replay-order", &order, || {
        let hello = host::hello(&report)?;
        let displayed = host::extension_row(&report, "missing-required")?;
        host::retired(displayed, false)?;
        host::observation(displayed, "missing-required:inventory=2")?;
        require(
            report.extensions.len() == 2,
            "host did not report exactly the two locked objects",
        )?;
        host::mapped_entry(hello, &selected)?;
        host::mapped_entry(displayed, &viewer)
    })?;
    Ok(format!(
        "Reversing the candidates reproduced {} canonical bytes; hello-rust {version} was selected instead of 2.0.0, game.inventory.read 2.0 bound to sim-fixture, and the locked host replayed {order}; the conflict neither published nor replaced a lock ({reason}).",
        canonical.len()
    ))
}
