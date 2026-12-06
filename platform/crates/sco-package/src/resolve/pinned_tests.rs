// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::{lock::Binding, PackagePin, Profile};

fn archive(id: &str) -> Candidate {
    let mut manifest: Manifest = toml::from_str(
        r#"
schema = 1
[plugin]
id = "fixture"
name = "Fixture"
version = "1.0.0"
kind = "data"
license = "GPL-3.0-only"
[platform]
sdk = ">=3.0"
target = "any"
"#,
    )
    .unwrap();
    manifest.plugin.id = id.into();
    let hash = manifest.normalized_hash(false).unwrap();
    let pin = PackagePin {
        id: id.into(),
        version: "1.0.0".into(),
        target: "any".into(),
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

fn inputs() -> (Manifest, TargetReceipt, [Candidate; 2]) {
    let candidates = [archive("a"), archive("b")];
    let mut p = candidates[0].manifest.clone();
    p.plugin.id = "graph-test".into();
    p.plugin.kind = Kind::Profile;
    p.profile = Some(Profile {
        host: "headless".into(),
        providers: BTreeMap::new(),
        config: BTreeMap::new(),
        host_config: Default::default(),
    });
    p.dependencies = BTreeMap::from([("a".into(), "1.0.0".into()), ("b".into(), "1.0.0".into())]);
    let t = TargetReceipt {
        host: "headless".into(),
        host_sha256: "1".repeat(64),
        runtime: "3.0.0".into(),
        sdk: "3.0.0".into(),
        abi: None,
        target: "windows-x86_64".into(),
        game_build: None,
        kinds: vec![Kind::Data],
        protocols: BTreeMap::new(),
    };
    (p, t, candidates)
}

#[test]
fn pure_replay_compares_every_archive_pin_without_opening_the_store() {
    let (p, t, mut candidates) = inputs();
    let lock = resolve(&p, &t, &candidates).unwrap();
    candidates.reverse();
    replay_graph(&p, &t, &candidates, &lock).unwrap();
    let duplicate = [candidates[0].clone(), candidates[0].clone()];
    assert_eq!(
        replay_graph(&p, &t, &duplicate, &lock).unwrap_err().code(),
        "PKG-014"
    );
    assert_eq!(
        replay_graph(&p, &t, &candidates[..1], &lock)
            .unwrap_err()
            .code(),
        "PKG-014"
    );
    let mut extra = lock.clone();
    extra.bindings.push(Binding {
        consumer: "b".into(),
        interface: "app.excess".into(),
        required: false,
        provider: None,
        version: None,
        unbound: Some("absent".into()),
    });
    assert_eq!(
        replay_graph(&p, &t, &candidates, &extra)
            .unwrap_err()
            .code(),
        "PKG-014"
    );
    candidates[1].pin.as_mut().unwrap().inventory_sha256 = "f".repeat(64);
    let e = replay_graph(&p, &t, &candidates, &lock).unwrap_err();
    assert_eq!(e.code(), "PKG-014");
    assert!(e.to_string().contains("inventory_sha256"), "{e}");
}

#[test]
fn malformed_programmatic_fields_are_refusals_before_they_can_drive_graph_indexing() {
    let (p, t, mut candidates) = inputs();
    let mut no_table = p.clone();
    no_table.profile = None;
    assert_eq!(
        resolve(&no_table, &t, &candidates).unwrap_err().code(),
        "PKG-001"
    );
    let mut bad_major = p.clone();
    bad_major
        .profile
        .as_mut()
        .unwrap()
        .providers
        .insert("app.read@65536".into(), "a".into());
    assert_eq!(
        resolve(&bad_major, &t, &candidates).unwrap_err().code(),
        "PKG-001"
    );
    let mut bad_abi = t.clone();
    bad_abi.abi = Some("2.65536".into());
    assert_eq!(
        resolve(&p, &bad_abi, &candidates).unwrap_err().code(),
        "PKG-002"
    );
    candidates[0].pin.as_mut().unwrap().id = "different".into();
    assert_eq!(resolve(&p, &t, &candidates).unwrap_err().code(), "PKG-018");
    let mut builtin = Manifest::builtin_provider(
        "p",
        "1.0.0",
        &t.target,
        BTreeMap::from([("app.read".into(), vec!["1.0".into()])]),
    )
    .unwrap();
    builtin
        .provides
        .as_mut()
        .unwrap()
        .get_mut("app.read")
        .unwrap()
        .push("1.1".into());
    assert_eq!(
        resolve(
            &p,
            &t,
            &[Candidate {
                manifest: builtin,
                pin: None
            }]
        )
        .unwrap_err()
        .code(),
        "PKG-001"
    );
}
