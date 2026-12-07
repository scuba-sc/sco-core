// SPDX-License-Identifier: GPL-3.0-only

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
};

use serde::{Deserialize, Serialize};
use spdx::{Expression, LicenseItem};

use crate::{fs_guard, version, PackageError, INVALID_MANIFEST};

pub(crate) const FILENAME: &str = "sco-extension.toml";
pub(crate) const MAX_BYTES: u64 = 262_144;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub plugin: Plugin,
    pub platform: Platform,
    #[serde(default)]
    pub requires: BTreeMap<String, String>,
    #[serde(default)]
    pub optional: BTreeMap<String, String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    pub provides: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub permissions: Permissions,
    pub external: Option<External>,
    pub profile: Option<Profile>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub version: String,
    pub kind: Kind,
    pub license: String,
    pub entry: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Native,
    Provider,
    Profile,
    Wasm,
    Lua,
    External,
    Data,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Platform {
    pub sdk: String,
    pub target: String,
    pub runtime: Option<String>,
    pub abi: Option<String>,
    pub game_builds: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct External {
    pub protocol: String,
    pub version: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub host: String,
    #[serde(default)]
    pub providers: BTreeMap<String, String>,
    #[serde(default)]
    pub config: BTreeMap<String, toml::Table>,
    #[serde(default)]
    pub host_config: toml::Table,
}

pub fn read_manifest(path: &Path) -> Result<Manifest, PackageError> {
    let path = fs_guard::absolute(path)?;
    if path.file_name().and_then(|s| s.to_str()) != Some(FILENAME) {
        return Err(PackageError::at(
            INVALID_MANIFEST,
            &path,
            "expected sco-extension.toml",
        ));
    }
    fs_guard::directory(
        path.parent().expect("absolute file has a parent"),
        false,
        INVALID_MANIFEST,
    )?;
    let bytes = fs_guard::read_small(&path, MAX_BYTES, INVALID_MANIFEST)?;
    parse(&bytes, &path).map(|(manifest, _)| manifest)
}

/// Returns the locally referenced notice paths along with the validated declarations.
pub(crate) fn parse(bytes: &[u8], path: &Path) -> Result<(Manifest, Vec<String>), PackageError> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(PackageError::at(
            INVALID_MANIFEST,
            path,
            "manifest exceeds 256 KiB",
        ));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|e| PackageError::at(INVALID_MANIFEST, path, e))?;
    let doc = toml_edit::ImDocument::parse(text)
        .map_err(|e| PackageError::at(INVALID_MANIFEST, path, e))?;
    // Serde structs also have a positional (array) representation; unit enums can be tagged
    // tables; TOML datetimes use a synthetic map in Serde. None is legal at these boundaries.
    let table_required = |name: &str| {
        PackageError::at(
            INVALID_MANIFEST,
            path,
            format_args!("{name} must be a TOML table"),
        )
    };
    for (name, item) in doc.iter() {
        if name != "schema" && item.as_table_like().is_none() {
            return Err(table_required(name));
        }
    }
    if doc
        .get("plugin")
        .and_then(|p| p.get("kind"))
        .is_some_and(|k| !k.is_str())
    {
        return Err(PackageError::at(
            INVALID_MANIFEST,
            path,
            "plugin.kind must be a string",
        ));
    }
    let mut root = doc.into_table();
    let mut config = BTreeMap::new();
    let mut host_config = toml::Table::new();
    if let Some(profile) = root
        .get_mut("profile")
        .and_then(toml_edit::Item::as_table_like_mut)
    {
        if profile
            .get("providers")
            .is_some_and(|v| v.as_table_like().is_none())
        {
            return Err(table_required("profile.providers"));
        }
        if let Some(item) = profile.remove("config") {
            let table = item
                .into_table()
                .map_err(|_| table_required("profile.config"))?;
            if table.len() > 256 {
                return Err(PackageError::at(
                    INVALID_MANIFEST,
                    path,
                    "profile.config exceeds 256 entries",
                ));
            }
            for (id, item) in table {
                let settings = config_table(item).ok_or_else(|| {
                    PackageError::at(
                        INVALID_MANIFEST,
                        path,
                        format_args!("invalid profile.config.{id} value or limit"),
                    )
                })?;
                config.insert(id.as_str().to_owned(), settings);
            }
        }
        if let Some(item) = profile.remove("host_config") {
            host_config = config_table(item).ok_or_else(|| {
                PackageError::at(
                    INVALID_MANIFEST,
                    path,
                    "invalid profile.host_config value or limit",
                )
            })?;
        }
    }
    let mut manifest: Manifest = toml_edit::de::from_document(toml_edit::DocumentMut::from(root))
        .map_err(|err| PackageError::at(INVALID_MANIFEST, path, err))?;
    if let Some(profile) = &mut manifest.profile {
        profile.config = config;
        profile.host_config = host_config;
    }
    let notices = manifest.validate().map_err(|detail| {
        PackageError::at(
            INVALID_MANIFEST,
            path,
            format_args!("{}: {detail}", manifest.plugin.id),
        )
    })?;
    let missing_root = manifest.profile.as_ref().and_then(|profile| {
        profile
            .providers
            .iter()
            .find(|(_, id)| !manifest.dependencies.contains_key(*id))
    });
    if let Some((key, id)) = missing_root {
        return Err(PackageError::at(
            "PKG-008",
            path,
            format_args!(
                "profile {}.providers.{key}: {id} is not a dependency root",
                manifest.plugin.id
            ),
        ));
    }
    Ok((manifest, notices))
}

