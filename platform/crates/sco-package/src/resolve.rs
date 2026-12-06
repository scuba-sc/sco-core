// SPDX-License-Identifier: GPL-3.0-only
//! Deterministic resolution over a sealed input snapshot; no discovery or installation.

mod graph;
#[cfg(test)]
mod pinned_tests;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    slice,
};

use semver::Version;

use crate::{
    lock::{Candidate, Lock, LockedPackage, LockedProfile, Origin, TargetReceipt},
    version, Kind, Manifest, PackageError, INVALID_MANIFEST,
};

use self::graph::{Graph, Selection};

const SNAPSHOT_LIMIT: usize = 16_384;
const TRIAL_LIMIT: usize = 65_536;
const GRAPH_LIMIT: usize = 1_024;
const INCOMPATIBLE: &str = "PKG-007";
const BAD_PROVIDER: &str = "PKG-008";
const LOCK_MISMATCH: &str = "PKG-014";

type Result<T, E = PackageError> = std::result::Result<T, E>;
type Catalog<'a> = BTreeMap<&'a str, Vec<Release<'a>>>;

/// Resolve a direct profile against exact local archive pins and host descriptors.
/// This selects declarations, not runtime providers, permissions or executable trust.
pub fn resolve(
    profile: &Manifest,
    target: &TargetReceipt,
    candidates: &[Candidate],
) -> Result<Lock> {
    let (identity, selections) = check_profile(profile, target)?;
    let catalog = prepare_candidates(candidates, target)?;
    let mut branch = Branch::new(profile)?;
    let mut decisions = Vec::new();
    let mut trials = Trials::default();
    let mut first_failure = None;

    loop {
        if let Some(&id) = branch.unresolved.first() {
            let releases = catalog.get(id).map_or(&[][..], Vec::as_slice);
            decisions.push(Decision {
                id,
                remaining: releases.iter(),
                chosen: None,
                has_candidates: !releases.is_empty(),
                first_incompatible: None,
            });
        } else if let Some(composition) = Graph::new(
            &profile.plugin.id,
            branch.selected.values().map(|r| r.manifest),
        )
        .solve(&selections, &mut trials, &mut first_failure, |id| {
            branch.origins(id)
        })? {
            let lock = Lock {
                schema: 1,
                profile: identity,
                target: target.clone(),
                index_packages_sha256: None,
                roots: profile.dependencies.keys().cloned().collect(),
                packages: branch.selected.values().map(|r| r.locked.clone()).collect(),
                dependencies: composition.dependencies,
                providers: composition.providers,
                bindings: composition.bindings,
                activation_order: composition.activation_order,
            };
            lock.bytes()?;
            return Ok(lock);
        }
        if !advance(
            &mut decisions,
            &mut branch,
            target,
            &mut trials,
            &mut first_failure,
        )? {
            return Err(first_failure.expect("exhaustion has a leaf refusal"));
        }
    }
}

fn check_profile<'a>(
    profile: &'a Manifest,
    target: &TargetReceipt,
) -> Result<(LockedProfile, Vec<Selection<'a>>)> {
    let identity = LockedProfile::direct(profile)?;
    target.validate()?;
    let settings = profile.profile.as_ref().expect("validated profile table");
    if settings.host != target.host {
        return Err(PackageError::new(
            "PKG-002",
            format!(
                "profile {} names host {:?}, target receipt names {:?}",
                identity.id, settings.host, target.host
            ),
        ));
    }
    if let Some(mismatch) = Incompatibility::between(profile, target) {
        return Err(mismatch.refusal(profile, target));
    }
    let selections = graph::selections(&settings.providers);
    for selection in &selections {
        if !profile.dependencies.contains_key(selection.provider) {
            return Err(PackageError::new(
                BAD_PROVIDER,
                format!(
                    "profile {}.providers.{} selects {}, which is not a dependency root",
                    identity.id, selection.key, selection.provider
                ),
            ));
        }
    }
    Ok((identity, selections))
}

fn limit(subject: &str, maximum: usize) -> PackageError {
    PackageError::new("PKG-012", format!("{subject} limit of {maximum} exceeded"))
}

#[derive(Default)]
struct Trials(usize);

impl Trials {
    fn attempt(&mut self) -> Result<()> {
        if self.0 == TRIAL_LIMIT {
            return Err(limit("package and required-binding trials", TRIAL_LIMIT));
        }
        self.0 += 1;
        Ok(())
    }
}

struct Envelope<'a> {
    candidate: &'a Candidate,
    id: &'a str,
    version: &'a str,
    precedence: Option<Version>,
    target: &'a str,
}

