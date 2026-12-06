// SPDX-License-Identifier: GPL-3.0-only

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use sco_package::{
    interface_matches, interface_version, package_matches, platform_matches, read_manifest, Kind,
    Store,
};
use sha2::{Digest, Sha256};

const NATIVE: &str = r#"schema = 1
[plugin]
id = "test.reader"
name = "Reader"
version = "1.0.0"
kind = "native"
license = "GPL-3.0-only"
entry = "payload/entry.dll"
[platform]
sdk = ">=3.0, <4.0"
target = "windows-x86_64"
abi = "2.0"
[requires]
"game.inventory.read" = ">=2.0, <3.0"
[permissions]
capabilities = ["game.inventory.read"]
"#;
const PROFILE: &str = r#"schema = 1
[plugin]
id = "dev"
name = "Developer"
version = "1.0.0"
kind = "profile"
license = "MIT OR Apache-2.0"
[platform]
sdk = "3.0"
target = "any"
[dependencies]
sim-seeded = "1.0.0"
[profile]
host = "sco-host"
[profile.providers]
"game.inventory.read@2" = "sim-seeded"
[profile.config.sim-seeded]
seed = "18446744073709551615"
[profile.host_config]
steps = ["b", "a"]
"#;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = fs::canonicalize(std::env::temp_dir()).unwrap();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("sco-package-test-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("temp directory: {e}"),
            }
        }
    }

    fn source(&self) -> PathBuf {
        let src = self.0.join("source");
        fs::create_dir_all(src.join("payload")).unwrap();
        fs::write(src.join("sco-extension.toml"), NATIVE).unwrap();
        fs::write(src.join("payload/entry.dll"), b"primary").unwrap();
        fs::write(src.join("payload/lib.dll"), b"library").unwrap();
        src
    }

    fn store(&self) -> Store {
        Store::new(self.0.join("install"))
    }

    fn empty_store(&self) {
        for dir in ["install/store/sha256", "install/staging"] {
            let entries = fs::read_dir(self.0.join(dir)).unwrap();
            assert_eq!(
                entries.count(),
                0,
                "unexpected published/partial object in {dir}"
            );
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn interface_bounds_are_numeric_and_never_cargo_style() {
    assert_eq!(interface_version("65535.65535").unwrap(), (65535, 65535));
    assert!(interface_matches(" \t>= 2.9 , < 2.11\t", 2, 10));
    assert!(!interface_matches("2.9", 2, 10));
    assert!(!interface_matches("<2.9", 2, 10));
    for invalid in [
        "", "2", "02.1", "1.02", "0.0", "65536.0", "1.65536", "2.0.0", "2.0-beta",
    ] {
        assert!(interface_version(invalid).is_err(), "{invalid}");
    }
    for invalid in [
        "*",
        "^2.10",
        "~2.10",
        "2.10,",
        ",2.10",
        "2.10||3.0",
        "==2.10",
        "\n2.10",
        ">=2.0,<3.0,^2.1",
    ] {
        assert!(!interface_matches(invalid, 2, 10), "{invalid}");
    }
    let eight = [">=2.0"; 8].join(",");
    assert!(interface_matches(&eight, 2, 0));
    assert!(!interface_matches(&format!("{eight},>=2.0"), 2, 0));
    assert!(!interface_matches(&format!("{}2.0", " ".repeat(510)), 2, 0));
}

#[test]
fn package_and_platform_coordinates_have_distinct_grammars() {
    assert!(platform_matches(">=3.0, <4.0", "3.11.2"));
    assert!(!package_matches(">=3.0, <4.0", "3.11.2"));
    assert!(!package_matches("3.0.0", "3.0.1"));
    assert!(package_matches(">=1.0.0-alpha.9, <1.0.0", "1.0.0-alpha.10"));
    assert!(!package_matches(">=1.0.0-alpha.9, <2.0.0", "1.1.0-rc.1"));
    assert!(!package_matches(">=1.0.0, <2.0.0", "1.1.0-rc.1"));
    assert!(package_matches("=4294967295.0.0", "4294967295.0.0"));
    for invalid in ["01.0.0", "1.0.0-01", "1.0.0+build", "4294967296.0.0"] {
        assert!(!package_matches(invalid, invalid), "{invalid}");
    }
}

#[test]
fn closed_manifest_records_reject_unknown_keys_coercions_and_inconsistent_kinds() {
    let t = Temp::new();
    let path = t.0.join("sco-extension.toml");
    let cases = [
        NATIVE.replace("schema = 1", "schema = 1\nschmea = 1"),
        NATIVE.replace("schema = 1", "schema = 1\nschema = 1"),
        NATIVE.replace("schema = 1", "schema = \"1\""),
        NATIVE.replace("kind = \"native\"", "kind = { native = {} }"),
        NATIVE.replace("[platform]", "extra = true\n[platform]"),
        NATIVE.replace("[requires]", "extra = true\n[requires]"),
        NATIVE.replace("windows-x86_64", "any"),
        NATIVE.replace("abi = \"2.0\"", ""),
        NATIVE.replace("native", "provider"),
        NATIVE.replace("native", "data"),
        NATIVE.replace("GPL-3.0-only", "MIT AND No-Such-License"),
        NATIVE.replace(
            "[permissions]\ncapabilities = [\"game.inventory.read\"]",
            "[permissions]",
        ),
        NATIVE.replace(
            "capabilities = [\"game.inventory.read\"]",
            "capabilities = []",
        ),
        NATIVE.replace(
            "capabilities = [\"game.inventory.read\"]",
            "capabilities = [\"game.inventory.read\", \"game.inventory.read\"]",
        ),
        NATIVE.replace(
            "[permissions]",
            "[optional]\n\"game.inventory.read\" = \"2.0\"\n[permissions]",
        ),
        NATIVE
            .replace(
                "[permissions]\ncapabilities = [\"game.inventory.read\"]",
                "",
            )
            .replace(
                "[plugin]",
                "permissions = [[\"game.inventory.read\"]]\n[plugin]",
            ),
        NATIVE.replace("[requires]", "game_builds = []\n[requires]"),
        NATIVE.replace("test.reader", "test..reader"),
        NATIVE.replace(">=2.0, <3.0", "^2.0"),
        format!("{NATIVE}\n[provides]\n\"sco.kv\" = [\"1.0\"]"),
    ];
    for text in cases {
        fs::write(&path, &text).unwrap();
        assert_eq!(read_manifest(&path).expect_err(&text).code(), "PKG-001");
    }
    let provider = format!(
        "{}\n[provides]\n\"sco.kv\" = [\"1.0\", \"2.1\"]",
        NATIVE.replace("native", "provider")
    );
    fs::write(&path, &provider).unwrap();
    assert_eq!(read_manifest(&path).unwrap().plugin.kind, Kind::Provider);
    fs::write(&path, provider.replace("2.1", "1.1")).unwrap();
    assert_eq!(read_manifest(&path).unwrap_err().code(), "PKG-001");
}

#[test]
fn profile_preserves_owner_settings_but_requires_valid_roots_and_config_values() {
    let t = Temp::new();
    let path = t.0.join("sco-extension.toml");
    let with_owner_key = format!(
        "{PROFILE}\n[profile.host_config.metadata]\n\"$__toml_private_datetime\" = \"2001-01-01\"\n"
    );
    fs::write(&path, &with_owner_key).unwrap();
    let profile = read_manifest(&path).unwrap().profile.unwrap();
    assert_eq!(
        profile.config["sim-seeded"]["seed"].as_str(),
        Some("18446744073709551615")
    );
    assert_eq!(
        profile.host_config["metadata"]["$__toml_private_datetime"].as_str(),
        Some("2001-01-01")
    );
    let steps = profile.host_config["steps"].as_array().unwrap();
    assert_eq!(
        steps.iter().map(toml::Value::as_str).collect::<Vec<_>>(),
        [Some("b"), Some("a")]
    );
    fs::write(
        &path,
        PROFILE.replace(" = \"sim-seeded\"", " = \"implicit\""),
    )
    .unwrap();
    assert_eq!(read_manifest(&path).unwrap_err().code(), "PKG-008");
    for text in [
        PROFILE.replace(" = \"sim-seeded\"", " = \"invalid ID\""),
        PROFILE.replace("[profile.config.sim-seeded]", "[profile.config.other]"),
        PROFILE.replace(
            "[profile.config.sim-seeded]",
            "\"game.inventory.read\" = \"sim-seeded\"\n[profile.config.sim-seeded]",
        ),
        PROFILE.replace("read@2", "read@02"),
        PROFILE.replace("\"18446744073709551615\"", "9007199254740992"),
        PROFILE.replace("\"18446744073709551615\"", "2001-04-03"),
        PROFILE.replace("\"18446744073709551615\"", "1.0"),
        PROFILE
            .replace("[profile.host_config]\nsteps = [\"b\", \"a\"]", "")
            .replace(
                "host = \"sco-host\"",
                "host = \"sco-host\"\nhost_config = 2001-04-03",
            ),
        PROFILE
            .replace("[profile.host_config]\nsteps = [\"b\", \"a\"]", "")
            .replace(
                "host = \"sco-host\"",
                "host = \"sco-host\"\nhost_config = { value = 1, }",
            ),
        format!("{PROFILE}\nlarge = [{}]", vec!["1"; 8192].join(",")),
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(read_manifest(&path).unwrap_err().code(), "PKG-001");
    }
}

#[test]
fn validates_portable_entry_before_it_can_be_joined() {
    let t = Temp::new();
    let path = t.0.join("sco-extension.toml");
    let absolute = format!("{}{}{}{}", 'C', ':', '/', "payload/a");
    for entry in [
        "../entry.dll",
        &absolute,
        "payload//a",
        "payload/../entry",
        "payload/dir./a",
        "payload/Con.txt",
        "payload/cOm0.exe",
        "payload/lPt9",
        "payload/.hidden",
        "payload/foo\\\\bar",
        "payload/sub:stream",
        "payload/café.dll",
    ] {
        fs::write(&path, NATIVE.replace("payload/entry.dll", entry)).unwrap();
        assert_eq!(read_manifest(&path).expect_err(entry).code(), "PKG-001");
    }
}

#[test]
fn directory_identity_and_verified_entry_survive_source_removal_and_repeat_install() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let a = store.install_directory(&src).unwrap();
    assert_eq!(a.root, t.0.join("install/store/sha256").join(&a.digest));
    let bytes = fs::read(a.root.join("package.json")).unwrap();
    assert_eq!(a.digest, format!("{:x}", Sha256::digest(&bytes)));
    let expected = format!(
        "{{\"files\":[{{\"bytes\":7,\"path\":\"payload/entry.dll\",\"sha256\":\"{:x}\"}},{{\"bytes\":7,\"path\":\"payload/lib.dll\",\"sha256\":\"{:x}\"}},{{\"bytes\":{},\"path\":\"sco-extension.toml\",\"sha256\":\"{:x}\"}}],\"schema\":1}}\n",
        Sha256::digest(b"primary"),
        Sha256::digest(b"library"),
        NATIVE.len(),
        Sha256::digest(NATIVE)
    );
    assert_eq!(bytes, expected.as_bytes());
    fs::write(src.join("package.json"), bytes).unwrap();
    let b = store.install_directory(&src).unwrap();
    assert_eq!(a.digest, b.digest);
    fs::remove_dir_all(src).unwrap();
    let open = store.open(&a.digest).unwrap();
    let path = open.entry.unwrap();
    assert!(path.is_absolute());
    assert_eq!(path, a.root.join("payload/entry.dll"));
    assert_eq!(fs::read(path).unwrap(), b"primary");
    assert_eq!(store.open("../../relative").unwrap_err().code(), "PKG-019");
    assert_eq!(
        store.open(&a.digest.to_uppercase()).unwrap_err().code(),
        "PKG-019"
    );
    assert_eq!(store.open(&"0".repeat(64)).unwrap_err().code(), "PKG-015");
}

#[test]
fn modified_dependency_unlisted_file_removed_file_and_rewritten_inventory_invalidate_pin() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let obj = store.install_directory(&src).unwrap();
    let support = obj.root.join("payload/lib.dll");
    fs::write(&support, b"changed").unwrap();
    assert_eq!(store.open(&obj.digest).unwrap_err().code(), "PKG-019");
    assert_eq!(store.install_directory(&src).unwrap_err().code(), "PKG-019");
    assert_eq!(
        fs::read(&support).unwrap(),
        b"changed",
        "never repair an occupied object"
    );
    fs::remove_file(&support).unwrap();
    assert_eq!(store.open(&obj.digest).unwrap_err().code(), "PKG-019");
    fs::write(&support, b"library").unwrap();
    let extra = obj.root.join("payload/extra.dll");
    fs::write(&extra, b"extra").unwrap();
    assert_eq!(store.open(&obj.digest).unwrap_err().code(), "PKG-019");
    fs::remove_file(extra).unwrap();
    fs::write(src.join("payload/lib.dll"), b"changed").unwrap();
    let replacement = store.install_directory(&src).unwrap();
    fs::write(&support, b"changed").unwrap();
    fs::copy(
        replacement.root.join("package.json"),
        obj.root.join("package.json"),
    )
    .unwrap();
    assert_ne!(replacement.digest, obj.digest);
    assert_eq!(
        store.open(&obj.digest).unwrap_err().code(),
        "PKG-019",
        "self-consistent replacement must not change the old pin"
    );
    assert_eq!(
        store.open(&replacement.digest).unwrap().digest,
        replacement.digest
    );
}

