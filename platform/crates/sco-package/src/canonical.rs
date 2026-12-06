// SPDX-License-Identifier: GPL-3.0-only
//! JCS for the distribution schemas: numbers are safe integers; no floating point or dates.
use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::{
    inventory, version, Kind, Manifest, PackageError, Permissions, Platform, Plugin,
    INVALID_MANIFEST,
};

pub(crate) fn bytes<T: Serialize>(value: &T, code: &'static str) -> Result<Vec<u8>, PackageError> {
    let value = serde_json::to_value(value).map_err(|e| PackageError::new(code, e.to_string()))?;
    let mut out = Vec::new();
    write(&value, &mut out, code)?;
    out.push(b'\n');
    Ok(out)
}

fn write(value: &Value, out: &mut Vec<u8>, code: &'static str) -> Result<(), PackageError> {
    match value {
        Value::Array(values) => {
            out.push(b'[');
            for (i, item) in values.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write(item, out, code)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            out.push(b'{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key)
                    .map_err(|e| PackageError::new(code, e.to_string()))?;
                out.push(b':');
                write(item, out, code)?;
            }
            out.push(b'}');
        }
        Value::Number(n) if !n.as_i64().is_some_and(|x| x.unsigned_abs() < (1 << 53)) => {
            return Err(PackageError::new(code, format!("unsafe JSON integer {n}")));
        }
        primitive => serde_json::to_writer(&mut *out, primitive)
            .map_err(|e| PackageError::new(code, e.to_string()))?,
    }
    Ok(())
}

impl Manifest {
    /// A descriptor supplied by the containing host, not an executable package or a capability grant.
    pub fn builtin_provider(
        id: &str,
        version: &str,
        target: &str,
        offers: BTreeMap<String, Vec<String>>,
    ) -> Result<Self, PackageError> {
        let m = Self {
            schema: 1,
            plugin: Plugin {
                id: id.into(),
                name: id.into(),
                version: version.into(),
                kind: Kind::Provider,
                license: "GPL-3.0-only".into(),
                entry: None,
                description: None,
            },
            platform: Platform {
                sdk: env!("CARGO_PKG_VERSION").into(),
                target: target.into(),
                abi: None,
                runtime: None,
                game_builds: None,
            },
            requires: BTreeMap::new(),
            optional: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            provides: Some(offers),
            permissions: Permissions::default(),
            external: None,
            profile: None,
        };
        m.validate_as(true)
            .map_err(|e| PackageError::new(INVALID_MANIFEST, format!("{id}: {e}")))?;
        Ok(m)
    }

    /// Semantic manifest identity is independent of TOML formatting, equivalent comparisons,
    /// set order, and the optional field serialization choices of Serde.
    pub fn normalized_hash(&self, builtin: bool) -> Result<String, PackageError> {
        self.validate_as(builtin)
            .map_err(|e| PackageError::new(INVALID_MANIFEST, format!("{}: {e}", self.plugin.id)))?;
        if let Some(profile) = &self.profile {
            for table in profile
                .config
                .values()
                .chain(std::iter::once(&profile.host_config))
            {
                let mut count = 1;
                validate_config(table, 1, &mut count)?;
            }
        }
        let mut doc = serde_json::to_value(self)
            .map_err(|e| PackageError::new(INVALID_MANIFEST, e.to_string()))?;
        for table in ["plugin", "platform", ""] {
            let value = if table.is_empty() {
                &mut doc
            } else {
                &mut doc[table]
            };
            value
                .as_object_mut()
                .expect("typed manifest table")
                .retain(|_, v| !v.is_null());
        }
        for key in ["requires", "optional", "dependencies"] {
            for (id, value) in doc[key]
                .as_object_mut()
                .expect("typed range map")
                .iter_mut()
            {
                let range = version::normalized_range(
                    value.as_str().expect("range"),
                    key != "dependencies",
                    false,
                )
                .ok_or_else(|| {
                    PackageError::new(INVALID_MANIFEST, format!("{key}.{id}: invalid range"))
                })?;
                *value = Value::String(range);
            }
        }
        for key in ["sdk", "runtime"] {
            if let Some(value) = doc["platform"].get_mut(key) {
                let range =
                    version::normalized_range(value.as_str().expect("platform range"), false, true)
                        .ok_or_else(|| {
                            PackageError::new(
                                INVALID_MANIFEST,
                                format!("platform.{key}: invalid range"),
                            )
                        })?;
                *value = Value::String(range);
            }
        }
        if let Some(builds) = doc["platform"].get_mut("game_builds") {
            builds
                .as_array_mut()
                .expect("typed set")
                .sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
        doc["permissions"]["capabilities"]
            .as_array_mut()
            .expect("typed set")
            .sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
        if let Some(map) = doc.get_mut("provides") {
            for values in map.as_object_mut().expect("typed offers").values_mut() {
                values
                    .as_array_mut()
                    .expect("typed version set")
                    .sort_unstable_by_key(|v| {
                        version::exact_interface(v.as_str().expect("version"))
                    });
            }
        }
        let mut data = Vec::new();
        write(&doc, &mut data, INVALID_MANIFEST)?;
        data.push(b'\n');
        Ok(inventory::hash(&data))
    }
}

// Programmatic manifests (including host JSON descriptors) do not pass through the TOML parser.
fn validate_config(
    table: &toml::Table,
    depth: usize,
    count: &mut usize,
) -> Result<(), PackageError> {
    for (key, value) in table {
        if !(1..=127).contains(&key.len()) || key.chars().any(char::is_control) {
            return Err(PackageError::new(
                INVALID_MANIFEST,
                format!("invalid config key {key:?}"),
            ));
        }
        config_value(value, depth + 1, count)?;
    }
    Ok(())
}
fn config_value(value: &toml::Value, depth: usize, count: &mut usize) -> Result<(), PackageError> {
    *count += 1;
    if depth > 16 || *count > 8192 {
        return Err(PackageError::new(
            INVALID_MANIFEST,
            "configuration depth/count exceeded".into(),
        ));
    }
    match value {
        toml::Value::Table(t) => validate_config(t, depth, count)?,
        toml::Value::Array(a) => {
            for v in a {
                config_value(v, depth + 1, count)?;
            }
        }
        toml::Value::Boolean(_) => {}
        toml::Value::Integer(i) if i.unsigned_abs() < (1 << 53) => {}
        toml::Value::String(s) if s.len() <= 4096 => {}
        _ => {
            return Err(PackageError::new(
                INVALID_MANIFEST,
                "invalid configuration value".into(),
            ));
        }
    }
    Ok(())
}
