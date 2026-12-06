// SPDX-License-Identifier: GPL-3.0-only
//! The graph of exactly one package assignment. Node indices are byte-ordered extension IDs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{Debug, Write as _},
};

use crate::{
    lock::{Binding, Dependency, Lock, Publication},
    version, Kind, Manifest, PackageError,
};

use super::{mismatch, normalized_range, Result, Trials, BAD_PROVIDER};

pub(super) struct Selection<'a> {
    pub key: &'a str,
    pub provider: &'a str,
    interface: &'a str,
    major: Option<u16>,
}

pub(super) fn selections(settings: &BTreeMap<String, String>) -> Vec<Selection<'_>> {
    let mut result: Vec<_> = settings
        .iter()
        .map(|(key, provider)| {
            let (interface, major) =
                key.split_once('@')
                    .map_or((key.as_str(), None), |(id, major)| {
                        (
                            id,
                            Some(version::decimal(major).expect("validated selection major")),
                        )
                    });
            Selection {
                key,
                provider,
                interface,
                major,
            }
        })
        .collect();
    result.sort_unstable_by_key(|selection| (selection.interface, selection.major));
    result
}

pub(super) struct Composition {
    pub dependencies: Vec<Dependency>,
    pub providers: Vec<Publication>,
    pub bindings: Vec<Binding>,
    pub activation_order: Vec<String>,
}

#[derive(Clone, Copy)]
struct Offer<'a> {
    provider: usize,
    version: &'a str,
    number: (u16, u16),
}

// Each interface's offers are in descending numeric preference order. Only explicitly
// assigned publications appear; merely naming a package never selects all its offers.
type Publications<'a> = BTreeMap<&'a str, Vec<Offer<'a>>>;

#[derive(Clone, Copy)]
struct Request<'a> {
    consumer: usize,
    interface: &'a str,
    range: &'a str,
}

impl Request<'_> {
    fn accepts(self, offer: &Offer<'_>) -> bool {
        version::interface_matches(self.range, offer.number.0, offer.number.1)
    }
}

pub(super) struct Graph<'a> {
    profile: &'a str,
    nodes: Vec<&'a Manifest>,
}

impl<'a> Graph<'a> {
    pub fn new(profile: &'a str, nodes: impl Iterator<Item = &'a Manifest>) -> Self {
        Self {
            profile,
            nodes: nodes.collect(),
        }
    }

