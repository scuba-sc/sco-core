// SPDX-License-Identifier: GPL-3.0-only

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use super::{build::cargo, require, successful, workspace_root, Explain, Failure, Result};

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: Vec<String>,
    packages: Vec<Package>,
    resolve: Option<Resolve>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    optional: bool,
    path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Edge>,
}

#[derive(Deserialize)]
struct Edge {
    pkg: String,
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}

fn metadata(manifest: &Path, options: &[&str]) -> Result<Metadata> {
    let output = Command::new(cargo())
        .current_dir(workspace_root())
        .args([
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(manifest)
        .args(options)
        .output()
        .explain("running cargo metadata")?;
    let output = successful(output, "cargo metadata")?;
    serde_json::from_slice(&output.stdout).explain("decoding cargo metadata")
}

pub(super) fn standalone_sdk_only(manifest: &Path) -> Result<()> {
    let data = metadata(manifest, &["--no-deps"])?;
    let path = fs::canonicalize(manifest).explain("resolving hello-rust manifest")?;
    require(
        Some(
            fs::canonicalize(&data.workspace_root)
                .explain("resolving example workspace")?
                .as_path(),
        ) == path.parent(),
        "hello-rust is not its own Cargo workspace",
    )?;
    let package = data
        .packages
        .iter()
        .find(|p| p.name == "hello-rust")
        .ok_or_else(|| Failure::new("no hello-rust project in metadata"))?;
    require(
        fs::canonicalize(&package.manifest_path).explain("resolving Cargo package manifest")?
            == path
            && data.workspace_members == [package.id.as_str()],
        "hello-rust metadata did not select the standalone project",
    )?;
    let [sdk] = package.dependencies.as_slice() else {
        return Err(Failure::new("hello-rust must depend only on sco-sdk"));
    };
    let path = sdk
        .path
        .as_ref()
        .ok_or_else(|| Failure::new("hello-rust did not select the pilot SDK"))?;
    require(
        sdk.name == "sco-sdk"
            && sdk.kind.is_none()
            && !sdk.optional
            && fs::canonicalize(path).explain("resolving hello-rust SDK")?
                == fs::canonicalize(workspace_root().join("platform/crates/sco-sdk"))
                    .explain("resolving pilot SDK")?,
        "hello-rust did not use the public sco-sdk crate as its sole dependency",
    )
}

struct Graph<'a> {
    packages: HashMap<&'a str, &'a Package>,
    members: HashMap<&'a str, &'a str>,
    nodes: HashMap<&'a str, &'a Node>,
}

impl<'a> Graph<'a> {
    fn new(data: &'a Metadata) -> Result<Self> {
        let packages: HashMap<_, _> = data.packages.iter().map(|p| (p.id.as_str(), p)).collect();
        let mut members = HashMap::new();
        for id in &data.workspace_members {
            let package = packages
                .get(id.as_str())
                .ok_or_else(|| Failure::new(format_args!("unknown workspace member {id}")))?;
            members.insert(package.name.as_str(), id.as_str());
        }
        let resolution = data
            .resolve
            .as_ref()
            .ok_or_else(|| Failure::new("Cargo returned no resolved dependency graph"))?;
        let nodes = resolution
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n))
            .collect();
        Ok(Self {
            packages,
            members,
            nodes,
        })
    }

    fn member(&self, name: &str) -> Result<&'a str> {
        self.members
            .get(name)
            .copied()
            .ok_or_else(|| Failure::new(format_args!("required workspace member {name} absent")))
    }

    fn node(&self, id: &str) -> Result<&'a Node> {
        self.nodes
            .get(id)
            .copied()
            .ok_or_else(|| Failure::new(format_args!("Cargo omitted resolved node {id}")))
    }

    // Resolved edges alone miss an optional or target-specific dependency that is disabled
    // today. Walk the workspace's declared package identities as well (not their aliases).
    fn reject_declared(&self, name: &str, forbidden: impl Fn(&str) -> bool) -> Result<()> {
        let root = self.member(name)?;
        let mut pending = vec![root];
        let mut seen = HashSet::from([root]);
        while let Some(id) = pending.pop() {
            let package = self.packages[id];
            for dependency in &package.dependencies {
                if id != root && dependency.kind.as_deref() == Some("dev") {
                    continue;
                }
                require(
                    !forbidden(&dependency.name),
                    format_args!(
                        "{name}: {} declares forbidden dependency {} (kind {:?}, optional {})",
                        package.name, dependency.name, dependency.kind, dependency.optional
                    ),
                )?;
                if let Some(&child) = self.members.get(dependency.name.as_str()) {
                    if !seen.insert(child) {
                        continue;
                    }
                    pending.push(child);
                }
            }
        }
        Ok(())
    }

    // Cargo unifies workspace resolution. Downstream dev-only edges are not dependencies of a
    // consumer; keep direct dev edges when auditing what the boundary crate itself builds/tests.
    fn reject_reachable(
        &self,
        name: &str,
        direct_dev: bool,
        forbidden: impl Fn(&Package) -> bool,
    ) -> Result<()> {
        let root = self.member(name)?;
        let mut queue = VecDeque::from([root]);
        let mut parent = HashMap::from([(root, root)]);
        while let Some(current) = queue.pop_front() {
            for edge in &self.node(current)?.deps {
                if !(direct_dev && current == root)
                    && edge
                        .dep_kinds
                        .iter()
                        .all(|k| k.kind.as_deref() == Some("dev"))
                {
                    continue;
                }
                let next = edge.pkg.as_str();
                if parent.contains_key(next) {
                    continue;
                }
                let package = self
                    .packages
                    .get(next)
                    .ok_or_else(|| Failure::new(format_args!("unresolved package {next}")))?;
                parent.insert(next, current);
                if forbidden(package) {
                    let mut path = vec![package.name.as_str()];
                    let mut id = current;
                    loop {
                        path.push(&self.packages[id].name);
                        if id == root {
                            break;
                        }
                        id = parent[id];
                    }
                    path.reverse();
                    return Err(Failure::new(format_args!(
                        "forbidden resolved dependency: {}",
                        path.join(" -> ")
                    )));
                }
                queue.push_back(next);
            }
        }
        Ok(())
    }
}