impl<'a> Envelope<'a> {
    fn new(candidate: &'a Candidate) -> Self {
        let manifest = &candidate.manifest;
        let (id, version, target) = candidate.pin.as_ref().map_or(
            (
                &manifest.plugin.id,
                &manifest.plugin.version,
                &manifest.platform.target,
            ),
            |pin| (&pin.id, &pin.version, &pin.target),
        );
        Self {
            candidate,
            id,
            version,
            precedence: version::exact_package(version),
            target,
        }
    }

    fn same_coordinate(&self, other: &Self) -> bool {
        (self.id, self.version, self.target) == (other.id, other.version, other.target)
    }

    fn compare(&self, other: &Self) -> Ordering {
        (self.id, &self.precedence, self.version, self.target)
            .cmp(&(other.id, &other.precedence, other.version, other.target))
            .then_with(|| self.pin_order().cmp(&other.pin_order()))
    }

    fn pin_order(&self) -> Option<(&str, &str, &str, u64)> {
        self.candidate.pin.as_ref().map(|pin| {
            (
                pin.manifest_sha256.as_str(),
                pin.sha256.as_str(),
                pin.inventory_sha256.as_str(),
                pin.bytes,
            )
        })
    }
}

struct Release<'a> {
    manifest: &'a Manifest,
    locked: LockedPackage,
    incompatible: Option<Incompatibility>,
}

fn prepare_candidates<'a>(
    candidates: &'a [Candidate],
    target: &TargetReceipt,
) -> Result<Catalog<'a>> {
    if candidates.len() > SNAPSHOT_LIMIT {
        return Err(limit("candidate snapshot", SNAPSHOT_LIMIT));
    }
    let mut envelopes: Vec<_> = candidates.iter().map(Envelope::new).collect();
    envelopes.sort_unstable_by(Envelope::compare);
    for envelope in &envelopes {
        if let Some(pin) = &envelope.candidate.pin {
            pin.validate()?;
        }
    }

    let mut releases = Catalog::new();
    let mut aliases = Vec::new();
    for group in envelopes.chunk_by(Envelope::same_coordinate) {
        aliases.clear();
        let mut failure = None::<(&Envelope<'_>, PackageError)>;
        for envelope in group {
            // Identical envelope keys (including builtins, which have no supplied digest) can
            // accompany different, invalid manifests. Break error ties without input order.
            if failure
                .as_ref()
                .is_some_and(|(previous, _)| previous.pin_order() != envelope.pin_order())
            {
                break;
            }
            match lock_candidate(envelope.candidate) {
                Ok(locked) => aliases.push((&envelope.candidate.manifest, locked)),
                Err(error) => {
                    if failure
                        .as_ref()
                        .is_none_or(|(_, old)| error.to_string() < old.to_string())
                    {
                        failure = Some((envelope, error));
                    }
                }
            }
        }
        if let Some((_, error)) = failure {
            return Err(error);
        }
        aliases.sort_unstable_by(|(_, a), (_, b)| alias_order(a).cmp(&alias_order(b)));
        let first = &aliases[0].1;
        if let Some((_, different)) = aliases.iter().find(|(_, other)| other != first) {
            return Err(coordinate_conflict(first, different));
        }
        let (manifest, locked) = aliases.swap_remove(0);
        releases
            .entry(manifest.plugin.id.as_str())
            .or_default()
            .push(Release {
                manifest,
                locked,
                incompatible: Incompatibility::between(manifest, target),
            });
    }
    // Envelopes arrived in ascending SemVer order. Reverse each ID's candidates, but put the
    // receipt's exact variant ahead of portable and incompatible variants within each version.
    for versions in releases.values_mut() {
        versions.reverse();
        for variants in versions.chunk_by_mut(|a, b| a.locked.version == b.locked.version) {
            let rank = |r: &Release<'_>| match r.locked.target.as_str() {
                exact if exact == target.target => 0,
                "any" => 1,
                _ => 2,
            };
            variants.sort_unstable_by(|a, b| {
                (rank(a), &a.locked.target).cmp(&(rank(b), &b.locked.target))
            });
        }
    }
    Ok(releases)
}

fn alias_order(package: &LockedPackage) -> (&str, bool, Option<&str>, Option<&str>, Option<u64>) {
    (
        &package.manifest_sha256,
        package.origin == Origin::Archive,
        package.sha256.as_deref(),
        package.inventory_sha256.as_deref(),
        package.bytes,
    )
}

