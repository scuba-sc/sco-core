// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    canonical, fs_guard, inventory, manifest, version, Installed, Kind, Manifest, PackageError,
    PackagePin, Store,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

type Result<T, E = PackageError> = std::result::Result<T, E>;
const MALFORMED: &str = "PKG-013";
const MISMATCH: &str = "PKG-014";
const LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostDescription {
    pub target: TargetReceipt,
    pub builtins: Vec<Manifest>,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub manifest: Manifest,
    pub pin: Option<PackagePin>,
}
impl Candidate {
    pub fn installed(object: &Installed) -> Result<Self> {
        let pin = object.pin.as_ref().ok_or_else(|| {
            PackageError::new(
                MISMATCH,
                format!(
                    "{} is a directory receipt, not an archive",
                    object.manifest.plugin.id
                ),
            )
        })?;
        Ok(Self {
            manifest: object.manifest.clone(),
            pin: Some(pin.clone()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TargetReceipt {
    pub host: String,
    pub host_sha256: String,
    pub runtime: String,
    pub sdk: String,
    pub abi: Option<String>,
    pub target: String,
    pub game_build: Option<String>,
    pub kinds: Vec<Kind>,
    pub protocols: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub schema: u32,
    pub profile: LockedProfile,
    pub target: TargetReceipt,
    pub index_packages_sha256: Option<String>,
    pub roots: Vec<String>,
    pub packages: Vec<LockedPackage>,
    pub dependencies: Vec<Dependency>,
    pub providers: Vec<Publication>,
    pub bindings: Vec<Binding>,
    pub activation_order: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedProfile {
    pub id: String,
    pub version: String,
    pub manifest_sha256: String,
    pub artifact_sha256: Option<String>,
    pub bytes: Option<u64>,
    pub inventory_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedPackage {
    pub id: String,
    pub version: String,
    pub kind: Kind,
    pub target: String,
    pub origin: Origin,
    pub manifest_sha256: String,
    pub sha256: Option<String>,
    pub bytes: Option<u64>,
    pub inventory_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub consumer: String,
    pub dependency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub interface: String,
    pub provider: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub consumer: String,
    pub interface: String,
    pub required: bool,
    pub provider: Option<String>,
    pub version: Option<String>,
    pub unbound: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Archive,
    Builtin,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Provider => "provider",
            Self::Profile => "profile",
            Self::Wasm => "wasm",
            Self::Lua => "lua",
            Self::External => "external",
            Self::Data => "data",
        }
    }
}

impl TargetReceipt {
    pub fn validate(&self) -> Result<()> {
        let fail = |field: &str| {
            PackageError::new("PKG-002", format!("target {} invalid {field}", self.host))
        };
        if !manifest::extension_id(&self.host) {
            return Err(fail("host"));
        }
        if !inventory::digest_ok(&self.host_sha256) {
            return Err(fail("host_sha256"));
        }
        if !matches!(self.target.as_str(), "windows-x86_64" | "linux-x86_64") {
            return Err(fail("target"));
        }
        if version::exact_package(&self.runtime).is_none() {
            return Err(fail("runtime"));
        }
        if version::exact_package(&self.sdk).is_none() {
            return Err(fail("sdk"));
        }
        if self
            .abi
            .as_deref()
            .is_some_and(|v| version::exact_interface(v).is_none())
        {
            return Err(fail("abi"));
        }
        if self.game_build.as_deref().is_some_and(|s| {
            !(1..=128).contains(&s.len())
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        }) {
            return Err(fail("game_build"));
        }
        if self.kinds.contains(&Kind::Profile)
            || !self
                .kinds
                .iter()
                .map(|v| v.as_str())
                .is_sorted_by(|a, b| a < b)
        {
            return Err(fail("kinds"));
        }
        if self.protocols.len() > 256
            || self.protocols.iter().any(|(name, vs)| {
                !manifest::interface_id(name)
                    || !(1..=16).contains(&vs.len())
                    || vs.iter().any(|v| version::exact_interface(v).is_none())
                    || !vs
                        .iter()
                        .map(|v| version::exact_interface(v))
                        .is_sorted_by(|a, b| a < b)
            })
        {
            return Err(fail("protocols"));
        }
        Ok(())
    }
}
impl LockedProfile {
    pub(crate) fn direct(m: &Manifest) -> Result<Self> {
        if m.plugin.kind != Kind::Profile {
            return Err(PackageError::new(
                "PKG-002",
                format!("{} is not a profile", m.plugin.id),
            ));
        }
        Ok(Self {
            id: m.plugin.id.clone(),
            version: m.plugin.version.clone(),
            manifest_sha256: m.normalized_hash(false)?,
            artifact_sha256: None,
            bytes: None,
            inventory_sha256: None,
        })
    }
}
impl LockedPackage {
    pub(crate) fn from_candidate(c: &Candidate) -> Result<Self> {
        let manifest = &c.manifest;
        let pin = c.pin.as_ref();
        let hash = if let Some(p) = pin {
            p.matches_manifest(manifest)?;
            p.manifest_sha256.clone()
        } else {
            manifest.normalized_hash(true)?
        };
        Ok(Self {
            id: manifest.plugin.id.clone(),
            version: manifest.plugin.version.clone(),
            kind: manifest.plugin.kind,
            target: manifest.platform.target.clone(),
            origin: if pin.is_some() {
                Origin::Archive
            } else {
                Origin::Builtin
            },
            manifest_sha256: hash,
            sha256: pin.map(|p| p.sha256.clone()),
            inventory_sha256: pin.map(|p| p.inventory_sha256.clone()),
            bytes: pin.map(|p| p.bytes),
        })
    }
}
fn triplet(hash: Option<&str>, bytes: Option<u64>, inventory: Option<&str>, present: bool) -> bool {
    match (hash, bytes, inventory, present) {
        (Some(h), Some(b), Some(i), true) => {
            inventory::digest_ok(h)
                && inventory::digest_ok(i)
                && (22..=inventory::MAX_BYTES).contains(&b)
        }
        (None, None, None, false) => true,
        _ => false,
    }
}
impl Lock {
    /// Validate the closed wire schema and all ordered sets even before accessing an install root.
    fn shape(&self) -> Result<()> {
        let bad = |f: &str| PackageError::new(MALFORMED, format!("invalid lock field {f}"));
        if self.schema != 1 {
            return Err(bad("schema"));
        }
        self.target
            .validate()
            .map_err(|e| PackageError::new(MALFORMED, e.to_string()))?;
        if self
            .index_packages_sha256
            .as_deref()
            .is_some_and(|s| !inventory::digest_ok(s))
        {
            return Err(bad("index_packages_sha256"));
        }
        let p = &self.profile;
        if !manifest::extension_id(&p.id)
            || version::exact_package(&p.version).is_none()
            || !inventory::digest_ok(&p.manifest_sha256)
            || !triplet(
                p.artifact_sha256.as_deref(),
                p.bytes,
                p.inventory_sha256.as_deref(),
                p.artifact_sha256.is_some(),
            )
        {
            return Err(bad("profile"));
        }
        if self.packages.len() > 1024
            || !self
                .packages
                .iter()
                .map(|p| &p.id)
                .is_sorted_by(|a, b| a < b)
        {
            return Err(bad("packages"));
        }
        for p in &self.packages {
            if !manifest::extension_id(&p.id)
                || version::exact_package(&p.version).is_none()
                || !inventory::digest_ok(&p.manifest_sha256)
                || p.kind == Kind::Profile
                || !(p.target == self.target.target || p.target == "any")
                || (p.origin == Origin::Builtin
                    && (p.kind != Kind::Provider || p.target != self.target.target))
                || !triplet(
                    p.sha256.as_deref(),
                    p.bytes,
                    p.inventory_sha256.as_deref(),
                    p.origin == Origin::Archive,
                )
            {
                return Err(bad(&format!("packages.{}", p.id)));
            }
        }
        let has = |id: &str| {
            self.packages
                .binary_search_by(|p| p.id.as_str().cmp(id))
                .is_ok()
        };
        if self.roots.len() > 256
            || !self.roots.iter().is_sorted_by(|a, b| a < b)
            || !self.roots.iter().all(|id| has(id))
        {
            return Err(bad("roots"));
        }
        if self.activation_order.len() != self.packages.len()
            || !self.activation_order.iter().all(|id| has(id))
            || self.activation_order.iter().collect::<BTreeSet<_>>().len() != self.packages.len()
        {
            return Err(bad("activation_order"));
        }
        if self.dependencies.len() > 256 * self.packages.len()
            || !self
                .dependencies
                .iter()
                .map(|d| (&d.consumer, &d.dependency))
                .is_sorted_by(|a, b| a < b)
            || !self
                .dependencies
                .iter()
                .all(|d| has(&d.consumer) && has(&d.dependency))
        {
            return Err(bad("dependencies"));
        }
        if self.providers.len() > 256 * 16
            || self.providers.iter().any(|p| {
                !manifest::interface_id(&p.interface)
                    || !has(&p.provider)
                    || version::exact_interface(&p.version).is_none()
            })
            || !self
                .providers
                .iter()
                .map(|p| {
                    (
                        &p.interface,
                        version::exact_interface(&p.version).map(|v| v.0),
                    )
                })
                .is_sorted_by(|a, b| a < b)
        {
            return Err(bad("providers"));
        }
        if self.bindings.len() > 512 * self.packages.len()
            || !self
                .bindings
                .iter()
                .map(|b| (&b.consumer, &b.interface))
                .is_sorted_by(|a, b| a < b)
            || self.bindings.iter().any(|b| {
                !has(&b.consumer)
                    || !manifest::interface_id(&b.interface)
                    || match (&b.provider, &b.version, &b.unbound) {
                        (Some(p), Some(v), None) => {
                            !has(p) || version::exact_interface(v).is_none()
                        }
                        (None, None, Some(s)) => {
                            b.required
                                || !matches!(s.as_str(), "absent" | "version_mismatch" | "cycle")
                        }
                        _ => true,
                    }
            })
        {
            return Err(bad("bindings"));
        }
        Ok(())
    }
    pub fn bytes(&self) -> Result<Vec<u8>> {
        self.shape()?;
        let bytes = canonical::bytes(self, MALFORMED)?;
        if bytes.len() as u64 > LIMIT {
            return Err(PackageError::new(MALFORMED, "lock exceeds 16 MiB".into()));
        }
        Ok(bytes)
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > LIMIT {
            return Err(PackageError::new(MALFORMED, "lock exceeds 16 MiB".into()));
        }
        let lock: Self = serde_json::from_slice(bytes)
            .map_err(|e| PackageError::new(MALFORMED, e.to_string()))?;
        // Enforces every required nullable field, rejects duplicate map keys even where Serde
        // normally keeps the last value, and rejects any encoding other than JCS + one LF.
        if lock.bytes()? != bytes {
            return Err(PackageError::new(
                MALFORMED,
                "lock bytes are not canonical JSON with one LF".into(),
            ));
        }
        Ok(lock)
    }
    pub fn read(path: &Path) -> Result<Self> {
        let path = fs_guard::absolute(path)?;
        fs_guard::directory(
            path.parent()
                .ok_or_else(|| PackageError::at(MALFORMED, &path, "missing file name"))?,
            false,
            MALFORMED,
        )?;
        let bytes = fs_guard::read_small(&path, LIMIT, MALFORMED)?;
        Self::from_bytes(&bytes)
    }
    /// Publish a completed canonical lock only into a new path. An existing selection is untouched.
    pub fn write_new(&self, path: &Path) -> Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let bytes = self.bytes()?;
        let path = fs_guard::absolute(path)?;
        let dir = path
            .parent()
            .ok_or_else(|| PackageError::at(MALFORMED, &path, "missing file name"))?;
        fs_guard::directory(dir, false, MALFORMED)?;
        loop {
            let temp = dir.join(format!(
                ".sco-lock-{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            if temp == path {
                continue;
            }
            let mut file = match File::create_new(&temp) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(PackageError::io("create lock staging file", &temp, e)),
            };
            let written = file.write_all(&bytes).and_then(|_| file.sync_all());
            drop(file);
            let published = written.and_then(|_| fs_guard::rename_new(&temp, &path));
            if let Err(e) = published {
                let _ = fs::remove_file(&temp);
                return Err(PackageError::io("publish canonical lock", &path, e));
            }
            return Ok(());
        }
    }
    /// Verify the exact descriptors, releases and recorded graph, without enumerating any candidates
    /// or choosing a replacement. The returned map is an address list, never native-load permission.
    pub fn replay(
        &self,
        profile: &Manifest,
        target: &TargetReceipt,
        store: &Store,
        builtins: &[Manifest],
    ) -> Result<BTreeMap<String, String>> {
        self.shape()?;
        let mismatch = |s: String| PackageError::new(MISMATCH, s);
        let mut expected = LockedProfile::direct(profile)?;
        if let Some(digest) = &self.profile.artifact_sha256 {
            let object = store.open(digest)?;
            let pin = object.pin.as_ref().ok_or_else(|| {
                mismatch(format!(
                    "{} is not an archive profile",
                    object.manifest.plugin.id
                ))
            })?;
            pin.matches_manifest(profile)
                .map_err(|e| mismatch(e.to_string()))?;
            expected.artifact_sha256 = Some(pin.sha256.clone());
            expected.bytes = Some(pin.bytes);
            expected.inventory_sha256 = Some(pin.inventory_sha256.clone());
        }
        if self.profile != expected || &self.target != target {
            return Err(mismatch(format!(
                "profile {} or target {} differs from lock",
                profile.plugin.id, target.host
            )));
        }
        let mut candidates = Vec::with_capacity(self.packages.len());
        let mut objects = BTreeMap::new();
        for node in &self.packages {
            let candidate = match node.origin {
                Origin::Archive => {
                    let digest = node.sha256.as_ref().expect("validated archive pin");
                    let object = store.open(digest)?;
                    let pin = object.pin.ok_or_else(|| {
                        mismatch(format!(
                            "{digest} is a directory receipt, not an archive pin"
                        ))
                    })?;
                    objects.insert(node.id.clone(), digest.clone());
                    Candidate {
                        manifest: object.manifest,
                        pin: Some(pin),
                    }
                }
                Origin::Builtin => {
                    let mut matches = builtins.iter().filter(|m| {
                        m.plugin.id == node.id
                            && m.plugin.version == node.version
                            && m.platform.target == node.target
                    });
                    let manifest = matches.next().ok_or_else(|| {
                        mismatch(format!(
                            "missing exact builtin {}/{} for {}",
                            node.id, node.version, node.target
                        ))
                    })?;
                    if matches.next().is_some() {
                        return Err(mismatch(format!(
                            "ambiguous host descriptor for {}",
                            node.id
                        )));
                    }
                    Candidate {
                        manifest: manifest.clone(),
                        pin: None,
                    }
                }
            };
            candidates.push(candidate);
        }
        crate::resolve::replay_graph(profile, target, &candidates, self)?;
        Ok(objects)
    }
}
