// SPDX-License-Identifier: GPL-3.0-only

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

use sco_contracts::{
    inventory, Handle, ResultCode, CAPABILITY_MISSING, INVENTORY, OK, PERMISSION_DENIED, RETIRED,
};
use sco_kernel::{Kernel, Usage};
use sco_package::{sha256_file, Kind};
use sco_plugin_wasm::{AcquireError, ComponentEngine, Prepared, Trap, WasmPlugin};
use sco_runtime::{retire_owner, stage_provider};
use sco_sim::{Inventory, COMPARISON_SEED};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::support::{self, require, successful, Explain, Failure, Result, Suite};

const GUEST: &str = "hello-wasm";
const TARGET: &str = "wasm32-wasip2";
const CALLS: u32 = 32;

#[derive(Serialize)]
struct ProviderCase {
    recipe: &'static str,
    seed: Option<u64>,
    ready_counts: u32,
    publication_absence: ResultCode,
    owner_denial: ResultCode,
    method_denial: ResultCode,
    retired_call: ResultCode,
    retained_resources: usize,
    swept_after_fuel_trap: usize,
    swept_after_epoch_trap: usize,
}

#[derive(Serialize)]
struct Report {
    schema: u32,
    lane: &'static str,
    source_commit: String,
    source_tree: String,
    source_state: &'static str,
    target: &'static str,
    component_sha256: String,
    package_sha256: String,
    world_sha256: String,
    inventory_wit_sha256: String,
    rebuilt_component_identical: bool,
    providers: [ProviderCase; 2],
}

pub(crate) fn run(path: Option<&Path>) -> std::result::Result<(), String> {
    qualify(path).map_err(|error| error.to_string())
}

fn build_guest(example: &Path, target: &Path) -> Result<()> {
    let output = Command::new(crate::cargo_path())
        .current_dir(example)
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            TARGET,
            "--target-dir",
        ])
        .arg(target)
        .output()
        .explain("building the locked standalone Wasm guest")?;
    successful(output, "building the locked standalone Wasm guest")?;
    Ok(())
}

fn qualify(path: Option<&Path>) -> Result<()> {
    let suite = Suite::new()?;
    let before = crate::pilot::source()?;
    let example = support::workspace_root().join("platform/examples/hello-wasm");
    let mut scenario = suite.scenario("wasm-qualification")?;
    let target_a = scenario.directory().join("guest-a");
    let target_b = scenario.directory().join("guest-b");
    let library = Path::new(TARGET).join("release/hello_wasm.wasm");
    build_guest(&example, &target_a)?;
    build_guest(&example, &target_b)?;
    let entry_a = target_a.join(&library);
    let digest = sha256_file(&entry_a).explain("identifying the first component")?;
    let rebuild =
        sha256_file(&target_b.join(library)).explain("identifying the second component")?;
    require(
        digest == rebuild,
        "separate locked build roots produced different components",
    )?;
    scenario.install_built(GUEST, &example, &entry_a)?;
    for dir in [&target_a, &target_b, &scenario.directory().join(GUEST)] {
        fs::remove_dir_all(dir).explain("removing private guest build or staging inputs")?;
    }
    let object = scenario.object(GUEST)?;
    require(
        object.manifest.plugin.kind == Kind::Wasm,
        "installed fixture is not Wasm",
    )?;
    let manifest = &object.manifest;
    let archive = scenario.directory().join(format!(
        "{}-{}-{}.sco.zip",
        manifest.plugin.id, manifest.plugin.version, manifest.platform.target
    ));
    fs::remove_file(archive).explain("removing the private component archive")?;
    let entry = object
        .entry
        .as_deref()
        .ok_or_else(|| Failure::new("installed guest has no entry"))?;
    let bytes = fs::read(entry).explain("reading the verified installed component")?;
    require(
        format!("{:x}", Sha256::digest(&bytes)) == digest,
        "installed component differs from the independent build",
    )?;
    let engine = ComponentEngine::new().explain("creating the metered engine")?;
    let prepared = engine
        .prepare(&bytes)
        .explain("validating and linking the installed world")?;
    let providers = [
        provider_case(&prepared, Inventory::fixture())?,
        provider_case(&prepared, Inventory::seeded(COMPARISON_SEED))?,
    ];
    let source_state = before.state_with(&crate::pilot::source()?);
    let report = Report {
        schema: 1,
        lane: "experimental_wasmtime_synthetic_inventory",
        source_commit: before.commit,
        source_tree: before.tree,
        source_state,
        target: TARGET,
        component_sha256: digest,
        package_sha256: object.digest.clone(),
        world_sha256: sha256_file(&example.join("wit/benchmark.wit"))
            .explain("hashing the WIT world")?,
        inventory_wit_sha256: sha256_file(&example.join("wit/deps/inventory/inventory.wit"))
            .explain("hashing the inventory WIT package")?,
        rebuilt_component_identical: true,
        providers,
    };
    let default = suite.builds.target_dir().join("wasm-qualification.json");
    let path = path.unwrap_or(&default);
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir).explain("creating the qualification report directory")?;
    }
    let file = File::create(path).explain("creating the qualification report")?;
    serde_json::to_writer_pretty(file, &report).explain("writing the qualification report")?;
    println!("Experimental Wasm: both inventory providers passed; candidate route only");
    Ok(())
}

