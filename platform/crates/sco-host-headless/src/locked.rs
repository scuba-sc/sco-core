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
    let providers = if selected_builtin(profile, lock, wasm_output::ID) {
        let mut providers = providers;
        providers.push(SelectedBuiltin {
            provider: Box::new(wasm_output::OutputProvider),
            version: wasm_output::VERSION,
            configuration: BTreeMap::new(),
        });
        providers
    } else {
        providers
    };
    Ok(providers)
}

#[cfg(any(feature = "synthetic", feature = "wasm"))]
fn selected_builtin(profile: &Profile, lock: Option<&Lock>, id: &str) -> bool {
    match lock {
        Some(lock) => {
            lock.providers.iter().any(|row| row.provider == id)
                && lock
                    .packages
                    .iter()
                    .any(|node| node.origin == sco_package::Origin::Builtin && node.id == id)
        }
        None => profile.providers.values().any(|provider| provider == id),
    }
}

fn component_config(lock: Option<&Lock>, id: &str) -> bool {
    cfg!(feature = "wasm")
        && lock.is_some_and(|lock| {
            lock.packages
                .iter()
                .any(|package| package.id == id && package.kind == Kind::Wasm)
        })
}

#[cfg(all(test, feature = "wasm", windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use sco_package::{pack, read_manifest, resolve, Candidate, Origin};
    use std::fs;

    #[test]
    fn locked_output_uses_archive_when_its_id_shadows_the_builtin() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("sco-output-lock-{}-{stamp}", std::process::id()));
        let stage = root.join("package");
        fs::create_dir_all(stage.join("payload")).unwrap();
        // The resolver/store treat the payload as opaque. This test never executes it.
        fs::write(stage.join("payload/output.dll"), b"archive output fixture").unwrap();
        fs::write(
            stage.join("sco-extension.toml"),
            r#"schema = 1
[plugin]
id = "host-plugin-output"
name = "Archive output"
kind = "provider"
version = "1.0.0"
license = "GPL-3.0-only"
entry = "payload/output.dll"
[platform]
sdk = "3.0.0"
target = "windows-x86_64"
abi = "2.0"
[provides]
"sco.plugin.output" = ["1.0"]
"#,
        )
        .unwrap();
        let path = root.join("sco-extension.toml");
        fs::write(
            &path,
            r#"schema = 1
[plugin]
id = "output-test"
name = "Output test"
kind = "profile"
version = "1.0.0"
license = "GPL-3.0-only"
[platform]
sdk = "3.0.0"
target = "any"
[dependencies]
host-plugin-output = "1.0.0"
[profile]
host = "sco-host"
[profile.providers]
"sco.plugin.output@1" = "host-plugin-output"
"#,
        )
        .unwrap();
        let manifest = read_manifest(&path).unwrap();
        let profile = manifest.profile.as_ref().unwrap();
        let host = describe().unwrap();
        let builtin = host
            .builtins
            .iter()
            .find(|m| m.plugin.id == wasm_output::ID)
            .unwrap();
        let unpinned = Candidate {
            manifest: builtin.clone(),
            pin: None,
        };
        let store = Store::new(root.join("install"));
        let archive = root.join("output.sco.zip");
        let pin = pack(&stage, &archive).unwrap();
        let installed =
            Candidate::installed(&store.install_archive(&archive, &pin).unwrap()).unwrap();
        let choose =
            |lock: Option<&Lock>| providers(profile, lock, &mut RunOptions::default()).unwrap();
        for (candidate, origin) in [(unpinned, Origin::Builtin), (installed, Origin::Archive)] {
            let lock = resolve(&manifest, &host.target, &[candidate]).unwrap();
            assert_eq!(lock.packages[0].origin, origin);
            let objects = lock
                .replay(&manifest, &host.target, &store, &host.builtins)
                .unwrap();
            assert_eq!(
                objects.get(wasm_output::ID),
                (origin == Origin::Archive).then_some(&pin.sha256)
            );
            let providers = choose(Some(&lock));
            if origin == Origin::Builtin {
                let [output] = providers.as_slice() else {
                    panic!("missing locked builtin")
                };
                assert_eq!(output.provider.id(), wasm_output::ID);
            } else {
                assert!(
                    providers.is_empty(),
                    "archive was shadowed by an injected builtin"
                );
            }
        }
        let providers = choose(None);
        let [output] = providers.as_slice() else {
            panic!("missing lab builtin")
        };
        assert_eq!(output.provider.id(), wasm_output::ID);
        fs::remove_dir_all(root).unwrap();
    }
}
