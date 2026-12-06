// SPDX-License-Identifier: GPL-3.0-only
#![cfg(all(windows, target_arch = "x86_64"))]

use sco_abi::{HostApi, HOST_BASE_SIZE};
use sco_contracts::{BAD_ARGUMENT, OK, PERMISSION_DENIED, VERSION_INCOMPATIBLE};
use sco_kernel::Kernel;
use sco_package::{pack, sha256_file, Store};
use sco_plugin_native::{Candidate, LoadError, NativeLibrary};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, ptr};

const FIXTURE: &str = "bootstrap-fixture";
const ENTRY: &str = "consumer.dll";
const STORE: &str = "SCO_BOOTSTRAP_STORE";
const DIGEST: &str = "SCO_BOOTSTRAP_DIGEST";
const MODE: &str = "SCO_BOOTSTRAP_MODE";
const MAP_EVENT: &str = "SCO_BOOTSTRAP_MAP_EVENT";
const MANIFEST: &str = r#"schema = 1
[plugin]
id = "bootstrap-fixture"
name = "Bootstrap Fixture"
version = "1.0.0"
kind = "native"
license = "GPL-3.0-only"
entry = "payload/consumer.dll"
[platform]
sdk = ">=3.0, <4.0"
target = "windows-x86_64"
abi = "2.0"
"#;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(attrs: *const c_void, manual: i32, initial: i32, name: *const u16) -> isize;
    fn CloseHandle(handle: isize) -> i32;
    fn WaitForSingleObject(handle: isize, millis: u32) -> u32;
    fn GetModuleHandleW(name: *const u16) -> isize;
}