#[test]
fn invalid_staged_layout_or_inventory_never_publishes() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let path = src.join("sco-extension.toml");
    fs::write(&path, NATIVE.replace("entry.dll", "ENTRY.dll")).unwrap();
    assert_eq!(store.install_directory(&src).unwrap_err().code(), "PKG-018");
    t.empty_store();
    fs::write(&path, NATIVE).unwrap();
    let row = src.join("package.json");
    for bad in [
        r#"{"files":[],"schema":1,"unknown":true}"#,
        r#"{"files":[],"schema":1,"schema":1}"#,
        r#"{"files":[{"path":"../outside","bytes":0,"sha256":"0"}],"schema":1}"#,
    ] {
        fs::write(&row, bad).unwrap();
        assert_eq!(store.install_directory(&src).unwrap_err().code(), "PKG-017");
        t.empty_store();
    }
    fs::remove_file(row).unwrap();
    fs::write(src.join("undeclared.dll"), b"extra").unwrap();
    assert_eq!(store.install_directory(&src).unwrap_err().code(), "PKG-017");
    t.empty_store();
}

#[test]
fn license_ref_notices_and_data_vs_profile_payload_rules_are_checked_at_install() {
    let t = Temp::new();
    let sources = t.source();
    let path = sources.join("sco-extension.toml");
    let store = t.store();
    fs::write(
        &path,
        NATIVE.replace("GPL-3.0-only", "MIT OR LicenseRef-Local"),
    )
    .unwrap();
    assert_eq!(
        store.install_directory(&sources).unwrap_err().code(),
        "PKG-018"
    );
    fs::create_dir(sources.join("notices")).unwrap();
    fs::write(sources.join("notices/LicenseRef-Local.txt"), b"notice").unwrap();
    assert_eq!(
        store
            .install_directory(&sources)
            .unwrap()
            .manifest
            .plugin
            .id,
        "test.reader"
    );
    fs::write(&path, PROFILE).unwrap();
    assert_eq!(
        store.install_directory(&sources).unwrap_err().code(),
        "PKG-018"
    );
    fs::remove_dir_all(sources.join("payload")).unwrap();
    assert!(store.install_directory(&sources).unwrap().entry.is_none());
    let data = PROFILE
        .split("[dependencies]")
        .next()
        .unwrap()
        .replace("\"profile\"", "\"data\"");
    fs::write(&path, data).unwrap();
    assert_eq!(
        store.install_directory(&sources).unwrap_err().code(),
        "PKG-018"
    );
}

