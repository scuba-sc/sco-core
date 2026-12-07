// SPDX-License-Identifier: GPL-3.0-only
use super::{RunOptions, SelectedBuiltin, Selection};
use sco_contracts::Contract;
use sco_package::{
    interface_version, package_matches, platform_matches, Kind, Lock, Manifest, Origin, Store,
};
#[cfg(feature = "native")]
use sco_plugin_native::Candidate;
use sco_provider_api::PROVIDER_API_REVISION;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub const PLATFORM: &str = env!("CARGO_PKG_VERSION");

pub(crate) enum Source {
    Builtin(SelectedBuiltin),
    #[cfg(feature = "native")]
    Native(Box<Candidate>),
    #[cfg(feature = "wasm")]
    Wasm(Box<sco_package::Installed>),
}

impl Source {
    fn version(&self) -> &str {
        match self {
            Self::Builtin(node) => node.version,
            #[cfg(feature = "native")]
            Self::Native(node) => &node.manifest().plugin.version,
            #[cfg(feature = "wasm")]
            Self::Wasm(node) => &node.manifest.plugin.version,
        }
    }

    fn manifest(&self) -> Option<&Manifest> {
        match self {
            Self::Builtin(_) => None,
            #[cfg(feature = "native")]
            Self::Native(node) => Some(node.manifest()),
            #[cfg(feature = "wasm")]
            Self::Wasm(node) => Some(&node.manifest),
        }
    }
}

pub(crate) struct Binding {
    pub provider: String,
    pub major: u16,
    pub minor: u16,
}

pub(crate) struct Plan<'a> {
    pub nodes: BTreeMap<String, Source>,
    pub order: Cow<'a, [String]>,
    pub bindings: BTreeMap<String, Binding>,
    #[cfg(feature = "wasm")]
    pub wasm_settings: BTreeMap<String, Vec<(String, String)>>,
}