fn owner(kernel: &Kernel, label: &str, grants: &[&str]) -> Result<Handle> {
    let owner = kernel
        .create_owner(label, grants, &[])
        .explain("creating guest owner")?;
    kernel
        .begin_activation(owner)
        .explain("beginning guest activation")?;
    Ok(owner)
}

// Use the host's scoped checked dispatch even though this fixture has no native module.
fn callback<T>(kernel: &Kernel, owner: Handle, call: impl FnOnce() -> T) -> Result<T> {
    let mut observed = None;
    let result = kernel.invoke_callback(owner, || {
        observed = Some(call());
        OK
    });
    require(
        result.code == OK,
        format_args!("HOST callback was refused: {}", result.code),
    )?;
    observed.ok_or_else(|| Failure::new("HOST callback did not enter the guest route"))
}

fn refuse(
    kernel: &Kernel,
    prepared: &Prepared<'_>,
    label: &str,
    grants: &[&str],
    expected: ResultCode,
) -> Result<ResultCode> {
    let denied = owner(kernel, label, grants)?;
    let result = callback(kernel, denied, || prepared.instantiate(kernel, denied))?;
    let code = match result {
        Ok(_) => {
            return Err(Failure::new(format_args!(
                "unexpected component admission: {label}"
            )))
        }
        Err(error) => error
            .downcast_ref::<AcquireError>()
            .map(|e| e.0)
            .ok_or_else(|| {
                Failure::new(format_args!(
                    "{label}: no typed acquisition outcome: {error}"
                ))
            })?,
    };
    require(
        code == expected && kernel.usage(denied) == Usage::default(),
        format_args!("{label}: acquire returned {code}; wanted {expected} and no owner entries"),
    )?;
    retire(kernel, denied)?;
    Ok(code)
}

fn start<'a>(
    kernel: &Kernel,
    prepared: &Prepared<'a>,
    label: &str,
) -> Result<(Handle, WasmPlugin<'a>)> {
    let handle = owner(kernel, label, &[INVENTORY.id])?;
    let mut guest = callback(kernel, handle, || prepared.instantiate(kernel, handle))?
        .explain("instantiating the metered inventory world")?;
    callback(kernel, handle, || guest.activate())?
        .explain("calling component activate")?
        .explain("inventory WIT value and lifetime oracle")?;
    kernel
        .commit(handle)
        .explain("committing component owner")?;
    let (references, memory) = guest.live_state();
    require(
        references >= 2 && memory != 0 && kernel.usage(handle).resources == 2,
        "the component did not retain both real resources and linear memory",
    )?;
    Ok((handle, guest))
}

fn retire(kernel: &Kernel, owner: Handle) -> Result<()> {
    // SAFETY: these lab owners have no unmanaged threads or private native callbacks. The
    // provider's stable box outlives the kernel and remains until both guests retire.
    unsafe { retire_owner(kernel, owner, None) }
        .map_err(|(stage, code, detail)| Failure::new(format_args!("{stage}: {code}: {detail}")))?;
    require(
        kernel.usage(owner) == Usage::default(),
        "owner retained kernel entries",
    )
}