struct Event(isize);

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = fs::canonicalize(env::temp_dir()).unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = root.join(format!("sco-bootstrap-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install(root: &Path, ops: bool) -> String {
    let stage = root.join("build-input");
    let payload = stage.join("payload");
    fs::create_dir_all(&payload).unwrap();
    fs::write(stage.join("sco-extension.toml"), MANIFEST).unwrap();
    let includes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bootstrap/consumer.c");
    let mut compile = Command::new("cl.exe");
    compile
        .current_dir(root)
        .args([
            "/nologo", "/TC", "/std:c11", "/W4", "/WX", "/LD", "/MT", "/I",
        ])
        .arg(includes);
    if ops {
        compile.arg("/DREQUIRED_HOST_SIZE=SCO_ABI2_HOST_OPS_SIZE");
    }
    let dll = payload.join(ENTRY);
    assert!(compile
        .arg(fixture)
        .arg(format!("/Fe:{}", dll.display()))
        .args(["/link", "/IMPLIB:consumer.lib"])
        .status()
        .unwrap()
        .success());
    let archive = root.join("fixture.zip");
    let pin = pack(&stage, &archive).unwrap();
    let store = Store::new(root.join("installed"));
    let altered = root.join("altered.zip");
    fs::copy(&archive, &altered).unwrap();
    flip_last_byte(&altered);
    let error = store.install_archive(&altered, &pin).unwrap_err();
    assert_eq!(error.code(), "PKG-016");
    assert!(!root.join("installed").exists());
    fs::remove_file(altered).unwrap();
    store.install_archive(&archive, &pin).unwrap();
    fs::remove_file(archive).unwrap();
    fs::remove_dir_all(stage).unwrap();
    pin.sha256
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn refusal(result: Result<NativeLibrary, LoadError>) -> LoadError {
    match result {
        Ok(_) => panic!("unexpected native admission"),
        Err(error) => error,
    }
}

fn flip_last_byte(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(path, bytes).unwrap();
}

#[test]
fn installed_selected_dll() {
    if let Some(mode) = env::var_os(MODE) {
        observer(mode.to_str().unwrap());
        return;
    }
    let scratch = Scratch::new();
    for (ops, modes) in [
        (false, &(["base", "untrusted", "entry-changed"])[..]),
        (true, &["ops-refused"][..]),
    ] {
        let label = if ops { "ops" } else { "base" };
        let root = scratch.0.join(label);
        let digest = install(&root, ops);
        for mode in modes {
            let child = Command::new(env::current_exe().unwrap())
                .args(["--exact", "installed_selected_dll", "--nocapture"])
                .env(MODE, mode)
                .env(STORE, root.join("installed"))
                .env(DIGEST, &digest)
                .env(
                    MAP_EVENT,
                    format!("Local\\SCO-Bootstrap-{}-{mode}", std::process::id()),
                )
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{mode}: {}{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
        }
    }
}

fn observer(mode: &str) {
    let name = env::var_os(MAP_EVENT).unwrap();
    let event = Event(unsafe { CreateEventW(ptr::null(), 1, 0, wide(Path::new(&name)).as_ptr()) });
    assert_ne!(event.0, 0);
    let store = Store::new(env::var_os(STORE).unwrap());
    let digest = env::var(DIGEST).unwrap();
    let installed = store.open(&digest).unwrap().entry.unwrap();
    let canonical = fs::canonicalize(&installed).unwrap();
    let expected_entry = sha256_file(&installed).unwrap();
    let candidate = Candidate::open(&store, &digest).unwrap();
    let admission = candidate.admit(FIXTURE, "3.0.0", "3.0.0").unwrap();
    let kernel = Kernel::new();
    let host = kernel.host_table();
    assert_eq!(
        (size_of::<HostApi>() as u32, host.size),
        (HOST_BASE_SIZE, HOST_BASE_SIZE)
    );
    if mode == "entry-changed" {
        flip_last_byte(&installed);
    }
    let trusted = (mode != "untrusted").then_some(digest.as_str());
    // SAFETY: This child runs one host lane and only the explicit fixture digest is trusted.
    let loaded = unsafe { admission.load(&store, host, trusted) };
    match mode {
        "untrusted" | "entry-changed" => {
            let error = refusal(loaded);
            let expected = if mode == "untrusted" {
                ("trust", PERMISSION_DENIED)
            } else {
                ("store", BAD_ARGUMENT)
            };
            assert_eq!((error.stage, error.result), expected);
            assert!(error.loaded_path.is_none());
            assert!(error.entry_sha256.is_none());
            const WAIT_TIMEOUT: u32 = 258;
            assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_TIMEOUT);
        }
        "ops-refused" => {
            let error = refusal(loaded);
            assert_eq!((error.stage, error.result), ("query", VERSION_INCOMPATIBLE));
            assert_eq!(error.loaded_path.as_deref(), Some(canonical.as_path()));
            assert_eq!(error.entry_sha256.as_deref(), Some(expected_entry.as_str()));
            assert!(error.unloaded && !error.retained);
            assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, 0);
        }
        "base" => {
            let loaded = loaded.unwrap();
            assert_eq!(loaded.path(), canonical);
            assert_eq!(loaded.entry_sha256(), expected_entry);
            assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, 0);
            let descriptor = loaded.descriptor();
            assert!(kernel.reports().is_empty());
            kernel
                .turn(|| {
                    let owner = kernel.create_owner(FIXTURE, &[], &[]).unwrap();
                    let mut state = ptr::null_mut();
                    assert_eq!(
                        kernel
                            .invoke_callback(owner, || unsafe {
                                (descriptor.initialise)(host, owner, &mut state)
                            })
                            .code,
                        OK
                    );
                    kernel.begin_activation(owner).unwrap();
                    assert_eq!(
                        kernel
                            .invoke_callback(owner, || unsafe {
                                (descriptor.activate)(owner, state)
                            })
                            .code,
                        OK
                    );
                    kernel.commit(owner).unwrap();
                    assert_eq!(
                        kernel
                            .invoke_callback(owner, || unsafe {
                                (descriptor.deactivate)(owner, state)
                            })
                            .code,
                        OK
                    );
                    kernel.begin_shutdown(owner).unwrap();
                    kernel.begin_retire(owner).unwrap();
                    assert_eq!(
                        kernel
                            .invoke_callback(owner, || unsafe { (descriptor.retire)(owner, state) })
                            .code,
                        OK
                    );
                    kernel.finish_retire(owner).unwrap();
                    assert!(kernel.owner_id(owner).is_none());
                })
                .unwrap();
            let reports = kernel.reports();
            assert_eq!(
                reports
                    .iter()
                    .map(|report| report.text.as_str())
                    .collect::<Vec<_>>(),
                [
                    "fixture:init",
                    "fixture:active",
                    "fixture:inactive",
                    "fixture:retired"
                ]
            );
            let name = wide(&canonical);
            assert_ne!(unsafe { GetModuleHandleW(name.as_ptr()) }, 0);
            unsafe { loaded.unload() }.unwrap();
            assert_eq!(unsafe { GetModuleHandleW(name.as_ptr()) }, 0);
        }
        _ => panic!("unknown observer mode"),
    }
}