pub(crate) fn prepare<'a>(
    manifest: &Manifest,
    host: &str,
    store: &Store,
    selection: Selection<'a>,
    builtins: Vec<SelectedBuiltin>,
    contracts: &[&'static Contract],
    options: &RunOptions,
) -> Result<Plan<'a>, String> {
    let (objects, lock) = match selection {
        Selection::Replayed { lock, objects } => (objects, Some(lock)),
        Selection::Lab(objects) => (objects, None),
    };
    let target = lock.map_or(super::LAB_TARGET, |lock| lock.target.target.as_str());
    let profile = manifest
        .profile
        .as_ref()
        .filter(|_| matches!(manifest.plugin.kind, Kind::Profile))
        .ok_or("launch input must be a profile manifest")?;
    if profile.host != host
        || (manifest.platform.target != "any" && manifest.platform.target != target)
        || manifest.platform.game_builds.is_some()
        || !platform_matches(&manifest.platform.sdk, PLATFORM)
        || manifest
            .platform
            .runtime
            .as_deref()
            .is_some_and(|r| !platform_matches(r, PLATFORM))
    {
        return Err(format!(
            "profile {} is not compatible with host {host} {PLATFORM} ({target}, no game build)",
            manifest.plugin.id
        ));
    }
    if objects.len() + builtins.len() > 1024 {
        return Err("selection exceeds the host's 1024-owner capacity".into());
    }
    let mut nodes = BTreeMap::new();
    for builtin in builtins {
        let id = builtin.provider.id();
        if !PROVIDER_API_REVISION.serves(builtin.provider.revision()) {
            return Err(format!(
                "host provider {id} requires an incompatible provider API revision"
            ));
        }
        if nodes
            .insert(id.to_owned(), Source::Builtin(builtin))
            .is_some()
        {
            return Err(format!("duplicate host provider {id}"));
        }
    }
    #[cfg(not(feature = "native"))]
    if !objects.is_empty() {
        return Err("runtime was built without native artifact loading".into());
    }
    #[cfg(not(feature = "native"))]
    let _ = store;
    #[cfg(feature = "native")]
    for (id, digest) in objects {
        // Inspect every pinned object as data before the first constructor or callback can run.
        let node = Candidate::open(store, digest).map_err(|error| format!("{id}: {error}"))?;
        if node.manifest().plugin.id != *id || node.digest() != digest {
            return Err(format!(
                "selected coordinate {id}/{digest} disagrees with its installed object"
            ));
        }
        let source = if node.manifest().plugin.kind == Kind::Wasm {
            #[cfg(not(feature = "wasm"))]
            return Err(format!("{id}: {}", sco_package::wasm_bundle::ENABLE_HINT));
            #[cfg(feature = "wasm")]
            {
                let object = node.into_installed();
                let platform = &object.manifest.platform;
                if object.pin.is_none()
                    || !matches!(platform.target.as_str(), "any") && platform.target != target
                    || platform.game_builds.is_some()
                    || !platform_matches(&platform.sdk, PLATFORM)
                    || platform
                        .runtime
                        .as_deref()
                        .is_some_and(|r| !platform_matches(r, PLATFORM))
                {
                    return Err(format!(
                        "{id}: Wasm component requires a compatible verified distribution archive"
                    ));
                }
                Source::Wasm(Box::new(object))
            }
        } else {
            Source::Native(Box::new(node))
        };
        if nodes.insert(id.clone(), source).is_some() {
            return Err(format!("a package cannot replace host provider {id}"));
        }
    }
    let dependency = |id: &str, range: &str| -> Result<(), String> {
        let node = nodes
            .get(id)
            .ok_or_else(|| format!("missing exact selection for dependency {id} {range}"))?;
        if !package_matches(range, node.version()) {
            return Err(format!(
                "dependency {id} requires {range}, selected {}",
                node.version()
            ));
        }
        Ok(())
    };
    let mut reachable = BTreeSet::new();
    let mut stack = Vec::new();
    for (id, range) in &manifest.dependencies {
        dependency(id, range)?;
        stack.push(id.as_str());
    }
    while let Some(id) = stack.pop() {
        if reachable.insert(id) {
            if let Some(node) = nodes[id].manifest() {
                for (id, range) in &node.dependencies {
                    dependency(id, range)?;
                    stack.push(id);
                }
            }
        }
    }
    if reachable.len() != nodes.len() {
        return Err(
            "selection contains an object or provider outside the profile dependency closure"
                .into(),
        );
    }
    if options
        .trusted_native
        .iter()
        .any(|digest| !objects.values().any(|selected| selected == digest))
    {
        return Err("native admission names a digest outside this selection".into());
    }
    for (consumer, denied) in &options.denied_capabilities {
        let Some(manifest) = nodes.get(consumer).and_then(Source::manifest) else {
            return Err(format!(
                "capability denial names unselected extension consumer {consumer}"
            ));
        };
        if denied
            .iter()
            .any(|id| !manifest.permissions.capabilities.contains(id))
        {
            return Err(format!(
                "capability denial for {consumer} does not match a requested interface"
            ));
        }
    }
    let mut bindings = BTreeMap::new();
    for (key, provider) in &profile.providers {
        let (id, only_major) = match key.rsplit_once('@') {
            Some((name, major)) => (
                name,
                Some(
                    major
                        .parse::<u16>()
                        .map_err(|_| format!("bad interface selector {key}"))?,
                ),
            ),
            None => (key.as_str(), None),
        };
        let node = nodes
            .get(provider)
            .ok_or_else(|| format!("binding {key} names unselected provider {provider}"))?;
        let (major, minor) = match node {
            Source::Builtin(builtin) => {
                let contract = builtin.provider.contract();
                if contract.id != id || only_major.is_some_and(|m| m != contract.major) {
                    return Err(format!("host provider {provider} does not offer {key}"));
                }
                (contract.major, contract.minor)
            }
            #[cfg(feature = "native")]
            Source::Native(native) => {
                let m = native.manifest();
                let offered = m
                    .provides
                    .as_ref()
                    .and_then(|map| map.get(id))
                    .filter(|_| matches!(m.plugin.kind, Kind::Provider))
                    .ok_or_else(|| format!("package {provider} does not offer {key}"))?;
                let mut version = None;
                for offer in offered {
                    let v = interface_version(offer).map_err(|error| error.to_string())?;
                    if only_major.is_none_or(|m| m == v.0) && version.replace(v).is_some() {
                        return Err(format!("headless host needs one exact offered version for {key} from {provider}"));
                    }
                }
                version.ok_or_else(|| format!("package {provider} does not offer {key}"))?
            }
            #[cfg(feature = "wasm")]
            Source::Wasm(_) => return Err(format!("package {provider} does not offer {key}")),
        };
        if node.manifest().is_some()
            && !contracts.iter().any(|contract| {
                contract.id == id && contract.major == major && contract.minor >= minor
            })
        {
            return Err(format!(
                "host has no checked semantic contract for {key} {major}.{minor}"
            ));
        }
        if bindings
            .insert(
                id.to_owned(),
                Binding {
                    provider: provider.clone(),
                    major,
                    minor,
                },
            )
            .is_some()
        {
            return Err(format!(
                "headless host supports only one publication per interface family: {id}"
            ));
        }
    }
    for (id, source) in &nodes {
        if matches!(source, Source::Builtin(_))
            && !bindings.values().any(|binding| &binding.provider == id)
        {
            return Err(format!("no selected interface for built-in provider {id}"));
        }
    }
    for id in &options.retire_after_ready {
        if !bindings.values().any(|binding| &binding.provider == id) {
            return Err(format!("retire_after_ready names unbound provider {id}"));
        }
    }
    let order = match lock {
        Some(lock) => Cow::Borrowed(replayed_order(lock, objects, &nodes, &bindings)?),
        None => Cow::Owned(lab_order(&nodes, &bindings)?),
    };
    #[cfg(feature = "wasm")]
    let wasm_settings = profile
        .config
        .iter()
        .filter(|(id, _)| matches!(nodes.get(*id), Some(Source::Wasm(_))))
        .map(|(id, values)| {
            let strings = values
                .iter()
                .map(|(key, value)| {
                    value
                        .as_str()
                        .map(|value| (key.clone(), value.to_owned()))
                        .ok_or_else(|| format!("component setting {id}.{key} must be a string"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, String>((id.clone(), strings))
        })
        .collect::<Result<_, _>>()?;
    Ok(Plan {
        nodes,
        order,
        bindings,
        #[cfg(feature = "wasm")]
        wasm_settings,
    })
}

fn replayed_order<'a>(
    lock: &'a Lock,
    objects: &BTreeMap<String, String>,
    nodes: &BTreeMap<String, Source>,
    bindings: &BTreeMap<String, Binding>,
) -> Result<&'a [String], String> {
    // The session uses one live publication per interface family. It cannot hide a compatible
    // publication from just the consumer for which an optional edge was cut to break a cycle.
    if let Some(row) = lock
        .bindings
        .iter()
        .find(|row| row.unbound.as_deref() == Some("cycle"))
    {
        return Err(format!(
            "headless host cannot implement the cycle-unbound optional {} for {}",
            row.interface, row.consumer
        ));
    }
    if bindings.len() != lock.providers.len() {
        return Err("headless publication set differs from the replayed lock".into());
    }
    for row in &lock.providers {
        let version = interface_version(&row.version).map_err(|e| e.to_string())?;
        if !bindings.get(&row.interface).is_some_and(|actual| {
            actual.provider == row.provider && (actual.major, actual.minor) == version
        }) {
            return Err(format!(
                "headless host cannot implement locked publication {} {} from {}",
                row.interface, row.version, row.provider
            ));
        }
    }
    if lock.packages.len() != nodes.len() {
        return Err("headless package set differs from the replayed lock".into());
    }
    for package in &lock.packages {
        if !nodes.get(&package.id).is_some_and(|node| {
            node.version() == package.version
                && match (node, &package.origin) {
                    (Source::Builtin(_), Origin::Builtin) => true,
                    #[cfg(feature = "native")]
                    (Source::Native(_), Origin::Archive) => {
                        package.sha256.as_ref() == objects.get(&package.id)
                    }
                    #[cfg(feature = "wasm")]
                    (Source::Wasm(_), Origin::Archive) => {
                        package.kind == Kind::Wasm
                            && package.sha256.as_ref() == objects.get(&package.id)
                    }
                    _ => false,
                }
        }) {
            return Err(format!(
                "headless object differs from locked package {}",
                package.id
            ));
        }
    }
    #[cfg(not(feature = "native"))]
    let _ = objects;
    let mut seen = BTreeSet::new();
    if lock.activation_order.len() != nodes.len()
        || lock
            .activation_order
            .iter()
            .any(|id| !nodes.contains_key(id) || !seen.insert(id))
    {
        return Err("headless nodes differ from the replayed activation order".into());
    }
    Ok(&lock.activation_order)
}

fn lab_order(
    nodes: &BTreeMap<String, Source>,
    bindings: &BTreeMap<String, Binding>,
) -> Result<Vec<String>, String> {
    // Stable live-probe order for explicitly unsolved development selections only.
    let mut pending = BTreeMap::<String, BTreeSet<String>>::new();
    for (id, source) in nodes {
        let mut deps = BTreeSet::new();
        if let Some(m) = source.manifest() {
            deps.extend(m.dependencies.keys().cloned());
            for interface in m.requires.keys().chain(m.optional.keys()) {
                if let Some(binding) = bindings.get(interface) {
                    deps.insert(binding.provider.clone());
                }
            }
        }
        pending.insert(id.clone(), deps);
    }
    let mut order = Vec::with_capacity(nodes.len());
    while !pending.is_empty() {
        let id = pending
            .iter()
            .find(|(_, deps)| deps.is_empty())
            .map(|(id, _)| id.clone())
            .ok_or("cycle in selected dependency or provider graph")?;
        pending.remove(&id);
        for deps in pending.values_mut() {
            deps.remove(&id);
        }
        order.push(id);
    }
    Ok(order)
}