#[test]
fn hard_links_are_rejected_in_sources_and_in_previously_verified_objects() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let outside = t.0.join("outside");
    fs::write(&outside, b"primary").unwrap();
    let obj = store.install_directory(&src).unwrap();
    let installed = obj.entry.unwrap();
    fs::remove_file(&installed).unwrap();
    fs::hard_link(&outside, installed).unwrap();
    assert_eq!(store.open(&obj.digest).unwrap_err().code(), "PKG-019");
    let source = src.join("payload/entry.dll");
    fs::remove_file(&source).unwrap();
    fs::hard_link(&outside, source).unwrap();
    assert_eq!(store.install_directory(&src).unwrap_err().code(), "PKG-017");
}

#[cfg(windows)]
fn directory_link(link: &Path, target: &Path) {
    // Unlike a Windows symlink, a local junction does not require Developer Mode or elevation.
    let result = std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link.strip_prefix(r"\\?\").unwrap_or(link))
        .arg(target.strip_prefix(r"\\?\").unwrap_or(target))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "mklink: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(unix)]
fn directory_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(any(windows, unix))]
#[test]
fn directory_alias_in_source_or_on_store_path_is_not_followed() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let object = store.install_directory(&src).unwrap();
    let dir = object.root.parent().unwrap();
    let real = t.0.join("elsewhere");
    fs::rename(dir, &real).unwrap();
    directory_link(dir, &real);
    assert_eq!(store.open(&object.digest).unwrap_err().code(), "PKG-019");
    let new_store = Store::new(t.0.join("separate"));
    let payload = src.join("payload");
    let outside = t.0.join("real-payload");
    fs::rename(&payload, &outside).unwrap();
    directory_link(&payload, &outside);
    assert_eq!(
        new_store.install_directory(&src).unwrap_err().code(),
        "PKG-017"
    );
    assert_eq!(fs::read(outside.join("entry.dll")).unwrap(), b"primary");
}

#[cfg(windows)]
#[test]
fn named_stream_on_an_otherwise_unchanged_member_is_not_accepted() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let obj = store.install_directory(&src).unwrap();
    fs::write(obj.root.join("payload/lib.dll:extra"), b"unlisted").unwrap();
    assert_eq!(store.open(&obj.digest).unwrap_err().code(), "PKG-019");
    let manifest = src.join("sco-extension.toml");
    fs::write(
        src.join("sco-extension.toml:annotation"),
        b"author metadata",
    )
    .unwrap();
    assert_eq!(read_manifest(&manifest).unwrap().plugin.id, "test.reader");
    assert_eq!(store.install_directory(&src).unwrap_err().code(), "PKG-017");
}