    fn id(&self, node: usize) -> &'a str {
        &self.nodes[node].plugin.id
    }

    fn node(&self, id: &str) -> Option<usize> {
        self.nodes
            .binary_search_by_key(&id, |manifest| manifest.plugin.id.as_str())
            .ok()
    }

    fn requests(&self, required: bool) -> impl Iterator<Item = Request<'a>> + '_ {
        self.nodes
            .iter()
            .enumerate()
            .flat_map(move |(consumer, manifest)| {
                let requests = if required {
                    &manifest.requires
                } else {
                    &manifest.optional
                };
                requests.iter().map(move |(interface, range)| Request {
                    consumer,
                    interface,
                    range,
                })
            })
    }

    fn dependency_rows(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.nodes.iter().flat_map(|manifest| {
            manifest
                .dependencies
                .keys()
                .map(|dependency| (manifest.plugin.id.as_str(), dependency.as_str()))
        })
    }

    fn publications(&self, selections: &[Selection<'a>]) -> Result<Publications<'a>> {
        let mut result = Publications::new();
        let mut assigned = BTreeSet::new();
        for selection in selections {
            let invalid = || {
                PackageError::new(
                    BAD_PROVIDER,
                    format!(
                        "profile {}.providers.{}: selected {} does not offer that publication",
                        self.profile, selection.key, selection.provider
                    ),
                )
            };
            let provider = self.node(selection.provider).ok_or_else(invalid)?;
            let manifest = self.nodes[provider];
            let versions = manifest
                .provides
                .as_ref()
                .and_then(|m| m.get(selection.interface))
                .ok_or_else(invalid)?;
            let offers = result.entry(selection.interface).or_default();
            let before = offers.len();
            for version in versions {
                let number = version::exact_interface(version).expect("validated provider version");
                if selection.major.is_none_or(|major| major == number.0) {
                    offers.push(Offer {
                        provider,
                        version,
                        number,
                    });
                }
            }
            if offers.len() == before {
                return Err(invalid());
            }
            assigned.insert(provider);
        }
        for (node, manifest) in self.nodes.iter().enumerate() {
            if manifest.plugin.kind == Kind::Provider && !assigned.contains(&node) {
                return Err(PackageError::new(
                    BAD_PROVIDER,
                    format!(
                        "profile {} assigns no publication to selected provider {}@{}",
                        self.profile, manifest.plugin.id, manifest.plugin.version
                    ),
                ));
            }
        }
        for offers in result.values_mut() {
            offers.sort_unstable_by_key(|offer| std::cmp::Reverse(offer.number));
        }
        Ok(result)
    }

    fn binding(
        &self,
        request: Request<'_>,
        required: bool,
        outcome: std::result::Result<Offer<'_>, &'static str>,
    ) -> Binding {
        let (provider, version, unbound) = match outcome {
            Ok(offer) => (
                Some(self.id(offer.provider).to_owned()),
                Some(offer.version.to_owned()),
                None,
            ),
            Err(reason) => (None, None, Some(reason.to_owned())),
        };
        Binding {
            consumer: self.id(request.consumer).to_owned(),
            interface: request.interface.to_owned(),
            required,
            provider,
            version,
            unbound,
        }
    }

    pub fn solve(
        &self,
        selections: &[Selection<'a>],
        trials: &mut Trials,
        first_failure: &mut Option<PackageError>,
        origin: impl Fn(&'a str) -> String,
    ) -> Result<Option<Composition>> {
        let publications = match self.publications(selections) {
            Ok(publications) => publications,
            Err(error) => {
                first_failure.get_or_insert(error);
                return Ok(None);
            }
        };
        let requests: Vec<_> = self.requests(true).collect();
        let mut edges = Edges::from_dependencies(self);
        // Resume the next compatible offer at each decision. A failed leaf never clones the graph
        // or recurses on the native stack (the number of requests can exceed the number of IDs).
        let mut cursors = vec![0; requests.len()];
        let mut chosen: Vec<Offer<'a>> = Vec::new();
        let mut known_cycle: Vec<usize> = Vec::new();
        loop {
            let depth = chosen.len();
            if let Some(&request) = requests.get(depth) {
                let offers = offers_for(&publications, request);
                let cursor = &mut cursors[depth];
                let fresh = *cursor == 0;
                let next = offers[*cursor..]
                    .iter()
                    .position(|offer| request.accepts(offer));
                if let Some(offset) = next {
                    trials.attempt()?;
                    let offer = offers[*cursor + offset];
                    *cursor += offset + 1;
                    edges.add_required(request.consumer, offer.provider);
                    chosen.push(offer);
                    continue;
                }
                if fresh {
                    first_failure.get_or_insert_with(|| {
                        let consumer = self.id(request.consumer);
                        let range = normalized_range(request.range, true, false);
                        let path = origin(consumer);
                        if offers.is_empty() {
                            PackageError::new("PKG-009", format!("{consumer} requires {} {range}: no profile binding; {path}", request.interface))
                        } else {
                            let offered: Vec<_> = offers.iter().map(|o| (self.id(o.provider), o.version)).collect();
                            PackageError::new("PKG-010", format!("{consumer} requires {} {range}: selected providers offer {offered:?}; {path}", request.interface))
                        }
                    });
                }
                *cursor = 0;
            } else if known_cycle.is_empty() || !edges.contains_cycle(&known_cycle) {
                if let Some(cycle) = edges.cycle() {
                    first_failure.get_or_insert_with(|| {
                        PackageError::new(
                            "PKG-011",
                            format!(
                                "{}; {}",
                                edges.describe_cycle(self, &cycle),
                                origin(self.id(cycle[0]))
                            ),
                        )
                    });
                    known_cycle = cycle;
                } else {
                    break;
                }
            }
            let Some(last) = chosen.pop() else {
                return Ok(None);
            };
            edges.remove_required(requests[chosen.len()].consumer, last.provider);
        }

        let mut bindings: Vec<_> = requests
            .into_iter()
            .zip(chosen)
            .map(|(request, offer)| self.binding(request, true, Ok(offer)))
            .collect();
        let mut optional = self.requests(false).peekable();
        let mut order = edges.activation_order();
        if optional.peek().is_some() {
            let mut reach = Reach::new(&edges, &order);
            let mut changed = false;
            for request in optional {
                let offers = offers_for(&publications, request);
                let mut outcome = Err(if offers.is_empty() {
                    "absent"
                } else {
                    "version_mismatch"
                });
                for offer in offers.iter().filter(|offer| request.accepts(offer)) {
                    if reach.has(offer.provider, request.consumer) {
                        outcome = Err("cycle");
                        continue;
                    }
                    changed |= reach.bind(&mut edges, request.consumer, offer.provider);
                    outcome = Ok(*offer);
                    break;
                }
                bindings.push(self.binding(request, false, outcome));
            }
            if changed {
                order = edges.activation_order();
            }
            bindings.sort_unstable_by(|a, b| {
                (&a.consumer, &a.interface).cmp(&(&b.consumer, &b.interface))
            });
        }
        Ok(Some(Composition {
            dependencies: self
                .dependency_rows()
                .map(|(consumer, dependency)| Dependency {
                    consumer: consumer.to_owned(),
                    dependency: dependency.to_owned(),
                })
                .collect(),
            providers: publication_rows(&publications)
                .map(|(interface, offer)| Publication {
                    interface: interface.to_owned(),
                    provider: self.id(offer.provider).to_owned(),
                    version: offer.version.to_owned(),
                })
                .collect(),
            bindings,
            activation_order: order
                .into_iter()
                .map(|node| self.id(node).to_owned())
                .collect(),
        }))
    }

    pub fn verify_closure(&self, profile: &Manifest) -> Result<()> {
        // Visiting only declared root/dependency edges also rejects an unreachable component
        // whose members "justify" one another. Interface bindings cannot pull in a new package.
        let mut seen = vec![false; self.nodes.len()];
        let mut pending = BTreeSet::new();
        let mut source = profile;
        loop {
            for (id, range) in &source.dependencies {
                let index = self.node(id).ok_or_else(|| {
                    mismatch(format!(
                        "{} requires dependency {id} {range}; no such pinned package",
                        source.plugin.id
                    ))
                })?;
                let release = &self.nodes[index].plugin.version;
                if !version::package_matches(range, release) {
                    return Err(mismatch(format!(
                        "{}.dependencies.{id} requires {range}, pinned {release}",
                        source.plugin.id
                    )));
                }
                if !seen[index] {
                    seen[index] = true;
                    pending.insert(index);
                }
            }
            let Some(index) = pending.pop_first() else {
                break;
            };
            source = self.nodes[index];
        }
        if let Some(index) = seen.iter().position(|&reached| !reached) {
            return Err(mismatch(format!(
                "pinned package {} is outside the dependency closure of profile {}",
                self.id(index),
                self.profile
            )));
        }
        Ok(())
    }

    fn pinned<'b>(
        &self,
        row: &Binding,
        request: Request<'_>,
        offers: &'b [Offer<'a>],
    ) -> Result<&'b Offer<'a>> {
        if row.unbound.is_none() {
            if let Some(offer) = offers.iter().find(|offer| {
                row.provider.as_deref() == Some(self.id(offer.provider))
                    && row.version.as_deref() == Some(offer.version)
                    && request.accepts(offer)
            }) {
                return Ok(offer);
            }
        }
        Err(mismatch(format!(
            "{} requires an explicitly selected {} {} binding, lock records {row:?}",
            self.id(request.consumer),
            request.interface,
            request.range
        )))
    }

    fn recorded_row<'b>(
        &self,
        request: Request<'_>,
        required: bool,
        row: Option<&'b Binding>,
    ) -> Result<&'b Binding> {
        let key = (self.id(request.consumer), request.interface);
        row.filter(|r| (r.consumer.as_str(), r.interface.as_str()) == key)
            .ok_or_else(|| {
                mismatch(format!(
                    "expected binding {key:?} required={required}, lock records {row:?}"
                ))
            })
    }

    pub fn verify(&self, selections: &[Selection<'a>], lock: &Lock) -> Result<()> {
        same_rows(
            "dependencies",
            self.dependency_rows(),
            lock.dependencies
                .iter()
                .map(|d| (d.consumer.as_str(), d.dependency.as_str())),
        )?;
        let publications = self
            .publications(selections)
            .map_err(|error| mismatch(error.to_string()))?;
        same_rows(
            "providers",
            publication_rows(&publications)
                .map(|(interface, offer)| (interface, self.id(offer.provider), offer.version)),
            lock.providers.iter().map(|p| {
                (
                    p.interface.as_str(),
                    p.provider.as_str(),
                    p.version.as_str(),
                )
            }),
        )?;
        if !lock
            .bindings
            .iter()
            .map(|row| (&row.consumer, &row.interface))
            .is_sorted_by(|a, b| a < b)
        {
            return Err(mismatch(
                "bindings are not distinct and sorted by (consumer, interface)".into(),
            ));
        }
        let mut hard_rows = lock.bindings.iter().filter(|r| r.required);
        let mut edges = Edges::from_dependencies(self);
        for request in self.requests(true) {
            let row = self.recorded_row(request, true, hard_rows.next())?;
            let offer = self.pinned(row, request, offers_for(&publications, request))?;
            edges.add_required(request.consumer, offer.provider);
        }
        if let Some(extra) = hard_rows.next() {
            return Err(mismatch(format!("undeclared required binding {extra:?}")));
        }
        if let Some(cycle) = edges.cycle() {
            return Err(mismatch(format!(
                "pinned hard bindings form {}",
                edges.describe_cycle(self, &cycle)
            )));
        }
        let mut order = edges.activation_order();
        let mut optional_rows = lock.bindings.iter().filter(|r| !r.required);
        let mut optional = self.requests(false).peekable();
        if optional.peek().is_some() {
            let mut reach = Reach::new(&edges, &order);
            let mut changed = false;
            for request in optional {
                let row = self.recorded_row(request, false, optional_rows.next())?;
                let offers = offers_for(&publications, request);
                let admissible = |offer: &Offer<'_>| {
                    request.accepts(offer) && !reach.has(offer.provider, request.consumer)
                };
                if let Some(reason) = row.unbound.as_deref() {
                    let expected = if offers.is_empty() {
                        Some("absent")
                    } else if !offers.iter().any(|offer| request.accepts(offer)) {
                        Some("version_mismatch")
                    } else if !offers.iter().any(admissible) {
                        Some("cycle")
                    } else {
                        None
                    };
                    if row.provider.is_some() || row.version.is_some() || expected != Some(reason) {
                        return Err(mismatch(format!(
                            "expected optional {}.{} unbound={expected:?}, lock records {row:?}",
                            self.id(request.consumer),
                            request.interface
                        )));
                    }
                } else {
                    // Verify the recorded edge, never substitute a better one. Optional pins have
                    // a local highest-acyclic rule; hard pins are not subject to that greedy rule.
                    let pinned = self.pinned(row, request, offers)?;
                    if !admissible(pinned)
                        || offers
                            .iter()
                            .take_while(|other| other.number > pinned.number)
                            .any(admissible)
                    {
                        return Err(mismatch(format!(
                            "pinned optional binding is not the highest acyclic declared version for {}.{}: {row:?}",
                            self.id(request.consumer),
                            request.interface
                        )));
                    }
                    changed |= reach.bind(&mut edges, request.consumer, pinned.provider);
                }
            }
            if changed {
                order = edges.activation_order();
            }
        }
        if let Some(extra) = optional_rows.next() {
            return Err(mismatch(format!("undeclared optional binding {extra:?}")));
        }
        same_rows(
            "activation_order",
            order.into_iter().map(|i| self.id(i)),
            lock.activation_order.iter().map(String::as_str),
        )
    }
}

