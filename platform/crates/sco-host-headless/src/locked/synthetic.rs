// SPDX-License-Identifier: GPL-3.0-only
use std::collections::BTreeMap;

use sco_contracts::{Contract, INVENTORY, KV};
use sco_package::{Lock, Manifest, Origin, Profile};
use sco_runtime::SelectedBuiltin;

use crate::Result;

const BUILTIN_VERSION: &str = "1.0.0";

#[derive(Clone, Copy)]
enum Builtin {
    Fixture,
    Seeded,
    Kv,
}

const BUILTINS: [Builtin; 3] = [Builtin::Fixture, Builtin::Seeded, Builtin::Kv];

impl Builtin {
    const fn id(self) -> &'static str {
        match self {
            Self::Fixture => "sim-fixture",
            Self::Seeded => "sim-seeded",
            Self::Kv => "standard-kv",
        }
    }

    const fn contract(self) -> &'static Contract {
        match self {
            Self::Fixture | Self::Seeded => &INVENTORY,
            Self::Kv => &KV,
        }
    }

    fn manifest(self) -> Result<Manifest> {
        let contract = self.contract();
        Manifest::builtin_provider(
            self.id(),
            BUILTIN_VERSION,
            super::TARGET,
            BTreeMap::from([(
                contract.id.into(),
                vec![format!("{}.{}", contract.major, contract.minor)],
            )]),
        )
        .map_err(|e| e.to_string())
    }

    fn instantiate(self, profile: &Profile) -> Result<SelectedBuiltin> {
        let node = match self {
            Self::Kv => SelectedBuiltin {
                provider: Box::new(sco_services::Kv::new()),
                version: BUILTIN_VERSION,
                configuration: BTreeMap::new(),
            },
            Self::Fixture => inventory(sco_sim::Inventory::fixture()),
            Self::Seeded => {
                let value = profile
                    .config
                    .get(self.id())
                    .and_then(|table| table.get("seed"))
                    .ok_or("sim-seeded requires an explicit profile.config.sim-seeded.seed")?;
                inventory(sco_sim::Inventory::seeded(seed(value)?))
            }
        };
        let live = node.provider.contract();
        let expected = self.contract();
        if node.provider.id() != self.id()
            || (live.id, live.major, live.minor) != (expected.id, expected.major, expected.minor)
        {
            return Err(format!(
                "built-in {} does not match its host descriptor",
                self.id()
            ));
        }
        Ok(node)
    }
}

pub(super) fn offers() -> Result<Vec<Manifest>> {
    BUILTINS.into_iter().map(Builtin::manifest).collect()
}

pub(super) fn selected(profile: &Profile, lock: Option<&Lock>) -> Result<Vec<SelectedBuiltin>> {
    let selected = |builtin: Builtin| match lock {
        Some(lock) => {
            lock.providers
                .iter()
                .any(|row| row.provider == builtin.id())
                && lock
                    .packages
                    .iter()
                    .any(|node| matches!(node.origin, Origin::Builtin) && node.id == builtin.id())
        }
        None => profile.providers.values().any(|id| id == builtin.id()),
    };
    for (id, settings) in &profile.config {
        if !settings.is_empty()
            && !super::component_config(lock, id)
            && (id != Builtin::Seeded.id()
                || !selected(Builtin::Seeded)
                || settings.keys().any(|key| key != "seed"))
        {
            return Err(format!(
                "no supported headless configuration for settings of {id}"
            ));
        }
    }
    BUILTINS
        .into_iter()
        .filter(|&builtin| selected(builtin))
        .map(|builtin| builtin.instantiate(profile))
        .collect()
}

fn seed(value: &toml::Value) -> Result<u64> {
    if let Some(integer) = value.as_integer() {
        return u64::try_from(integer).map_err(|_| "seed must not be negative".into());
    }
    let text = value
        .as_str()
        .ok_or("seed must be a nonnegative integer or canonical decimal string")?;
    if text.is_empty()
        || (text.len() > 1 && text.starts_with('0'))
        || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("seed is not canonical unsigned decimal".into());
    }
    text.parse().map_err(|_| "seed exceeds u64".into())
}

