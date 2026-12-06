// SPDX-License-Identifier: GPL-3.0-only
use sco_package::{
    pack, read_manifest, resolve, Candidate, Kind, Lock, PackagePin, Store, TargetReceipt,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MANIFEST: &str = "schema=1\n[plugin]\nid='sample'\nname='Sample'\nkind='data'\nversion='1.0.0'\nlicense='MIT'\n[platform]\nsdk='>=3.0'\ntarget='any'\n";
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        loop {
            let p = base.join(format!(
                "sco-archive-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&p) {
                Ok(()) => return Self(p),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn stage(&self) -> PathBuf {
        let stage = self.0.join("stage");
        fs::create_dir_all(stage.join("payload")).unwrap();
        fs::write(stage.join("sco-extension.toml"), MANIFEST).unwrap();
        fs::write(stage.join("payload/data.bin"), b"123456789").unwrap();
        stage
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn never_published(root: &Path) {
    let p = root.join("store/sha256");
    assert!(!p.exists() || p.read_dir().unwrap().next().is_none());
    let p = root.join("staging");
    assert!(!p.exists() || p.read_dir().unwrap().next().is_none());
}

#[test]
fn zip_reproducible_across_manifest_line_endings_and_empty_directories() {
    let t = Temp::new();
    let stage = t.stage();
    let dest = t.0.join("first.zip");
    let pin = pack(&stage, &dest).unwrap();
    fs::write(
        stage.join("sco-extension.toml"),
        MANIFEST.trim_end().replace('\n', "\r\n"),
    )
    .unwrap();
    fs::create_dir_all(stage.join("notices/empty")).unwrap();
    let next = t.0.join("second.zip");
    assert_eq!(pack(&stage, &next).unwrap(), pin);
    let raw = fs::read(&dest).unwrap();
    assert_eq!(raw, fs::read(next).unwrap());
    assert_eq!(sha(&raw), pin.sha256);
    assert_eq!(raw.len() as u64, pin.bytes);
    let word = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
    // An independent reader of the fixed wire coordinates; CRC-32 of 123456789 is the ZIP check vector.
    let eocd = raw.len() - 22;
    assert_eq!(word(eocd), 0x06054b50);
    assert_eq!(&raw[eocd + 8..eocd + 12], &[3, 0, 3, 0]);
    let mut c = word(eocd + 16) as usize;
    for name in ["package.json", "payload/data.bin", "sco-extension.toml"] {
        assert_eq!(word(c), 0x02014b50);
        assert_eq!(
            &raw[c + 4..c + 16],
            &[20, 3, 20, 0, 0, 0, 0, 0, 0, 0, 33, 0]
        );
        assert_eq!(word(c + 38), 0o100644 << 16);
        let local = word(c + 42) as usize;
        assert_eq!(word(local), 0x04034b50);
        assert_eq!(&raw[c + 46..c + 46 + name.len()], name.as_bytes());
        assert_eq!(&raw[local + 30..local + 30 + name.len()], name.as_bytes());
        if name == "payload/data.bin" {
            assert_eq!(word(c + 16), 0xcbf43926);
            assert_eq!(word(local + 14), 0xcbf43926);
        }
        c += 46 + name.len();
    }
    assert_eq!(c, eocd);
    let store = Store::new(t.0.join("store"));
    let obj = store.install_archive(&dest, &pin).unwrap();
    assert_eq!(obj.digest, pin.sha256);
    assert_eq!(obj.pin.as_ref(), Some(&pin));
    assert_eq!(store.install_archive(&dest, &pin).unwrap().root, obj.root);
    fs::remove_file(dest).unwrap();
    fs::remove_dir_all(stage).unwrap();
    assert_eq!(store.open(&pin.sha256).unwrap().pin, Some(pin.clone()));
    fs::write(obj.root.join("payload/data.bin"), b"changed").unwrap();
    assert_eq!(store.open(&pin.sha256).unwrap_err().code(), "PKG-019");
}

#[test]
fn authenticates_before_extracting_then_checks_central_directory_and_inventory_pins() {
    let t = Temp::new();
    let stage = t.stage();
    let file = t.0.join("input.zip");
    let pin = pack(&stage, &file).unwrap();
    let original = fs::read(&file).unwrap();
    let root = t.0.join("install");
    let store = Store::new(&root);
    let missing = store
        .install_archive(&t.0.join("absent/input.zip"), &pin)
        .unwrap_err();
    assert_eq!(missing.code(), "PKG-015");
    assert!(missing.to_string().contains(&pin.sha256));
    never_published(&root);
    let expect = |pin: &PackagePin, code: &str| {
        assert_eq!(store.install_archive(&file, pin).unwrap_err().code(), code);
        never_published(&root);
    };
    let mut changed = original.clone();
    changed[0] ^= 1;
    fs::write(&file, &changed).unwrap();
    expect(&pin, "PKG-016");
    fs::write(&file, &original[..original.len() - 1]).unwrap();
    expect(&pin, "PKG-016");
    let mut same_size = original.clone();
    let eocd = same_size.len() - 22;
    let cd = u32::from_le_bytes(same_size[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    same_size[cd + 38] ^= 1;
    fs::write(&file, &same_size).unwrap();
    let mut external_pin = pin.clone();
    external_pin.sha256 = sha(&same_size);
    expect(&external_pin, "PKG-017");
    fs::write(&file, original).unwrap();
    let mut wrong = pin.clone();
    wrong.manifest_sha256 = "0".repeat(64);
    expect(&wrong, "PKG-018");
    let mut wrong = pin;
    wrong.inventory_sha256 = "0".repeat(64);
    expect(&wrong, "PKG-018");
}

#[test]
fn author_inventory_cannot_enter_zip_and_existing_archive_is_not_replaced() {
    let t = Temp::new();
    let stage = t.stage();
    let path = t.0.join("one.zip");
    let pin = pack(&stage, &path).unwrap();
    fs::write(stage.join("payload/data.bin"), b"other bytes").unwrap();
    assert_eq!(pack(&stage, &path).unwrap_err().code(), "PKG-020");
    assert_eq!(sha(&fs::read(&path).unwrap()), pin.sha256);
    fs::write(stage.join("package.json"), b"{}\n").unwrap();
    let new = t.0.join("two.zip");
    assert_eq!(pack(&stage, &new).unwrap_err().code(), "PKG-017");
    assert!(!new.exists());
}

#[test]
fn semantic_digest_normalizes_ranges_and_orders_unicode_keys_as_utf16() {
    let t = Temp::new();
    let path = t.0.join("sco-extension.toml");
    let text = r#"schema=1
[plugin]
id="p"
name="P"
version="1.0.0"
kind="profile"
license="MIT"
[platform]
target="any"
sdk=">= 3.0, <4.0, >=3.0.0"
[profile]
host="test"
[profile.host_config]
""="bmp"
"𐀀"="astral"
"#;
    fs::write(&path, text).unwrap();
    let profile = read_manifest(&path).unwrap();
    // U+10000 begins with UTF-16 D800, before U+E000 (the UTF-8 byte order is opposite).
    let reference = "{\"dependencies\":{},\"optional\":{},\"permissions\":{\"capabilities\":[]},\"platform\":{\"sdk\":\"<4.0.0,>=3.0.0\",\"target\":\"any\"},\"plugin\":{\"id\":\"p\",\"kind\":\"profile\",\"license\":\"MIT\",\"name\":\"P\",\"version\":\"1.0.0\"},\"profile\":{\"config\":{},\"host\":\"test\",\"host_config\":{\"𐀀\":\"astral\",\"\":\"bmp\"},\"providers\":{}},\"requires\":{},\"schema\":1}\n";
    assert_eq!(
        profile.normalized_hash(false).unwrap(),
        sha(reference.as_bytes())
    );
    fs::write(&path, text.replace(">= 3.0, <4.0, >=3.0.0", "<4.0.0,>=3.0")).unwrap();
    assert_eq!(
        read_manifest(&path)
            .unwrap()
            .normalized_hash(false)
            .unwrap(),
        sha(reference.as_bytes())
    );
}

#[test]
fn canonical_lock_moves_with_store_and_never_substitutes_an_installed_release() {
    let t = Temp::new();
    let stage = t.stage();
    let archive = t.0.join("sample.zip");
    let pin = pack(&stage, &archive).unwrap();
    let root = t.0.join("old");
    let store = Store::new(&root);
    let object = store.install_archive(&archive, &pin).unwrap();
    let candidate = Candidate::installed(&object).unwrap();
    let path = t.0.join("sco-extension.toml");
    let profile_text = MANIFEST
        .replace("'sample'", "'profile'")
        .replace("'data'", "'profile'")
        + "\n[profile]\nhost='test'\n[dependencies]\nsample='>=1.0.0'\n";
    fs::write(&path, &profile_text).unwrap();
    let profile = read_manifest(&path).unwrap();
    let target = TargetReceipt {
        host: "test".into(),
        host_sha256: "f".repeat(64),
        runtime: "3.0.0".into(),
        sdk: "3.0.0".into(),
        abi: None,
        target: "windows-x86_64".into(),
        game_build: None,
        kinds: vec![Kind::Data],
        protocols: Default::default(),
    };
    let lock = resolve(&profile, &target, &[candidate]).unwrap();
    let pub_path = t.0.join("sco.lock.json");
    lock.write_new(&pub_path).unwrap();
    let bytes = fs::read(&pub_path).unwrap();
    assert_eq!(Lock::read(&pub_path).unwrap(), lock);
    let text = String::from_utf8(bytes.clone()).unwrap();
    for malformed in [
        text.trim_end().to_owned(),
        text.replace("\"schema\":1", "\"schema\":1,\"schema\":1"),
        text.replace("\"index_packages_sha256\":null,", ""),
        format!(" {text}"),
    ] {
        assert_eq!(
            Lock::from_bytes(malformed.as_bytes()).unwrap_err().code(),
            "PKG-013"
        );
    }
    let mut other_target = target.clone();
    other_target.host_sha256 = "a".repeat(64);
    assert_eq!(
        lock.replay(&profile, &other_target, &store, &[])
            .unwrap_err()
            .code(),
        "PKG-014"
    );
    let mut wrong = lock.clone();
    wrong.packages[0].bytes = Some(pin.bytes - 1);
    assert_eq!(
        wrong
            .replay(&profile, &target, &store, &[])
            .unwrap_err()
            .code(),
        "PKG-014"
    );
    assert_eq!(wrong.write_new(&pub_path).unwrap_err().code(), "PKG-020");
    assert_eq!(fs::read(&pub_path).unwrap(), bytes);
    let moved = t.0.join("moved");
    fs::rename(root, &moved).unwrap();
    let store = Store::new(&moved);
    assert_eq!(
        lock.replay(&profile, &target, &store, &[]).unwrap()["sample"],
        pin.sha256
    );
    let original = moved.join("store/sha256").join(&pin.sha256);
    fs::remove_dir_all(original).unwrap();
    fs::write(
        stage.join("sco-extension.toml"),
        MANIFEST.replace("1.0.0", "2.0.0"),
    )
    .unwrap();
    let newer = t.0.join("new.zip");
    let replacement = pack(&stage, &newer).unwrap();
    store.install_archive(&newer, &replacement).unwrap();
    assert_eq!(
        lock.replay(&profile, &target, &store, &[])
            .unwrap_err()
            .code(),
        "PKG-015"
    );
}