fn same_rows<T: PartialEq + Debug>(
    field: &str,
    mut expected: impl Iterator<Item = T>,
    mut observed: impl Iterator<Item = T>,
) -> Result<()> {
    let mut index = 0;
    loop {
        match (expected.next(), observed.next()) {
            (None, None) => return Ok(()),
            (Some(a), Some(b)) if a == b => index += 1,
            (a, b) => {
                return Err(mismatch(format!(
                    "{field}[{index}]: expected {a:?}, lock records {b:?}"
                )));
            }
        }
    }
}

fn offers_for<'data, 'a>(
    publications: &'data Publications<'a>,
    request: Request<'_>,
) -> &'data [Offer<'a>] {
    publications
        .get(request.interface)
        .map_or(&[], Vec::as_slice)
}

fn publication_rows<'data, 'a>(
    publications: &'data Publications<'a>,
) -> impl Iterator<Item = (&'a str, &'data Offer<'a>)> {
    publications
        .iter()
        .flat_map(|(&interface, offers)| offers.iter().rev().map(move |offer| (interface, offer)))
}

#[derive(Default)]
struct Reasons {
    dependency: bool,
    required: usize,
}

struct Edges(Vec<BTreeMap<usize, Reasons>>);

impl Edges {
    fn from_dependencies(graph: &Graph<'_>) -> Self {
        Self(
            graph
                .nodes
                .iter()
                .map(|m| {
                    m.dependencies
                        .keys()
                        .map(|id| {
                            (
                                graph.node(id).expect("checked dependency closure"),
                                Reasons {
                                    dependency: true,
                                    required: 0,
                                },
                            )
                        })
                        .collect()
                })
                .collect(),
        )
    }