fn lock_candidate(candidate: &Candidate) -> Result<LockedPackage> {
    let locked = LockedPackage::from_candidate(candidate)?;
    if locked.kind == Kind::Profile {
        return Err(PackageError::new(
            INVALID_MANIFEST,
            format!("{}: profile kind is not an extension candidate", locked.id),
        ));
    }
    Ok(locked)
}

fn coordinate_conflict(a: &LockedPackage, b: &LockedPackage) -> PackageError {
    let field = if a.origin != b.origin {
        "origin"
    } else if a.manifest_sha256 != b.manifest_sha256 {
        "manifest_sha256"
    } else if a.sha256 != b.sha256 {
        "sha256"
    } else if a.inventory_sha256 != b.inventory_sha256 {
        "inventory_sha256"
    } else {
        "bytes"
    };
    PackageError::new(
        "PKG-004",
        format!(
            "immutable coordinate {}/{}/{} differs in {field}: {a:?} vs {b:?}",
            a.id, a.version, a.target
        ),
    )
}

#[derive(Clone, Copy)]
enum Incompatibility {
    Kind,
    Target,
    Sdk,
    Runtime,
    Abi,
    Protocol,
    GameBuild,
}

impl Incompatibility {
    fn between(manifest: &Manifest, target: &TargetReceipt) -> Option<Self> {
        let platform = &manifest.platform;
        let kind = manifest.plugin.kind;
        if kind != Kind::Profile && !target.kinds.contains(&kind) {
            Some(Self::Kind)
        } else if platform.target != target.target && platform.target != "any" {
            Some(Self::Target)
        } else if !version::platform_matches(&platform.sdk, &target.sdk) {
            Some(Self::Sdk)
        } else if platform
            .runtime
            .as_deref()
            .is_some_and(|r| !version::platform_matches(r, &target.runtime))
        {
            Some(Self::Runtime)
        } else if platform
            .abi
            .as_deref()
            .and_then(version::exact_interface)
            .is_some_and(|required| {
                target
                    .abi
                    .as_deref()
                    .and_then(version::exact_interface)
                    .is_none_or(|(major, minor)| major != required.0 || minor < required.1)
            })
        {
            Some(Self::Abi)
        } else if manifest.external.as_ref().is_some_and(|external| {
            target
                .protocols
                .get(&external.protocol)
                .is_none_or(|allowed| !allowed.contains(&external.version))
        }) {
            Some(Self::Protocol)
        } else if platform.game_builds.as_ref().is_some_and(|builds| {
            target
                .game_build
                .as_ref()
                .is_none_or(|build| !builds.contains(build))
        }) {
            Some(Self::GameBuild)
        } else {
            None
        }
    }

    fn detail(self, manifest: &Manifest, target: &TargetReceipt) -> String {
        let platform = &manifest.platform;
        match self {
            Self::Kind => format!(
                "plugin.kind {} not supported by target kinds",
                manifest.plugin.kind.as_str()
            ),
            Self::Target => format!(
                "platform.target {} does not match {}",
                platform.target, target.target
            ),
            Self::Sdk => format!(
                "platform.sdk {} excludes target SDK {}",
                normalized_range(&platform.sdk, false, true),
                target.sdk
            ),
            Self::Runtime => format!(
                "platform.runtime {} excludes target runtime {}",
                normalized_range(
                    platform.runtime.as_deref().expect("runtime mismatch"),
                    false,
                    true
                ),
                target.runtime
            ),
            Self::Abi => format!(
                "platform.abi {:?} incompatible with target ABI {:?}",
                platform.abi, target.abi
            ),
            Self::Protocol => {
                let external = manifest
                    .external
                    .as_ref()
                    .expect("external protocol mismatch");
                format!(
                    "external.protocol {} version {} not in target protocols",
                    external.protocol, external.version
                )
            }
            Self::GameBuild => {
                let allowed: BTreeSet<_> = platform
                    .game_builds
                    .as_ref()
                    .expect("game build mismatch")
                    .iter()
                    .collect();
                format!(
                    "platform.game_builds {allowed:?} excludes target game_build {:?}",
                    target.game_build
                )
            }
        }
    }

    fn refusal(self, manifest: &Manifest, target: &TargetReceipt) -> PackageError {
        PackageError::new(
            INCOMPATIBLE,
            format!(
                "{}@{}/{}: {}",
                manifest.plugin.id,
                manifest.plugin.version,
                manifest.platform.target,
                self.detail(manifest, target)
            ),
        )
    }
}

fn normalized_range(range: &str, interface: bool, abbreviated: bool) -> String {
    version::normalized_range(range, interface, abbreviated).expect("validated manifest range")
}

#[derive(Clone, Copy)]
struct Constraint<'a> {
    consumer: Option<&'a str>,
    range: &'a str,
}