#[cfg(unix)]
#[test]
fn case_colliding_directory_segments_cannot_be_materialized() {
    let t = Temp::new();
    let src = t.source();
    fs::create_dir(src.join("payload/Foo")).unwrap();
    fs::write(src.join("payload/Foo/a"), b"a").unwrap();
    // Case-insensitive filesystems cannot represent this invalid input in the first place.
    if let Err(err) = fs::create_dir(src.join("payload/foo")) {
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        return;
    }
    fs::write(src.join("payload/foo/b"), b"b").unwrap();
    assert_eq!(
        t.store().install_directory(&src).unwrap_err().code(),
        "PKG-017"
    );
    t.empty_store();
}

#[test]
fn two_installers_can_converge_without_replacing_any_object() {
    let t = Temp::new();
    let src = t.source();
    let store = t.store();
    let [left, right] = std::thread::scope(|scope| {
        let a = scope.spawn(|| store.install_directory(&src).unwrap());
        let b = scope.spawn(|| store.install_directory(&src).unwrap());
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(left.root, right.root);
    assert_eq!(
        fs::read(store.open(&left.digest).unwrap().entry.unwrap()).unwrap(),
        b"primary"
    );
    fs::remove_dir_all(&left.root).unwrap();
    fs::create_dir(&left.root).unwrap();
    assert!(store.install_directory(&src).is_err());
    assert_eq!(
        fs::read_dir(left.root).unwrap().count(),
        0,
        "never replace even an empty preexisting directory"
    );
}