    fn add_required(&mut self, from: usize, to: usize) {
        self.0[from].entry(to).or_default().required += 1;
    }

    fn remove_required(&mut self, from: usize, to: usize) {
        let edge = self.0[from].get_mut(&to).expect("assigned binding edge");
        edge.required -= 1;
        if edge.required == 0 && !edge.dependency {
            self.0[from].remove(&to);
        }
    }

    fn contains_cycle(&self, path: &[usize]) -> bool {
        path.windows(2)
            .all(|pair| self.0[pair[0]].contains_key(&pair[1]))
    }

    /// First DFS back edge with byte-ordered vertices and neighbors, including self-edges.
    fn cycle(&self) -> Option<Vec<usize>> {
        let mut marks = vec![0_u8; self.0.len()];
        let mut path = Vec::new();
        for start in 0..self.0.len() {
            if marks[start] != 0 {
                continue;
            }
            marks[start] = 1;
            path.push((start, self.0[start].keys()));
            while let Some((here, neighbors)) = path.last_mut() {
                if let Some(&next) = neighbors.next() {
                    match marks[next] {
                        0 => {
                            marks[next] = 1;
                            path.push((next, self.0[next].keys()));
                        }
                        1 => {
                            return Some(
                                path.iter()
                                    .map(|(id, _)| *id)
                                    .skip_while(|&id| id != next)
                                    .chain(std::iter::once(next))
                                    .collect(),
                            );
                        }
                        _ => {}
                    }
                } else {
                    marks[*here] = 2;
                    path.pop();
                }
            }
        }
        None
    }

