// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeMap;

use sco_package::{
    resolve, Candidate, External, Kind, Manifest, PackagePin, Permissions, Platform, Plugin,
    Profile, Store, TargetReceipt,
};

const HOST: &str = "headless";
const TARGET: &str = "windows-x86_64";
const SDK: &str = env!("CARGO_PKG_VERSION");
const READ: &str = "game.inventory.read";
const ONE: &str = "1.0.0";

fn entries(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

fn target() -> TargetReceipt {
    TargetReceipt {
        host: HOST.into(),
        host_sha256: "a".repeat(64),
        runtime: SDK.into(),
        sdk: SDK.into(),
        abi: Some("2.1".into()),
        target: TARGET.into(),
        game_build: None,
        kinds: vec![Kind::Data, Kind::External, Kind::Native, Kind::Provider],
        protocols: BTreeMap::new(),
    }
}

fn data(id: &str, version: &str) -> Manifest {
    Manifest {
        schema: 1,
        plugin: Plugin {
            id: id.into(),
            name: id.into(),
            description: None,
            version: version.into(),
            kind: Kind::Data,
            license: "GPL-3.0-only".into(),
            entry: None,
        },
        platform: Platform {
            target: "any".into(),
            sdk: SDK.into(),
            runtime: None,
            abi: None,
            game_builds: None,
        },
        dependencies: BTreeMap::new(),
        requires: BTreeMap::new(),
        optional: BTreeMap::new(),
        provides: None,
        permissions: Permissions::default(),
        external: None,
        profile: None,
    }
}

fn profile(roots: &[(&str, &str)], providers: &[(&str, &str)]) -> Manifest {
    let mut profile = data("test-profile", ONE);
    profile.plugin.kind = Kind::Profile;
    profile.dependencies = entries(roots);
    profile.profile = Some(Profile {
        host: HOST.into(),
        providers: entries(providers),
        config: BTreeMap::new(),
        host_config: Default::default(),
    });
    profile
}

// A graph test supplies inert metadata; no fixture pretends that resolution verified ZIP bytes.
fn archive(manifest: Manifest) -> Candidate {
    let hash = manifest.normalized_hash(false).unwrap();
    let pin = PackagePin {
        id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        target: manifest.platform.target.clone(),
        manifest_sha256: hash.clone(),
        sha256: hash.clone(),
        inventory_sha256: hash,
        bytes: 512,
    };
    Candidate {
        manifest,
        pin: Some(pin),
    }
}

fn provider(id: &str, offers: &[(&str, &[&str])]) -> Candidate {
    let offers = offers
        .iter()
        .map(|(interface, versions)| {
            (
                (*interface).into(),
                versions.iter().copied().map(String::from).collect(),
            )
        })
        .collect();
    Candidate {
        manifest: Manifest::builtin_provider(id, ONE, TARGET, offers).unwrap(),
        pin: None,
    }
}

fn requests(manifest: &mut Manifest, required: &[(&str, &str)], optional: &[(&str, &str)]) {
    manifest.requires = entries(required);
    manifest.optional = entries(optional);
    manifest.permissions.capabilities = manifest
        .requires
        .keys()
        .chain(manifest.optional.keys())
        .cloned()
        .collect();
}

#[test]
fn later_dependency_revises_an_earlier_root_and_exact_target_wins_a_version_tie() {
    let mut profile = profile(
        &[
            ("inspector-support", ">=1.0.0,<3.0.0"),
            ("viewer", ONE),
            ("sim", ONE),
        ],
        &[(READ, "sim")],
    );
    let mut viewer = data("viewer", ONE);
    viewer.dependencies = entries(&[("inspector-support", "<2.0.0")]);
    requests(&mut viewer, &[(READ, ">=2.0,<3.0")], &[]);
    let mut exact = data("inspector-support", "1.10.0");
    exact.platform.target = TARGET.into();
    let mut candidates = vec![
        archive(data("inspector-support", "1.9.0")),
        archive(exact),
        archive(data("inspector-support", "1.10.0")),
        archive(data("inspector-support", "2.0.0")),
        archive(viewer),
        provider("sim", &[(READ, &["2.1"])]),
    ];
    let lock = resolve(&profile, &target(), &candidates).unwrap();
    assert_eq!(
        (
            &*lock.packages[0].id,
            &*lock.packages[0].version,
            &*lock.packages[0].target
        ),
        ("inspector-support", "1.10.0", TARGET)
    );
    assert_eq!(
        lock.activation_order,
        ["inspector-support", "sim", "viewer"]
    );
    assert_eq!(
        (
            lock.bindings[0].provider.as_deref(),
            lock.bindings[0].version.as_deref()
        ),
        (Some("sim"), Some("2.1"))
    );
    let bytes = lock.bytes().unwrap();
    candidates.reverse();
    assert_eq!(
        resolve(&profile, &target(), &candidates)
            .unwrap()
            .bytes()
            .unwrap(),
        bytes
    );

    profile
        .dependencies
        .insert("inspector-support".into(), "=2.0.0".into());
    let error = resolve(&profile, &target(), &candidates).unwrap_err();
    assert_eq!(error.code(), "PKG-006");
    let message = error.to_string();
    for evidence in [
        "test-profile",
        "viewer",
        "inspector-support",
        "=2.0.0",
        "<2.0.0",
    ] {
        assert!(message.contains(evidence), "{message}");
    }
}

#[test]
fn hard_versions_backtrack_per_consumer_without_implicitly_publishing_extra_offers() {
    let profile = profile(
        &[
            ("a-free", ONE),
            ("high", ONE),
            ("low", ONE),
            ("viewer", ONE),
        ],
        &[
            ("game.inventory.read@10", "high"),
            ("game.inventory.read@2", "low"),
        ],
    );
    let mut high = provider("high", &[(READ, &["10.4"]), ("extra.hidden", &["1.0"])]);
    high.manifest.dependencies = entries(&[("viewer", ONE)]);
    let mut free = data("a-free", ONE);
    requests(&mut free, &[(READ, ">=2.0")], &[]);
    let mut viewer = data("viewer", ONE);
    requests(&mut viewer, &[(READ, ">=2.0")], &[("extra.hidden", "1.0")]);
    let candidates = [
        high,
        archive(free),
        archive(viewer),
        provider("low", &[(READ, &["2.3"])]),
    ];
    let lock = resolve(&profile, &target(), &candidates).unwrap();
    assert_eq!(
        lock.providers
            .iter()
            .map(|p| (&*p.interface, &*p.provider, &*p.version))
            .collect::<Vec<_>>(),
        [(READ, "low", "2.3"), (READ, "high", "10.4")]
    );
    assert_eq!(
        lock.bindings
            .iter()
            .map(|b| (
                &*b.consumer,
                &*b.interface,
                b.version.as_deref(),
                b.unbound.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            ("a-free", READ, Some("10.4"), None),
            ("viewer", "extra.hidden", None, Some("absent")),
            ("viewer", READ, Some("2.3"), None)
        ]
    );
    assert_eq!(lock.activation_order, ["low", "viewer", "high", "a-free"]);
}

#[test]
fn optional_edges_avoid_hard_and_preceding_optional_cycles_without_retrying_packages() {
    let profile = profile(
        &[("a", ONE), ("b", ONE), ("high", ONE), ("viewer", ONE)],
        &[
            ("app.a", "a"),
            ("app.b", "b"),
            ("app.read@2", "a"),
            ("app.read@10", "high"),
            ("app.high", "high"),
        ],
    );
    let mut a = provider("a", &[("app.a", &["1.0"]), ("app.read", &["2.1"])]);
    requests(&mut a.manifest, &[], &[("app.b", "1.0")]);
    let mut b = provider("b", &[("app.b", &["1.0"])]);
    requests(&mut b.manifest, &[], &[("app.a", "1.0")]);
    let mut high = provider("high", &[("app.read", &["10.1"]), ("app.high", &["1.0"])]);
    high.manifest.dependencies = entries(&[("viewer", ONE)]);
    let mut viewer = data("viewer", ONE);
    requests(
        &mut viewer,
        &[],
        &[
            ("app.absent", "1.0"),
            ("app.high", "1.0"),
            ("app.b", "9.0"),
            ("app.read", ">=1.0"),
        ],
    );
    let lock = resolve(&profile, &target(), &[a, b, high, archive(viewer)]).unwrap();
    assert_eq!(
        lock.bindings
            .iter()
            .map(|r| (
                &*r.consumer,
                &*r.interface,
                r.provider.as_deref(),
                r.unbound.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            ("a", "app.b", Some("b"), None),
            ("b", "app.a", None, Some("cycle")),
            ("viewer", "app.absent", None, Some("absent")),
            ("viewer", "app.b", None, Some("version_mismatch")),
            ("viewer", "app.high", None, Some("cycle")),
            ("viewer", "app.read", Some("a"), None),
        ]
    );
    assert_eq!(lock.activation_order, ["b", "a", "viewer", "high"]);
}

#[test]
fn first_leaf_preserves_the_request_path_or_the_first_closed_cycle_with_edge_kinds() {
    let p = profile(&[("z", ">=1.0.0")], &[]);
    let mut later = data("z", "2.0.0");
    later.dependencies = entries(&[("middle", ONE)]);
    let mut middle = data("middle", ONE);
    middle.dependencies = entries(&[("absent", ONE)]);
    let mut earlier = data("z", ONE);
    earlier.dependencies = entries(&[("different", ONE)]);
    let e = resolve(
        &p,
        &target(),
        &[archive(earlier), archive(later), archive(middle)],
    )
    .unwrap_err();
    assert_eq!(e.code(), "PKG-005");
    let detail = e.to_string();
    assert!(
        detail.contains("test-profile")
            && detail.contains("dependencies.z")
            && detail.contains("dependencies.middle")
            && detail.contains("dependencies.absent")
            && !detail.contains("different"),
        "{detail}"
    );

    let p = profile(&[("a", ONE), ("c", ONE), ("d", ONE)], &[(READ, "c")]);
    let mut a = data("a", ONE);
    a.dependencies = entries(&[("b", ONE)]);
    let mut b = data("b", ONE);
    requests(&mut b, &[(READ, "1.0")], &[]);
    let mut c = provider("c", &[(READ, &["1.0"])]);
    c.manifest.dependencies = entries(&[("a", ONE)]);
    let mut d = data("d", ONE);
    d.dependencies = entries(&[("d", ONE)]);
    let e = resolve(&p, &target(), &[archive(d), archive(b), c, archive(a)]).unwrap_err();
    assert_eq!(e.code(), "PKG-011");
    assert!(
        e.to_string()
            .contains("a --dependency--> b --required interface--> c --dependency--> a"),
        "{e}"
    );
}

#[test]
fn frozen_metadata_validates_unused_candidates_and_coalesces_only_identical_coordinates() {
    let p = profile(&[], &[]);
    let release = archive(data("unused", ONE));
    assert!(resolve(&p, &target(), &[release.clone(), release.clone()])
        .unwrap()
        .packages
        .is_empty());
    for field in ["sha256", "inventory_sha256", "bytes"] {
        let mut conflict = release.clone();
        let pin = conflict.pin.as_mut().unwrap();
        match field {
            "sha256" => pin.sha256 = "f".repeat(64),
            "inventory_sha256" => pin.inventory_sha256 = "b".repeat(64),
            _ => pin.bytes += 1,
        }
        let a = resolve(&p, &target(), &[release.clone(), conflict.clone()]).unwrap_err();
        let b = resolve(&p, &target(), &[conflict, release.clone()]).unwrap_err();
        assert_eq!(a.code(), "PKG-004");
        assert_eq!(a.to_string(), b.to_string());
        assert!(a.to_string().contains(field));
    }
    let builtin = provider("same", &[(READ, &["1.0"])]);
    let mut packaged = builtin.manifest.clone();
    packaged.plugin.entry = Some("payload/provider.dll".into());
    packaged.platform.abi = Some("2.0".into());
    let e = resolve(&p, &target(), &[archive(packaged), builtin]).unwrap_err();
    assert_eq!(e.code(), "PKG-004");
    assert!(e.to_string().contains("origin"));

    let mut invalid_manifest = archive(data("a", ONE));
    invalid_manifest.manifest.schema = 42;
    let mut invalid_envelope = archive(data("z", ONE));
    invalid_envelope.pin.as_mut().unwrap().sha256 = "not a digest".into();
    let e = resolve(&p, &target(), &[invalid_manifest, invalid_envelope]).unwrap_err();
    assert_eq!(e.code(), "PKG-018");
    assert!(e.to_string().contains('z'));
    assert_eq!(
        resolve(&p, &target(), &[archive(profile(&[], &[]))])
            .unwrap_err()
            .code(),
        "PKG-001"
    );
    assert_eq!(
        resolve(
            &p,
            &target(),
            &[Candidate {
                manifest: data("not-builtin", ONE),
                pin: None
            }]
        )
        .unwrap_err()
        .code(),
        "PKG-001"
    );
}

#[test]
fn selection_validation_is_numeric_root_explicit_and_distinguishes_absent_from_incompatible() {
    let mut p = profile(&[], &[(READ, "other")]);
    let e = resolve(&p, &target(), &[]).unwrap_err();
    assert_eq!(e.code(), "PKG-008");
    p.platform.sdk = "=0.0.1".into();
    assert_eq!(resolve(&p, &target(), &[]).unwrap_err().code(), "PKG-007");
    p.profile.as_mut().unwrap().host = "different-host".into();
    assert_eq!(resolve(&p, &target(), &[]).unwrap_err().code(), "PKG-002");

    let p = profile(
        &[("fixture", ONE)],
        &[("svc.read@10", "fixture"), ("svc.read@2", "fixture")],
    );
    let fixture = provider("fixture", &[("svc.read", &["1.0"])]);
    let e = resolve(&p, &target(), std::slice::from_ref(&fixture)).unwrap_err();
    assert_eq!(e.code(), "PKG-008");
    assert!(e.to_string().contains("svc.read@2"), "{e}");
    let e = resolve(
        &profile(&[("fixture", ONE)], &[]),
        &target(),
        std::slice::from_ref(&fixture),
    )
    .unwrap_err();
    assert_eq!(e.code(), "PKG-008");

    let mut viewer = data("viewer", ONE);
    requests(&mut viewer, &[("svc.read", ">=2.0")], &[]);
    let viewer = archive(viewer);
    let e = resolve(
        &profile(&[("viewer", ONE)], &[]),
        &target(),
        std::slice::from_ref(&viewer),
    )
    .unwrap_err();
    assert_eq!(e.code(), "PKG-009");
    let e = resolve(
        &profile(
            &[("fixture", ONE), ("viewer", ONE)],
            &[("svc.read", "fixture")],
        ),
        &target(),
        &[fixture, viewer],
    )
    .unwrap_err();
    assert_eq!(e.code(), "PKG-010");
    let detail = e.to_string();
    assert!(
        ["viewer", "svc.read", ">=2.0", "fixture", "1.0"]
            .iter()
            .all(|s| detail.contains(s)),
        "{detail}"
    );
}

#[test]
fn compatible_coordinates_are_separate_from_abi_protocol_and_build_receipts() {
    let p = profile(&[("bridge", ">=1.0.0")], &[]);
    let mut native = data("bridge", ONE);
    native.plugin.kind = Kind::Native;
    native.plugin.entry = Some("payload/bridge.dll".into());
    native.platform.target = TARGET.into();
    native.platform.abi = Some("2.1".into());
    let mut external = data("bridge", "2.0.0");
    external.plugin.kind = Kind::External;
    external.plugin.entry = Some("payload/bridge.exe".into());
    external.platform.target = TARGET.into();
    external.external = Some(External {
        protocol: "peer.wire".into(),
        version: "4.7".into(),
    });
    external.platform.game_builds = Some(vec!["Game:Q".into()]);
    let candidates = [archive(native), archive(external)];
    let mut target = target();
    assert_eq!(
        resolve(&p, &target, &candidates).unwrap().packages[0].kind,
        Kind::Native
    );
    target
        .protocols
        .insert("peer.wire".into(), vec!["4.6".into(), "4.7".into()]);
    assert_eq!(
        resolve(&p, &target, &candidates).unwrap().packages[0].kind,
        Kind::Native
    );
    target.game_build = Some("Game:Q".into());
    assert_eq!(
        resolve(&p, &target, &candidates).unwrap().packages[0].kind,
        Kind::External
    );
    target.abi = None;
    let e = resolve(&p, &target, &candidates[..1]).unwrap_err();
    assert_eq!(e.code(), "PKG-007");
    assert!(e.to_string().contains("platform.abi"));
    target.abi = Some("3.8".into());
    assert_eq!(
        resolve(&p, &target, &candidates[..1]).unwrap_err().code(),
        "PKG-007"
    );
    target.abi = Some("2.0".into());
    assert_eq!(
        resolve(&p, &target, &candidates[..1]).unwrap_err().code(),
        "PKG-007"
    );
}

#[test]
fn snapshot_and_active_id_limits_cover_input_duplicates_and_unresolved_ids() {
    let release = archive(data("dup", ONE));
    let e = resolve(&profile(&[], &[]), &target(), &vec![release; 16_385]).unwrap_err();
    assert_eq!(e.code(), "PKG-012");
    assert!(e.to_string().contains("16384"));

    let mut p = profile(&[], &[]);
    let mut first_leaf = data("g0", "2.0.0");
    first_leaf.dependencies = entries(&[("a-first-missing", ONE)]);
    let mut candidates = vec![archive(first_leaf)];
    for branch in 0..4 {
        let id = format!("g{branch}");
        p.dependencies.insert(id.clone(), ">=1.0.0".into());
        let mut m = data(&id, ONE);
        m.dependencies = (0..256)
            .map(|i| (format!("z{branch}-{i}"), ONE.into()))
            .collect();
        candidates.push(archive(m));
    }
    let e = resolve(&p, &target(), &candidates).unwrap_err();
    assert_eq!(e.code(), "PKG-012");
    assert!(e.to_string().contains("1024"));
}

#[test]
fn required_binding_trials_are_bounded_even_after_the_first_leaf_has_refused() {
    let mut p = profile(&[("p", ONE), ("z", ONE)], &[(READ, "p")]);
    let mut z = data("z", ONE);
    requests(&mut z, &[("svc.absent", "1.0")], &[]);
    let mut candidates = vec![provider("p", &[(READ, &["1.0", "2.0"])]), archive(z)];
    // Each branch first reaches a missing required binding. Sixteen prior binary decisions
    // exhaust the shared concrete-assignment budget, so PKG-009 must not escape instead.
    for i in 0..16 {
        let id = format!("a-{i:02}");
        p.dependencies.insert(id.clone(), ONE.into());
        let mut m = data(&id, ONE);
        requests(&mut m, &[(READ, ">=1.0")], &[]);
        candidates.push(archive(m));
    }
    let e = resolve(&p, &target(), &candidates).unwrap_err();
    assert_eq!(e.code(), "PKG-012");
    assert!(e.to_string().contains("65536"));
}

#[test]
fn replay_validates_the_recorded_hard_version_instead_of_running_a_fresh_choice() {
    let mut client = provider("client", &[("app.client", &["1.0"])]);
    requests(
        &mut client.manifest,
        &[(READ, ">=2.0")],
        &[("extra.hidden", "1.0")],
    );
    let source = provider(
        "source",
        &[(READ, &["2.1", "10.0"]), ("extra.hidden", &["1.0"])],
    );
    let p = profile(
        &[("client", ONE), ("source", ONE)],
        &[("app.client", "client"), (READ, "source")],
    );
    let mut lock = resolve(&p, &target(), &[source.clone(), client.clone()]).unwrap();
    let hard = lock.bindings.iter().position(|r| r.required).unwrap();
    assert_eq!(lock.bindings[hard].version.as_deref(), Some("10.0"));
    lock.bindings[hard].version = Some("2.1".into());
    let builtins = [client.manifest, source.manifest];
    let store = Store::new("unused-for-a-builtin-only-graph");
    assert_eq!(
        lock.replay(&p, &target(), &store, &builtins).unwrap(),
        BTreeMap::new()
    );
    let valid = lock;
    for tamper in [
        "hard version",
        "optional reason",
        "undeclared optional offer",
        "activation",
        "dependency",
        "publication",
        "roots",
    ] {
        let mut bad = valid.clone();
        let optional = bad.bindings.iter().position(|r| !r.required).unwrap();
        match tamper {
            "hard version" => bad.bindings[hard].version = Some("9.0".into()),
            "optional reason" => bad.bindings[optional].unbound = Some("cycle".into()),
            "undeclared optional offer" => {
                bad.bindings[optional].unbound = None;
                bad.bindings[optional].provider = Some("source".into());
                bad.bindings[optional].version = Some("1.0".into());
            }
            "activation" => bad.activation_order.reverse(),
            "dependency" => bad.dependencies.push(sco_package::Dependency {
                consumer: "client".into(),
                dependency: "source".into(),
            }),
            "publication" => {
                bad.providers.pop();
            }
            _ => {
                bad.roots.pop();
            }
        }
        let e = bad.replay(&p, &target(), &store, &builtins).unwrap_err();
        assert_eq!(e.code(), "PKG-014", "{tamper}: {e}");
    }
}

#[test]
fn replay_rejects_a_self_supporting_component_outside_the_roots_and_an_optional_downgrade() {
    let mut a = provider("a", &[("app.a", &["1.0"])]);
    requests(&mut a.manifest, &[], &[(READ, ">=1.0")]);
    let b = provider("b", &[(READ, &["1.1", "2.0"])]);
    let mut p = profile(&[("a", ONE), ("b", ONE)], &[("app.a", "a"), (READ, "b")]);
    let candidates = [a, b];
    let mut lock = resolve(&p, &target(), &candidates).unwrap();
    let [root, b] = candidates;
    let store = Store::new("unused-for-these-builtins");
    let mut downgraded = lock.clone();
    downgraded.bindings[0].version = Some("1.1".into());
    let original = [root.manifest.clone(), b.manifest.clone()];
    assert_eq!(
        downgraded
            .replay(&p, &target(), &store, &original)
            .unwrap_err()
            .code(),
        "PKG-014"
    );

    // Re-pin the semantic identities too: a store/hash-only check would accept these objects.
    // The profile no longer names b; b now has an edge to itself, not a path from a root.
    p.dependencies.remove("b");
    p.profile.as_mut().unwrap().providers.remove(READ);
    lock.profile.manifest_sha256 = p.normalized_hash(false).unwrap();
    lock.roots = vec!["a".into()];
    let mut stray = b.manifest;
    stray.dependencies = entries(&[("b", ONE)]);
    lock.packages[1].manifest_sha256 = stray.normalized_hash(true).unwrap();
    lock.dependencies.push(sco_package::Dependency {
        consumer: "b".into(),
        dependency: "b".into(),
    });
    let e = lock
        .replay(&p, &target(), &store, &[root.manifest, stray])
        .unwrap_err();
    assert_eq!(e.code(), "PKG-014");
    assert!(
        e.to_string().contains("outside the dependency closure"),
        "{e}"
    );
}

#[test]
fn only_hard_incompatibility_can_backtrack_the_chosen_provider_release() {
    let mut p = profile(
        &[("viewer", ONE), ("source", ">=1.0.0")],
        &[(READ, "source")],
    );
    let old = provider("source", &[(READ, &["1.0"])]);
    let mut new = provider("source", &[(READ, &["2.0"])]);
    new.manifest.plugin.version = "2.0.0".into();
    let mut viewer = data("viewer", ONE);
    requests(&mut viewer, &[], &[(READ, "1.0")]);
    let mut candidates = [old, new, archive(viewer.clone())];
    let lock = resolve(&p, &target(), &candidates).unwrap();
    assert_eq!(lock.packages[0].version, "2.0.0");
    assert_eq!(
        lock.bindings[0].unbound.as_deref(),
        Some("version_mismatch")
    );

    requests(&mut viewer, &[(READ, "1.0")], &[]);
    candidates[2] = archive(viewer);
    let lock = resolve(&p, &target(), &candidates).unwrap();
    assert_eq!(lock.packages[0].version, ONE);
    assert_eq!(lock.bindings[0].version.as_deref(), Some("1.0"));
    p.dependencies.insert("source".into(), "2.0.0".into());
    assert_eq!(
        resolve(&p, &target(), &candidates).unwrap_err().code(),
        "PKG-010"
    );
}

#[test]
fn a_full_depth_chain_and_an_optional_back_edge_span_the_entire_graph_bound() {
    let id = |n: usize| format!("node-{n:04}");
    let root = id(0);
    let p = profile(&[(&root, ONE)], &[(READ, &root)]);
    let mut source = provider(&root, &[(READ, &["1.0"])]);
    source.manifest.dependencies.insert(id(1), ONE.into());
    let mut candidates = vec![source];
    for index in 1..1024 {
        let mut node = data(&id(index), ONE);
        if index == 1023 {
            requests(&mut node, &[], &[(READ, "1.0")]);
        } else {
            node.dependencies.insert(id(index + 1), ONE.into());
        }
        candidates.push(archive(node));
    }
    let lock = resolve(&p, &target(), &candidates).unwrap();
    assert!(lock
        .activation_order
        .into_iter()
        .eq((0..1024).rev().map(id)));
    assert_eq!(
        (
            lock.bindings[0].consumer.as_str(),
            lock.bindings[0].unbound.as_deref()
        ),
        ("node-1023", Some("cycle"))
    );
}

#[test]
fn package_choices_alone_can_exhaust_the_shared_trial_limit() {
    let mut p = profile(&[("z-missing", ONE)], &[]);
    let mut candidates = Vec::new();
    for index in 0..16 {
        let id = format!("a-{index:02}");
        p.dependencies.insert(id.clone(), ">=1.0.0".into());
        candidates.push(archive(data(&id, ONE)));
        candidates.push(archive(data(&id, "2.0.0")));
    }
    let e = resolve(&p, &target(), &candidates).unwrap_err();
    assert_eq!(e.code(), "PKG-012");
    assert!(e.to_string().contains("65536"));
}

#[test]
fn replay_refuses_incompatible_pins_cycles_and_a_valid_but_noncanonical_ready_order() {
    let mut client = provider("client", &[("app.client", &["1.0"])]);
    requests(&mut client.manifest, &[(READ, ">=1.0")], &[]);
    let mut high = provider("high", &[(READ, &["2.0"])]);
    high.manifest.dependencies = entries(&[("client", ONE)]);
    let low = provider("low", &[(READ, &["1.0"])]);
    let idle = provider("idle", &[("app.idle", &["1.0"])]);
    let p = profile(
        &[("client", ONE), ("high", ONE), ("idle", ONE), ("low", ONE)],
        &[
            ("app.client", "client"),
            ("app.idle", "idle"),
            ("game.inventory.read@1", "low"),
            ("game.inventory.read@2", "high"),
        ],
    );
    let candidates = [idle, client, high, low];
    let t = target();
    let store = Store::new("unused-for-builtin-replay");
    let lock = resolve(&p, &t, &candidates).unwrap();
    let mut builtins = candidates.map(|c| c.manifest);
    assert_eq!(lock.activation_order, ["idle", "low", "client", "high"]);

    let mut noncanonical = lock.clone();
    noncanonical.activation_order.swap(0, 1);
    assert_eq!(
        noncanonical
            .replay(&p, &t, &store, &builtins)
            .unwrap_err()
            .code(),
        "PKG-014"
    );
    let mut cyclic = lock.clone();
    cyclic.bindings[0].provider = Some("high".into());
    cyclic.bindings[0].version = Some("2.0".into());
    let e = cyclic.replay(&p, &t, &store, &builtins).unwrap_err();
    assert_eq!(e.code(), "PKG-014");
    assert!(e.to_string().contains("cycle"), "{e}");

    let mut unsupported = lock.clone();
    unsupported.target.kinds.clear();
    assert_eq!(
        unsupported
            .replay(&p, &unsupported.target, &store, &builtins)
            .unwrap_err()
            .code(),
        "PKG-014"
    );
    builtins[2]
        .dependencies
        .insert("client".into(), "=3.0.0".into());
    let mut wrong_range = lock;
    let high = wrong_range
        .packages
        .iter_mut()
        .find(|n| n.id == "high")
        .unwrap();
    high.manifest_sha256 = builtins[2].normalized_hash(true).unwrap();
    let e = wrong_range.replay(&p, &t, &store, &builtins).unwrap_err();
    assert_eq!(e.code(), "PKG-014");
    assert!(e.to_string().contains("high.dependencies.client"), "{e}");
}