struct Branch<'a, 'r> {
    profile_id: &'a str,
    constraints: BTreeMap<&'a str, Vec<Constraint<'a>>>,
    unresolved: BTreeSet<&'a str>,
    selected: BTreeMap<&'a str, &'r Release<'a>>,
}

impl<'a, 'r> Branch<'a, 'r> {
    fn new(profile: &'a Manifest) -> Result<Self> {
        let mut branch = Self {
            profile_id: &profile.plugin.id,
            constraints: BTreeMap::new(),
            unresolved: BTreeSet::new(),
            selected: BTreeMap::new(),
        };
        for (id, range) in &profile.dependencies {
            branch.require(
                id,
                Constraint {
                    consumer: None,
                    range,
                },
            )?;
        }
        Ok(branch)
    }

    fn require(&mut self, id: &'a str, constraint: Constraint<'a>) -> Result<()> {
        if self.constraints.len() == GRAPH_LIMIT && !self.constraints.contains_key(id) {
            return Err(limit("active graph extension IDs", GRAPH_LIMIT));
        }
        self.constraints
            .entry(id)
            .or_insert_with(|| {
                self.unresolved.insert(id);
                Vec::new()
            })
            .push(constraint);
        Ok(())
    }

    fn assign(&mut self, release: &'r Release<'a>) -> Result<Option<&'a str>> {
        let id = release.manifest.plugin.id.as_str();
        self.unresolved.remove(id);
        self.selected.insert(id, release);
        let mut conflict = None;
        for (dependency, range) in &release.manifest.dependencies {
            self.require(
                dependency,
                Constraint {
                    consumer: Some(id),
                    range,
                },
            )?;
            if conflict.is_none()
                && self
                    .selected
                    .get(dependency.as_str())
                    .is_some_and(|r| !version::package_matches(range, &r.locked.version))
            {
                conflict = Some(dependency.as_str());
            }
        }
        Ok(conflict)
    }

    fn undo(&mut self, release: &Release<'a>) {
        for dependency in release.manifest.dependencies.keys().map(String::as_str) {
            let constraints = self
                .constraints
                .get_mut(dependency)
                .expect("assigned dependency constraint");
            constraints.pop();
            if constraints.is_empty() {
                self.constraints.remove(dependency);
                self.unresolved.remove(dependency);
            }
        }
        let id = release.manifest.plugin.id.as_str();
        self.selected.remove(id);
        self.unresolved.insert(id);
    }

    fn origins(&self, id: &'a str) -> String {
        let mut output = String::new();
        let mut path = Vec::new();
        let mut emitted = BTreeSet::new();
        for constraint in &self.constraints[id] {
            let (mut node, mut edge) = (id, *constraint);
            // The first constraint introduced the node. Emit shared prefixes once: a deep
            // chain with many incoming conflicts must not produce quadratic diagnostics.
            while emitted.insert((edge.consumer, node)) {
                path.push((node, edge));
                let Some(parent) = edge.consumer else { break };
                node = parent;
                edge = self.constraints[parent][0];
            }
            for (node, edge) in path.drain(..).rev() {
                if !output.is_empty() {
                    output.push_str("; ");
                }
                if let Some(parent) = edge.consumer {
                    write!(output, "{parent}@{}", self.selected[parent].locked.version).unwrap();
                } else {
                    write!(output, "profile {}", self.profile_id).unwrap();
                }
                write!(
                    output,
                    " --dependencies.{node} {}--> {node}",
                    normalized_range(edge.range, false, false)
                )
                .unwrap();
            }
        }
        output
    }

    fn version_refusal(&self, id: &'a str) -> PackageError {
        let subject = self.selected.get(id).map_or_else(
            || format!("no version of {id} satisfies the accumulated ranges"),
            |r| {
                format!(
                    "selected {id}@{} violates the accumulated ranges",
                    r.locked.version
                )
            },
        );
        PackageError::new("PKG-006", format!("{subject}: {}", self.origins(id)))
    }
}

struct Decision<'a, 'r> {
    id: &'a str,
    remaining: slice::Iter<'r, Release<'a>>,
    chosen: Option<&'r Release<'a>>,
    has_candidates: bool,
    first_incompatible: Option<&'r Release<'a>>,
}