fn provider_or_game(name: &str) -> bool {
    name == "sco-services"
        || name == "sco-conformance"
        || name == "sco-sim"
        || (name.starts_with("sco-provider-") && name != "sco-provider-api")
        || name.starts_with("sco-game-")
}

pub(crate) fn verify() -> Result<()> {
    let manifest = workspace_root().join("Cargo.toml");
    let data = metadata(&manifest, &["--all-features"])?;
    let graph = Graph::new(&data)?;
    for (name, allowed) in [
        ("sco-contracts", &[][..]),
        ("sco-abi", &["sco-contracts", "sco-sdk"][..]),
        ("sco-sdk", &["sco-contracts", "sco-abi"][..]),
        (
            "sco-kernel",
            &["sco-contracts", "sco-abi", "sco-provider-api"][..],
        ),
        ("sco-provider-api", &["sco-abi", "sco-contracts"][..]),
    ] {
        let forbidden = |dep: &str| {
            (graph.members.contains_key(dep) && !allowed.contains(&dep))
                || provider_or_game(dep)
                || dep == "sco-runtime"
        };
        graph.reject_declared(name, forbidden)?;
        graph.reject_reachable(name, true, |p| forbidden(&p.name))?;
    }
    graph.reject_declared("sco-runtime", provider_or_game)?;
    graph.reject_reachable("sco-runtime", true, |p| provider_or_game(&p.name))?;
    let game = |name: &str| name.starts_with("sco-game-");
    graph.reject_declared("sco-host-headless", game)?;
    graph.reject_reachable("sco-host-headless", false, |p| game(&p.name))?;
    require(
        !graph.members.keys().any(|name| game(name)),
        "unexpected game package in the synthetic-pilot workspace",
    )?;
    // Whole-workspace metadata unifies features from test consumers like xtask. Query the
    // selected production root independently, and exclude the root's dev-only edges.
    let output = Command::new(cargo())
        .current_dir(workspace_root())
        .args([
            "tree",
            "--locked",
            "-p",
            "sco-host-headless",
            "--no-default-features",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .output()
        .explain("querying feature-off host dependencies")?;
    let output = successful(output, "cargo tree for feature-off host")?;
    let tree = std::str::from_utf8(&output.stdout).explain("decoding feature-off Cargo tree")?;
    let mut packages = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next());
    require(
        packages.next() == Some("sco-host-headless"),
        "Cargo tree did not select the feature-off headless host",
    )?;
    for package in packages {
        require(
            !provider_or_game(package),
            format_args!("feature-off host resolved synthetic implementation {package}"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn workspace_dependency_boundaries_hold_in_cargo_resolution() {
        super::verify().expect("architecture-isolation");
    }
}
