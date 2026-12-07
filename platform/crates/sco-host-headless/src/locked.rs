// SPDX-License-Identifier: GPL-3.0-only
#[cfg(feature = "synthetic")]
mod synthetic;

use sco_contracts::{Contract, INVENTORY, KV};
use sco_package::{HostDescription, Kind, Lock, Manifest, Profile, Store, TargetReceipt};
#[cfg(feature = "wasm")]
use sco_runtime::wasm_output;
use sco_runtime::{RunOptions, SelectedBuiltin, ABI_MAJOR, ABI_MINOR, PLATFORM_VERSION};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::{Result, HOST};

// Contracts describe ABI semantics; registering a contract does not select a provider.
pub(crate) const CONTRACTS: &[&Contract] = &[
    &KV,
    &INVENTORY,
    #[cfg(feature = "wasm")]
    &wasm_output::CONTRACT,
];
pub(crate) const TARGET: &str = if cfg!(windows) {
    "windows-x86_64"
} else {
    "linux-x86_64"
};

pub(crate) fn describe() -> Result<HostDescription> {
    if !cfg!(all(
        any(windows, target_os = "linux"),
        target_arch = "x86_64"
    )) {
        return Err(format!("{HOST} has no target receipt for this platform"));
    }
    let executable = std::env::current_exe().map_err(|e| format!("locating {HOST}: {e}"))?;
    #[cfg(feature = "synthetic")]
    let builtins = synthetic::offers()?;
    #[cfg(not(feature = "synthetic"))]
    let builtins = Vec::new();
    #[cfg(feature = "wasm")]
    let builtins = {
        let mut offers = builtins;
        let output = &wasm_output::CONTRACT;
        offers.push(
            Manifest::builtin_provider(
                wasm_output::ID,
                wasm_output::VERSION,
                TARGET,
                BTreeMap::from([(
                    output.id.into(),
                    vec![format!("{}.{}", output.major, output.minor)],
                )]),
            )
            .map_err(|error| error.to_string())?,
        );
        offers
    };
    Ok(HostDescription {
        target: TargetReceipt {
            host: HOST.into(),
            host_sha256: sco_package::sha256_file(&executable).map_err(|e| e.to_string())?,
            runtime: PLATFORM_VERSION.into(),
            sdk: PLATFORM_VERSION.into(),
            abi: Some(format!("{ABI_MAJOR}.{ABI_MINOR}")),
            target: TARGET.into(),
            game_build: None,
            kinds: [
                cfg!(windows).then_some(Kind::Native),
                Some(Kind::Provider),
                cfg!(feature = "wasm").then_some(Kind::Wasm),
            ]
            .into_iter()
            .flatten()
            .collect(),
            protocols: BTreeMap::new(),
        },
        builtins,
    })
}

pub(crate) fn replay(
    path: &Path,
    manifest: &Manifest,
    store: &Store,
) -> Result<(Lock, BTreeMap<String, String>)> {
    let lock = Lock::read(path).map_err(|e| e.to_string())?;
    #[cfg(not(feature = "wasm"))]
    if lock
        .packages
        .iter()
        .any(|package| package.kind == Kind::Wasm)
    {
        return Err(sco_package::wasm_bundle::ENABLE_HINT.into());
    }
    let description = describe()?;
    let objects = lock
        .replay(manifest, &description.target, store, &description.builtins)
        .map_err(|e| e.to_string())?;
    Ok((lock, objects))
}

pub(crate) fn providers(
    profile: &Profile,
    lock: Option<&Lock>,
    options: &mut RunOptions,
) -> Result<Vec<SelectedBuiltin>> {
    for (key, value) in &profile.host_config {
        if key != "retire_after_ready" {
            return Err(format!("unknown {HOST} setting {key}"));
        }
        let ids = value
            .as_array()
            .ok_or("retire_after_ready must be an array of selected provider IDs")?;
        let mut seen = BTreeSet::new();
        for id in ids {
            let id = id
                .as_str()
                .ok_or("retire_after_ready provider ID must be a string")?;
            if !seen.insert(id) {
                return Err(format!("duplicate retire_after_ready provider {id}"));
            }
            options.retire_after_ready.push(id.to_owned());
        }
    }
    #[cfg(feature = "synthetic")]
    let providers = synthetic::selected(profile, lock)?;
    #[cfg(not(feature = "synthetic"))]
    let providers = {
        if let Some((id, _)) = profile
            .config
            .iter()
            .find(|(id, settings)| !settings.is_empty() && !component_config(lock, id))
        {
            return Err(format!(
                "no supported headless configuration for settings of {id}"
            ));
        }
        Vec::new()
    };
    #[cfg(feature = "wasm")]
    let providers = if profile.providers.values().any(|id| id == wasm_output::ID) {
        let mut providers = providers;
        providers.push(SelectedBuiltin {
            provider: Box::new(wasm_output::OutputProvider::default()),
            version: wasm_output::VERSION,
            configuration: BTreeMap::new(),
        });
        providers
    } else {
        providers
    };
    Ok(providers)
}

fn component_config(lock: Option<&Lock>, id: &str) -> bool {
    cfg!(feature = "wasm")
        && lock.is_some_and(|lock| {
            lock.packages
                .iter()
                .any(|package| package.id == id && package.kind == Kind::Wasm)
        })
}