fn advance<'a, 'r>(
    decisions: &mut Vec<Decision<'a, 'r>>,
    branch: &mut Branch<'a, 'r>,
    target: &TargetReceipt,
    trials: &mut Trials,
    first_failure: &mut Option<PackageError>,
) -> Result<bool> {
    while let Some(frame) = decisions.last_mut() {
        if let Some(chosen) = frame.chosen.take() {
            branch.undo(chosen);
        }
        for release in frame.remaining.by_ref() {
            if !branch.constraints[frame.id]
                .iter()
                .all(|c| version::package_matches(c.range, &release.locked.version))
            {
                continue;
            }
            if release.incompatible.is_some() {
                frame.first_incompatible.get_or_insert(release);
                continue;
            }
            trials.attempt()?;
            if let Some(conflicting_id) = branch.assign(release)? {
                first_failure.get_or_insert_with(|| branch.version_refusal(conflicting_id));
                branch.undo(release);
            } else {
                frame.chosen = Some(release);
                return Ok(true);
            }
        }
        first_failure.get_or_insert_with(|| {
            if let Some(release) = frame.first_incompatible {
                PackageError::new(
                    INCOMPATIBLE,
                    format!(
                        "{}@{}/{}: {}; requested by {}",
                        frame.id,
                        release.locked.version,
                        release.locked.target,
                        release
                            .incompatible
                            .expect("incompatible candidate")
                            .detail(release.manifest, target),
                        branch.origins(frame.id)
                    ),
                )
            } else if frame.has_candidates {
                branch.version_refusal(frame.id)
            } else {
                PackageError::new(
                    "PKG-005",
                    format!(
                        "{}: no supplied candidate; requested by {}",
                        frame.id,
                        branch.origins(frame.id)
                    ),
                )
            }
        });
        decisions.pop();
    }
    Ok(false)
}

fn mismatch(message: String) -> PackageError {
    PackageError::new(LOCK_MISMATCH, message)
}

/// Verify declarations against an exact installed graph. Archive bytes and profile transport pins
/// are the caller's responsibility; nothing here opens a store or chooses another release.
pub(crate) fn replay_graph(
    profile: &Manifest,
    target: &TargetReceipt,
    selected: &[Candidate],
    lock: &Lock,
) -> Result<()> {
    if lock.schema != 1 {
        return Err(PackageError::new(
            "PKG-013",
            format!("unsupported lock schema {}", lock.schema),
        ));
    }
    let (identity, selections) =
        check_profile(profile, target).map_err(|error| mismatch(error.to_string()))?;
    let pinned = &lock.profile;
    if (&identity.id, &identity.version, &identity.manifest_sha256)
        != (&pinned.id, &pinned.version, &pinned.manifest_sha256)
    {
        return Err(mismatch(format!(
            "expected profile {}@{} manifest {}, lock records {}@{} manifest {}",
            identity.id,
            identity.version,
            identity.manifest_sha256,
            pinned.id,
            pinned.version,
            pinned.manifest_sha256
        )));
    }
    if target != &lock.target {
        return Err(mismatch(format!(
            "expected target receipt {target:?}, lock records {:?}",
            lock.target
        )));
    }
    if profile.dependencies.keys().ne(lock.roots.iter()) {
        return Err(mismatch(format!(
            "expected roots {:?}, lock records {:?}",
            profile.dependencies.keys().collect::<Vec<_>>(),
            lock.roots
        )));
    }
    if selected.len() > GRAPH_LIMIT {
        return Err(limit("active graph extension IDs", GRAPH_LIMIT));
    }
    if selected.len() != lock.packages.len() {
        return Err(mismatch(format!(
            "expected {} supplied package records, lock records {}",
            selected.len(),
            lock.packages.len()
        )));
    }
    let mut candidates: Vec<_> = selected.iter().collect();
    candidates.sort_unstable_by_key(|c| c.manifest.plugin.id.as_str());
    for pair in candidates.windows(2) {
        if pair[0].manifest.plugin.id == pair[1].manifest.plugin.id {
            return Err(mismatch(format!(
                "multiple supplied packages for {}",
                pair[0].manifest.plugin.id
            )));
        }
    }
    for (candidate, record) in candidates.iter().zip(&lock.packages) {
        let expected = lock_candidate(candidate).map_err(|error| mismatch(error.to_string()))?;
        if &expected != record {
            return Err(mismatch(format!(
                "expected package {expected:?}, lock records {record:?}"
            )));
        }
        if let Some(incompatible) = Incompatibility::between(&candidate.manifest, target) {
            return Err(mismatch(
                incompatible
                    .refusal(&candidate.manifest, target)
                    .to_string(),
            ));
        }
    }
    let graph = Graph::new(
        &profile.plugin.id,
        candidates.into_iter().map(|candidate| &candidate.manifest),
    );
    graph.verify_closure(profile)?;
    graph.verify(&selections, lock)
}