fn fault(kernel: &Kernel, prepared: &Prepared<'_>, epoch: bool) -> Result<usize> {
    let (owner, mut guest) = start(
        kernel,
        prepared,
        if epoch { "epoch-guest" } else { "fuel-guest" },
    )?;
    let result = callback(kernel, owner, || {
        if epoch {
            guest.probe_epoch()
        } else {
            guest.batch(u32::MAX, false)
        }
    })?;
    let expected = if epoch {
        Trap::Interrupt
    } else {
        Trap::OutOfFuel
    };
    let error = result
        .err()
        .ok_or_else(|| Failure::new("bounded guest loop did not trap"))?;
    require(
        error.downcast_ref::<Trap>() == Some(&expected),
        format_args!("expected {expected:?}, got {error}"),
    )?;
    let before = kernel.disposed_resources(owner);
    kernel.fault(owner, "wasm-batch", format!("{expected:?}"));
    drop(guest);
    retire(kernel, owner)?;
    let swept = kernel.disposed_resources(owner) - before;
    require(
        swept == 2,
        format_args!("guest trap swept {swept} resources, expected two"),
    )?;
    Ok(swept)
}

fn provider_case(prepared: &Prepared<'_>, provider: Inventory) -> Result<ProviderCase> {
    let mut provider = Box::new(provider);
    let kernel = Kernel::new();
    kernel
        .turn(|| {
            let publication_absence = refuse(
                &kernel,
                prepared,
                "absent",
                &[INVENTORY.id],
                CAPABILITY_MISSING,
            )?;
            let publisher = kernel
                .create_owner("fixture-provider", &[], &[(INVENTORY.id, INVENTORY.major)])
                .explain("creating the inventory provider owner")?;
            kernel
                .begin_activation(publisher)
                .explain("beginning provider activation")?;
            // SAFETY: stable boxed provider with no unmanaged threads, kept until all retirement
            // completes; even an early return drops the kernel before the provider box.
            let (publication, stage) =
                unsafe { stage_provider(&kernel, publisher, provider.as_mut()) }
                    .explain("staging the same checked provider used by native")?;
            require(
                publication != 0 && stage.code == OK,
                "provider failed to publish inventory",
            )?;
            kernel
                .commit(publisher)
                .explain("committing the provider owner")?;
            let owner_denial = refuse(&kernel, prepared, "denied", &[], PERMISSION_DENIED)?;
            let (peer, mut guest) = start(&kernel, prepared, "peer-guest")?;
            let swept_after_fuel_trap = fault(&kernel, prepared, false)?;
            let swept_after_epoch_trap = fault(&kernel, prepared, true)?;
            let ready_counts = callback(&kernel, peer, || guest.batch(CALLS, true))?
                .explain("running the healthy peer after two trapped stores")?
                .explain("reading the peer's checked COUNT result")?;
            require(
                ready_counts == 2 * CALLS,
                "the surviving guest did not reach the real provider",
            )?;
            let retained_resources = kernel.usage(peer).resources;
            kernel
                .set_method_grant(peer, INVENTORY.id, inventory::COUNT, false)
                .explain("denying COUNT on the existing owner lease")?;
            let method_denial = callback(&kernel, peer, || guest.batch(1, true))?
                .explain("running the method denial control")?
                .err()
                .ok_or_else(|| Failure::new("denied method still returned a value"))?;
            require(
                method_denial == PERMISSION_DENIED
                    && kernel.usage(peer).resources == retained_resources,
                format_args!("wrong method denial result {method_denial}"),
            )?;
            kernel
                .set_method_grant(peer, INVENTORY.id, inventory::COUNT, true)
                .explain("restoring the selected COUNT grant")?;
            retire(&kernel, publisher)?;
            let retired_call = callback(&kernel, peer, || guest.batch(1, true))?
                .explain("running the stale WIT resource control")?
                .err()
                .ok_or_else(|| Failure::new("retired provider still returned a value"))?;
            require(
                retired_call == RETIRED,
                format_args!("retired provider returned {retired_call}"),
            )?;
            drop(guest);
            retire(&kernel, peer)?;
            Ok(ProviderCase {
                recipe: provider.recipe_id(),
                seed: provider.seed(),
                ready_counts,
                publication_absence,
                owner_denial,
                method_denial,
                retired_call,
                retained_resources,
                swept_after_fuel_trap,
                swept_after_epoch_trap,
            })
        })
        .explain("entering the synthetic HOST turn")?
}