    fn describe_cycle(&self, graph: &Graph<'_>, cycle: &[usize]) -> String {
        let mut text = format!("cycle: {}", graph.id(cycle[0]));
        for pair in cycle.windows(2) {
            let reasons = &self.0[pair[0]][&pair[1]];
            let label = if reasons.dependency && reasons.required != 0 {
                "dependency + required interface"
            } else if reasons.dependency {
                "dependency"
            } else {
                "required interface"
            };
            write!(text, " --{label}--> {}", graph.id(pair[1])).unwrap();
        }
        text
    }

    /// Lexicographically least Kahn order on a known DAG. Each consumer/prerequisite pair must
    /// be counted only once, even when several requests and a dependency use that same edge.
    fn activation_order(&self) -> Vec<usize> {
        let mut dependents = vec![Vec::new(); self.0.len()];
        let mut remaining = Vec::with_capacity(self.0.len());
        let mut ready = BTreeSet::new();
        for (consumer, deps) in self.0.iter().enumerate() {
            remaining.push(deps.len());
            if deps.is_empty() {
                ready.insert(consumer);
            }
            for prerequisite in deps.keys() {
                dependents[*prerequisite].push(consumer);
            }
        }
        let mut order = Vec::with_capacity(self.0.len());
        while let Some(node) = ready.pop_first() {
            order.push(node);
            for &consumer in &dependents[node] {
                remaining[consumer] -= 1;
                if remaining[consumer] == 0 {
                    ready.insert(consumer);
                }
            }
        }
        order
    }
}

/// At most 1,024 nodes: a dense transitive closure costs at most 128 KiB. Optional requests
/// never backtrack. Check cycle risk in O(1) and update only rows containing the consumer.
struct Reach {
    words: usize,
    bits: Vec<u64>,
}

impl Reach {
    fn new(edges: &Edges, order: &[usize]) -> Self {
        let words = edges.0.len().div_ceil(64);
        let mut reach = Self {
            words,
            bits: vec![0; edges.0.len() * words],
        };
        for &consumer in order {
            reach.bits[consumer * words + consumer / 64] |= 1 << (consumer % 64);
            for &prerequisite in edges.0[consumer].keys() {
                reach.extend(consumer, prerequisite);
            }
        }
        reach
    }

    fn has(&self, from: usize, to: usize) -> bool {
        self.bits[from * self.words + to / 64] & (1 << (to % 64)) != 0
    }

    fn extend(&mut self, row: usize, source: usize) {
        for word in 0..self.words {
            let extra = self.bits[source * self.words + word];
            self.bits[row * self.words + word] |= extra;
        }
    }

    fn bind(&mut self, edges: &mut Edges, consumer: usize, provider: usize) -> bool {
        if self.has(consumer, provider) {
            // The binding is still recorded; a transitive edge cannot change any ready-set order.
            return false;
        }
        edges.0[consumer].entry(provider).or_default();
        for ancestor in 0..edges.0.len() {
            if self.has(ancestor, consumer) {
                self.extend(ancestor, provider);
            }
        }
        true
    }
}
