// SPDX-License-Identifier: GPL-3.0-only
use sco_contracts::{Contract, INVENTORY, KV};
use sco_package::{HostDescription, Kind, Lock, Manifest, Profile, Store, TargetReceipt};
use sco_runtime::{RunOptions, ABI_MAJOR, ABI_MINOR, NATIVE_TARGET, PLATFORM_VERSION};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::{Result, HOST};

// These are checked ABI semantics, not built-in implementations or default bindings.
pub(crate) const CONTRACTS: &[&Contract] = &[&KV, &INVENTORY];

pub(crate) fn describe() -> Result<HostDescription> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err(format!(
            "{HOST} has no target receipt outside {NATIVE_TARGET}"
        ));
    }
    let executable = std::env::current_exe().map_err(|e| format!("locating {HOST}: {e}"))?;
    Ok(HostDescription {
        target: TargetReceipt {
            host: HOST.into(),
            host_sha256: sco_package::sha256_file(&executable).map_err(|e| e.to_string())?,
            runtime: PLATFORM_VERSION.into(),
            sdk: PLATFORM_VERSION.into(),
            abi: Some(format!("{ABI_MAJOR}.{ABI_MINOR}")),
            target: NATIVE_TARGET.into(),
            game_build: None,
            kinds: vec![Kind::Native, Kind::Provider],
            protocols: BTreeMap::new(),
        },
        builtins: Vec::new(),
    })
}

pub(crate) fn replay(
    path: &Path,
    manifest: &Manifest,
    store: &Store,
) -> Result<(Lock, BTreeMap<String, String>)> {
    let lock = Lock::read(path).map_err(|e| e.to_string())?;
    let description = describe()?;
    let objects = lock
        .replay(manifest, &description.target, store, &description.builtins)
        .map_err(|e| e.to_string())?;
    Ok((lock, objects))
}

pub(crate) fn profile_options(profile: &Profile, options: &mut RunOptions) -> Result<()> {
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
    for (id, settings) in &profile.config {
        if !settings.is_empty() {
            return Err(format!(
                "no supported headless configuration for settings of {id}"
            ));
        }
    }
    Ok(())
}