fn require(condition: bool, message: impl fmt::Display) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

pub(crate) fn extension_id(id: &str) -> bool {
    (1..=127).contains(&id.len())
        && id.split(['-', '_', '.']).all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

pub(crate) fn interface_id(id: &str) -> bool {
    (3..=127).contains(&id.len())
        && id.contains('.')
        && id.split('.').all(|part| {
            let mut bytes = part.bytes();
            bytes.next().is_some_and(|b| b.is_ascii_lowercase())
                && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn display_text(s: &str, limit: usize) -> bool {
    s.len() <= limit && !s.trim().is_empty() && !s.chars().any(char::is_control)
}

// Convert TOML's actual node types, not its Serde representation: user-owned tables may contain
// any legal key, including the private sentinel that a Serde TOML value uses for datetimes.
fn config_table(item: toml_edit::Item) -> Option<toml::Table> {
    use toml_edit::{Item, Value};
    fn convert(item: Item, depth: usize, remaining: &mut usize) -> Option<toml::Value> {
        if depth > 16 || *remaining == 0 {
            return None;
        }
        *remaining -= 1;
        let item = match item.into_table() {
            Ok(table) => {
                let mut out = toml::Table::new();
                for (key, item) in table {
                    if !(1..=127).contains(&key.len()) || key.chars().any(char::is_control) {
                        return None;
                    }
                    out.insert(
                        key.as_str().to_owned(),
                        convert(item, depth + 1, remaining)?,
                    );
                }
                return Some(toml::Value::Table(out));
            }
            Err(item) => item,
        };
        match item {
            Item::Value(Value::Boolean(v)) => Some(toml::Value::Boolean(v.into_value())),
            Item::Value(Value::String(v)) if v.value().len() <= 4096 => {
                Some(toml::Value::String(v.into_value()))
            }
            Item::Value(Value::Integer(v)) if v.value().unsigned_abs() < 1_u64 << 53 => {
                Some(toml::Value::Integer(v.into_value()))
            }
            Item::Value(Value::Array(array)) => array
                .into_iter()
                .map(|v| convert(Item::Value(v), depth + 1, remaining))
                .collect::<Option<_>>()
                .map(toml::Value::Array),
            Item::ArrayOfTables(array) => array
                .into_iter()
                .map(|t| convert(Item::Table(t), depth + 1, remaining))
                .collect::<Option<_>>()
                .map(toml::Value::Array),
            _ => None,
        }
    }
    item.as_table_like()?;
    match convert(item, 1, &mut 8192)? {
        toml::Value::Table(table) => Some(table),
        _ => None,
    }
}

impl Manifest {
    fn validate(&self) -> Result<Vec<String>, String> {
        self.validate_as(false)
    }

    pub(crate) fn validate_as(&self, builtin: bool) -> Result<Vec<String>, String> {
        let plugin = &self.plugin;
        let platform = &self.platform;
        require(self.schema == 1, "schema must be the integer 1")?;
        require(extension_id(&plugin.id), "invalid plugin.id")?;
        require(display_text(&plugin.name, 128), "invalid plugin.name")?;
        require(
            plugin
                .description
                .as_deref()
                .is_none_or(|s| display_text(s, 1024)),
            "invalid plugin.description",
        )?;
        require(
            version::exact_package(&plugin.version).is_some(),
            "invalid plugin.version",
        )?;
        require(
            (1..=256).contains(&plugin.license.len()),
            "invalid plugin.license length",
        )?;
        let license = Expression::parse(&plugin.license)
            .map_err(|e| format!("invalid plugin.license: {e}"))?;
        let mut notices = Vec::new();
        for req in license.requirements() {
            if let LicenseItem::Other(reference) = &req.req.license {
                if reference.doc_ref.is_some() {
                    continue;
                }
                let path = format!("notices/{reference}.txt");
                require(
                    fs_guard::member_path(&path),
                    "plugin.license: nonportable local notice name",
                )?;
                notices.push(path);
            }
        }
        if builtin {
            require(plugin.kind == Kind::Provider, "built-in must be a provider")?;
        }
        match (&plugin.entry, plugin.kind) {
            (None, Kind::Provider) if builtin => {}
            (Some(_), _) if builtin => return Err("built-in cannot have plugin.entry".into()),
            (None, Kind::Data | Kind::Profile) => {}
            (Some(_), Kind::Data | Kind::Profile) => {
                return Err("plugin.entry forbidden for data/profile".into());
            }
            (Some(entry), _) => require(
                entry.starts_with("payload/") && fs_guard::member_path(entry),
                "invalid plugin.entry payload path",
            )?,
            (None, _) => return Err("plugin.entry required for this kind".into()),
        }
        require(
            version::valid_platform_range(&platform.sdk),
            "invalid platform.sdk range",
        )?;
        require(
            platform
                .runtime
                .as_deref()
                .is_none_or(version::valid_platform_range),
            "invalid platform.runtime range",
        )?;
        require(
            platform.target == "windows-x86_64"
                || (platform.target == "linux-x86_64" && builtin)
                || (platform.target == "any"
                    && matches!(
                        plugin.kind,
                        Kind::Wasm | Kind::Lua | Kind::Data | Kind::Profile
                    )),
            "invalid platform.target for this kind",
        )?;
        require(
            platform.abi.is_some()
                == (!builtin && matches!(plugin.kind, Kind::Native | Kind::Provider)),
            "platform.abi required only for native/provider",
        )?;
        if let Some(abi) = &platform.abi {
            require(
                version::exact_interface(abi).is_some(),
                "invalid platform.abi",
            )?;
        }
        if let Some(builds) = &platform.game_builds {
            let mut seen = BTreeSet::new();
            require(
                (1..=256).contains(&builds.len()),
                "invalid platform.game_builds count",
            )?;
            for build in builds {
                require(
                    (1..=128).contains(&build.len())
                        && build.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')
                        })
                        && seen.insert(build),
                    format_args!("invalid/duplicate platform.game_builds {build:?}"),
                )?;
            }
        }
        require(
            self.external.is_some() == (plugin.kind == Kind::External),
            "external table required only for external kind",
        )?;
        if let Some(external) = &self.external {
            require(
                interface_id(&external.protocol),
                "invalid external.protocol",
            )?;
            require(
                version::exact_interface(&external.version).is_some(),
                "invalid external.version",
            )?;
        }
        self.validate_interfaces()?;
        require(
            self.dependencies.len() <= 256,
            "dependencies exceeds 256 entries",
        )?;
        for (id, range) in &self.dependencies {
            require(
                extension_id(id) && version::valid_package_range(range),
                format_args!("invalid dependencies.{id}"),
            )?;
        }
        require(
            self.profile.is_some() == (plugin.kind == Kind::Profile),
            "profile table required only for profile kind",
        )?;
        if let Some(profile) = &self.profile {
            require(
                self.requires.is_empty() && self.optional.is_empty(),
                "profile cannot consume interfaces",
            )?;
            self.validate_profile(profile)?;
        }
        Ok(notices)
    }

    fn validate_interfaces(&self) -> Result<(), String> {
        let mut requested = BTreeSet::new();
        for (table, interfaces) in [("requires", &self.requires), ("optional", &self.optional)] {
            require(
                interfaces.len() <= 256,
                format_args!("{table} exceeds 256 entries"),
            )?;
            for (id, range) in interfaces {
                require(
                    interface_id(id) && version::valid_interface_range(range),
                    format_args!("invalid {table}.{id}"),
                )?;
                require(
                    requested.insert(id),
                    format_args!("{id} listed in requires and optional"),
                )?;
            }
        }
        require(
            self.permissions.capabilities.len() <= 512,
            "permissions.capabilities exceeds 512 entries",
        )?;
        for id in &self.permissions.capabilities {
            require(
                requested.remove(id),
                format_args!("permissions.capabilities: duplicate or undeclared {id}"),
            )?;
        }
        if let Some(id) = requested.first() {
            return Err(format!("permissions.capabilities missing {id}"));
        }
        require(
            self.provides.is_some() == (self.plugin.kind == Kind::Provider),
            "provides table required only for provider kind",
        )?;
        if let Some(provides) = &self.provides {
            require(
                (1..=256).contains(&provides.len()),
                "invalid provides count",
            )?;
            for (id, versions) in provides {
                let mut majors = BTreeSet::new();
                require(
                    interface_id(id) && (1..=16).contains(&versions.len()),
                    format_args!("invalid provides.{id}"),
                )?;
                for version in versions {
                    require(
                        version::exact_interface(version)
                            .is_some_and(|(major, _)| majors.insert(major)),
                        format_args!("provides.{id}: invalid version or repeated major: {version}"),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn validate_profile(&self, profile: &Profile) -> Result<(), String> {
        require(extension_id(&profile.host), "invalid profile.host")?;
        require(
            profile.providers.len() <= 256,
            "profile.providers exceeds 256 entries",
        )?;
        for (key, provider) in &profile.providers {
            let (id, major) = key
                .split_once('@')
                .map_or((key.as_str(), None), |(id, major)| (id, Some(major)));
            require(
                interface_id(id)
                    && major.is_none_or(|s| {
                        version::decimal::<u16>(s).is_some_and(|n| n != 0)
                            && !profile.providers.contains_key(id)
                    }),
                format_args!("invalid or overlapping profile.providers.{key}"),
            )?;
            require(
                extension_id(provider),
                format_args!("profile.providers.{key}: invalid provider ID {provider:?}"),
            )?;
        }
        for id in profile.config.keys() {
            require(
                self.dependencies.contains_key(id),
                format_args!("profile.config.{id} is not a dependency root"),
            )?;
        }
        Ok(())
    }
}