fn inventory(provider: sco_sim::Inventory) -> SelectedBuiltin {
    let mut configuration = BTreeMap::from([
        ("recipe".into(), provider.recipe_id().into()),
        (
            "initial_state_sha256".into(),
            provider.initial_state_digest(),
        ),
    ]);
    if let Some(seed) = provider.seed() {
        configuration.insert("seed".into(), seed.to_string());
    }
    SelectedBuiltin {
        provider: Box::new(provider),
        version: BUILTIN_VERSION,
        configuration,
    }
}

#[cfg(test)]
mod tests {
    use super::seed;

    #[test]
    fn seed_preserves_values_beyond_json_integer_precision() {
        assert_eq!(
            seed(&toml::Value::String("18446744073709551615".into())).unwrap(),
            u64::MAX
        );
        for invalid in ["18446744073709551616", "+42", "00", "-1"] {
            assert!(seed(&toml::Value::String(invalid.into())).is_err());
        }
        assert_eq!(seed(&toml::Value::Integer(290)).unwrap(), 290);
        assert!(seed(&toml::Value::Integer(-1)).is_err());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn replay_publishes_only_the_exact_selected_builtin_and_seed() {
        use super::{selected, Manifest};
        use crate::locked::{describe, CONTRACTS};
        use crate::HOST;
        use sco_package::{resolve, Candidate, Store};
        use sco_runtime::{run, RunOptions, Selection};

        let input = r#"
schema = 1
[plugin]
id = "synthetic-policy-test"
name = "Synthetic policy test"
kind = "profile"
version = "1.0.0"
license = "GPL-3.0-only"
[platform]
sdk = "3.0.0"
target = "any"
[dependencies]
sim-seeded = "1.0.0"
[profile]
host = "sco-host"
[profile.providers]
"game.inventory.read@2" = "sim-seeded"
[profile.config.sim-seeded]
seed = "9007199254740993"
"#;
        let manifest = toml::from_str::<Manifest>(input).unwrap();
        let host = describe().unwrap();
        let candidates = host
            .builtins
            .iter()
            .cloned()
            .map(|manifest| Candidate {
                manifest,
                pin: None,
            })
            .collect::<Vec<_>>();
        let lock = resolve(&manifest, &host.target, &candidates).unwrap();
        let store = Store::new(std::env::temp_dir());
        let incompatible =
            toml::from_str::<Manifest>(&input.replace("9007199254740993", "290")).unwrap();
        assert!(lock
            .replay(&incompatible, &host.target, &store, &host.builtins)
            .unwrap_err()
            .to_string()
            .contains("PKG-014"));
        let objects = lock
            .replay(&manifest, &host.target, &store, &host.builtins)
            .unwrap();
        let providers = selected(manifest.profile.as_ref().unwrap(), Some(&lock)).unwrap();
        let _runtime = crate::TEST_RUNTIME.lock().unwrap();
        // SAFETY: The lock was replayed, and this profile selects no archive or native code.
        let report = unsafe {
            run(
                &manifest,
                HOST,
                &store,
                Selection::Replayed {
                    lock: &lock,
                    objects: &objects,
                },
                providers,
                CONTRACTS,
                &RunOptions::default(),
            )
        };
        assert_eq!(report.state, "stopped", "{:?}", report.diagnostics);
        let [provider] = report.providers.as_slice() else {
            panic!("expected one publication: {:?}", report.providers);
        };
        assert_eq!(
            (
                provider.id.as_str(),
                provider.interface.as_str(),
                provider.major,
                provider.minor,
                provider.configuration["seed"].as_str(),
            ),
            (
                "sim-seeded",
                "game.inventory.read",
                2,
                0,
                "9007199254740993"
            )
        );
        assert!(report
            .phase_trace
            .iter()
            .any(|p| p == "activate:sim-seeded"));
    }
}
