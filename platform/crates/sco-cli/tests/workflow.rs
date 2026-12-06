// SPDX-License-Identifier: GPL-3.0-only

use serde_json::Value;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const SCO: &str = env!("CARGO_BIN_EXE_sco");
const PROJECT: &str = "project with spaces";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        // The executable's profile directory is under the actual Cargo target directory,
        // including when --target-dir or a relative CARGO_TARGET_DIR selected it.
        let profile = Path::new(SCO).parent().expect("sco binary directory");
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = profile.join(format!("sco-workflow-{}-{serial}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create {}: {error}", dir.display()),
            }
        }
    }

    fn sco(&self) -> Command {
        let mut command = Command::new(SCO);
        command
            .current_dir(&self.0)
            .env_remove("SCO_HOST")
            .env_remove("SCO_SDK")
            .env("CARGO_TARGET_DIR", self.0.join("cargo-target"));
        command
    }

    fn action(&self, action: &str, options: &[&str]) -> Command {
        let mut command = self.sco();
        command.arg(action);
        if action == "new" {
            let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).with_file_name("sco-sdk");
            command.arg("--sdk").arg(sdk);
        }
        command.args(options);
        command
    }

    fn json(&self, action: &str, options: &[&str], exit: i32, code: Option<&str>) -> Value {
        let output = self
            .action(action, options)
            .arg("--json")
            .output()
            .expect("launch sco");
        outcome(output, action, exit, code)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn outcome(output: Output, action: &str, exit: i32, code: Option<&str>) -> Value {
    // from_slice requires a complete value and consumes all non-whitespace. Progress messages,
    // leaked compiler output or a second result on stdout are failures, even on an error exit.
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "expected one JSON outcome for {action}: {error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.code(), Some(exit), "{value}");
    assert_eq!(value["schema"], 1, "{value}");
    assert_eq!(value["action"], action, "{value}");
    assert_eq!(value["exit_code"], exit, "{value}");
    assert_eq!(value["ok"], exit == 0, "{value}");
    if let Some(code) = code {
        assert_eq!(value["diagnostics"][0]["code"], code, "{value}");
    }
    value
}

#[test]
fn help_and_version_do_not_start_an_action() {
    let scratch = Scratch::new();
    let info = |args: &[&str]| {
        let output = scratch.sco().args(args).output().expect("launch sco");
        assert_eq!(output.status.code(), Some(0));
        String::from_utf8(output.stdout).unwrap()
    };
    let help = info(&[]);
    for action in ["new", "build", "check", "test"] {
        assert!(help.contains(action), "{help}");
    }
    assert!(info(&["test", "--help"]).contains("--report"));
    assert!(info(&["--version"]).contains(env!("CARGO_PKG_VERSION")));
    let unknown = scratch.sco().arg("sim").output().unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8(unknown.stderr)
        .unwrap()
        .contains("CLI-001"));
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
}

#[test]
fn invalid_arguments_and_unavailable_selections_are_not_successful_actions() {
    let scratch = Scratch::new();
    let reject = |argv: &[&str], exit, code| {
        let output = scratch.sco().args(argv).arg("--json").output().unwrap();
        outcome(output, argv[0], exit, Some(code));
    };
    reject(&["new", "--dest"], 2, "CLI-001");
    reject(&["new", "--id", "one", "--id", "two"], 2, "CLI-001");
    reject(&["build", "--built"], 2, "CLI-001");
    reject(&["new", "--lang", "lua"], 3, "CLI-003");
    reject(&["new", "--runtime", "wasm"], 3, "CLI-004");
    reject(&["test", "--suite", "unit"], 5, "CLI-010");
    let output = scratch
        .sco()
        .args(["--json", "--timeout", "oops", "check"])
        .output()
        .unwrap();
    outcome(output, "check", 2, Some("CLI-001"));
    assert!(!scratch.0.join("sco-extension.toml").exists());
}

#[test]
fn new_refuses_an_unrelated_existing_file_without_touching_it() {
    let scratch = Scratch::new();
    let dest = scratch.0.join(PROJECT);
    fs::create_dir(&dest).unwrap();
    let sentinel = dest.join("unrelated file.txt");
    let original: &[u8] = b"author content\r\n\x00do not overwrite\n";
    fs::write(&sentinel, original).unwrap();

    scratch.json(
        "new",
        &["--dest", PROJECT, "--id", "hello"],
        4,
        Some("CLI-007"),
    );
    assert_eq!(fs::read(&sentinel).unwrap(), original);
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
}

#[test]
fn invalid_manifest_preserves_the_package_cause_in_json_and_text() {
    let scratch = Scratch::new();
    let created = scratch
        .action("new", &["--dest", PROJECT, "--id", "hello"])
        .output()
        .expect("launch sco new");
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let text = String::from_utf8(created.stdout).unwrap();
    assert!(
        text.contains("project-created") && text.contains("sco-extension.toml"),
        "{text}"
    );
    fs::write(
        scratch.0.join(PROJECT).join("sco-extension.toml"),
        "schema = [\n",
    )
    .unwrap();

    let refusal = scratch.json("check", &["--project", PROJECT], 4, Some("CLI-006"));
    let cause = &refusal["diagnostics"][0]["cause"];
    assert_eq!(cause["layer"], "package", "{refusal}");
    assert_eq!(cause["code"], "PKG-001", "{refusal}");

    let checked = scratch
        .action("check", &["--project", PROJECT])
        .output()
        .unwrap();
    assert_eq!(checked.status.code(), Some(4));
    let text = String::from_utf8(checked.stderr).unwrap();
    assert!(
        text.contains("CLI-006") && text.contains("PKG-001"),
        "{text}"
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn selected_inventory_capability_builds_with_the_author_projection() {
    let scratch = Scratch::new();
    scratch.json(
        "new",
        &[
            "--dest",
            PROJECT,
            "--id",
            "inventory",
            "--cap",
            "game.inventory.read@2.0",
        ],
        0,
        None,
    );
    let built = scratch.json("build", &["--project", PROJECT], 0, None);
    let entry = built["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["role"] == "native-entry")
        .expect("Cargo's selected DLL must be staged");
    assert!(Path::new(entry["path"].as_str().unwrap()).is_file());
    scratch.json("check", &["--project", PROJECT, "--built"], 0, None);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn compiler_only_input_changed_after_rustc_link_refuses_receipt() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    let scratch = Scratch::new();
    scratch.json("new", &["--dest", PROJECT, "--id", "race"], 0, None);
    let project = scratch.0.join(PROJECT);
    let fixture = project.join("include data.txt");
    fs::write(&fixture, b"A").unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(project.join("src/lib.rs"))
        .unwrap()
        .write_all(
            b"\n#[no_mangle]\npub extern \"C\" fn fixture_byte() -> u8 { include_bytes!(\"../include data.txt\")[0] }\n",
        )
        .unwrap();

    // Delegate to the actual compiler. Only the selected crate signals, after rustc
    // produced its DLL and dep-info but before Cargo may publish them and exit.
    let wrapper_source = scratch.0.join("hold.rs");
    let wrapper = scratch.0.join("hold.exe");
    fs::write(
        &wrapper_source,
        r#"
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{self, Command};
use std::time::Duration;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let rustc = args.next().unwrap();
    let args: Vec<_> = args.collect();
    let status = Command::new(rustc).args(&args).status().unwrap();
    if status.success() && args.windows(2).any(|a| a[0] == "--crate-name" && a[1] == "sco_extension") {
        let mut barrier = TcpStream::connect(std::env::var("SCO_TEST_RUSTC_BARRIER").unwrap()).unwrap();
        barrier.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        barrier.write_all(b"linked").unwrap();
        let mut release = [0];
        barrier.read_exact(&mut release).unwrap();
        assert_eq!(&release, b"!");
    }
    process::exit(status.code().unwrap_or(1));
}
"#,
    )
    .unwrap();
    let rustc = std::env::var_os("RUSTC")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO")).with_file_name("rustc.exe"));
    let output = Command::new(rustc)
        .arg(&wrapper_source)
        .arg("-o")
        .arg(&wrapper)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let barrier = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = barrier.local_addr().unwrap();
    let mut build = scratch.action("build", &["--project", PROJECT, "--json"]);
    build
        .env("RUSTC_WRAPPER", wrapper)
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env("SCO_TEST_RUSTC_BARRIER", addr.to_string());
    let output = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let output = build.output();
            // Unblock the receiver even if Cargo refused before reaching rustc.
            let _ = TcpStream::connect(addr).and_then(|mut stream| stream.write_all(b"exited"));
            output.unwrap()
        });
        let (mut held, _) = barrier.accept().unwrap();
        held.set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        let mut message = [0; 6];
        held.read_exact(&mut message).unwrap();
        if &message != b"linked" {
            let result = worker.join().unwrap();
            panic!(
                "rustc did not reach the post-link barrier: {}",
                String::from_utf8_lossy(&result.stdout)
            );
        }
        fs::write(&fixture, b"B").unwrap();
        held.write_all(b"!").unwrap();
        worker.join().unwrap()
    });
    let refused = outcome(output, "build", 3, Some("CLI-004"));
    let diagnostic = &refused["diagnostics"][0];
    assert_eq!(diagnostic["stage"], "cargo dep-info", "{refused}");
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("include data.txt"),
        "{refused}"
    );
    assert!(
        refused["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| { step["stage"] == "cargo-build" && step["exit_code"] == 0 }),
        "{refused}"
    );
    assert!(!project.join(".sco/build.json").exists());
    scratch.json(
        "check",
        &["--project", PROJECT, "--built"],
        3,
        Some("CLI-004"),
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn relocated_provider_free_first_load_requires_a_current_untampered_build() {
    use std::io::{Read, Seek, SeekFrom, Write};

    let seed = Scratch::new();
    seed.json("new", &["--dest", PROJECT, "--id", "seed"], 0, None);
    let extracted = seed.0.join(PROJECT).join("sco-sdk-source/sco-sdk");
    let original = Scratch::new();
    let new = original
        .sco()
        .args([
            "new",
            "--dest",
            PROJECT,
            "--id",
            "hello",
            "--lang",
            "rust",
            "--runtime",
            "native",
            "--json",
            "--sdk",
        ])
        .arg(&extracted)
        .output()
        .unwrap();
    outcome(new, "new", 0, None);
    let scratch = Scratch::new();
    let project = scratch.0.join(PROJECT);
    fs::rename(original.0.join(PROJECT), &project).unwrap();
    drop(original);
    drop(seed);
    assert!(!extracted.exists());

    let refuse_before_host = |exit, code| {
        // Supply a real executable rather than rely on a missing host. Neither its target
        // probe nor its lifecycle invocation is permitted before this input is verified.
        let result = scratch.json(
            "test",
            &[
                "--project",
                PROJECT,
                "--suite",
                "first-load",
                "--host",
                SCO,
                "--report",
                "must-not-exist.json",
            ],
            exit,
            Some(code),
        );
        for step in result["steps"].as_array().expect("ordered steps") {
            let program = step["program"]
                .as_str()
                .and_then(|p| Path::new(p).file_name());
            if program == Path::new(SCO).file_name()
                || matches!(
                    step["stage"].as_str(),
                    Some("describe-target" | "first-load")
                )
            {
                assert_eq!(step["state"], "not-run", "{result}");
                assert!(step["pid"].is_null(), "{result}");
            }
        }
        assert!(!scratch.0.join("must-not-exist.json").exists());
    };
    refuse_before_host(3, "CLI-004");

    let source = scratch.0.join(PROJECT).join("src/lib.rs");
    let original = fs::read(&source).unwrap();
    let append_source = |bytes: &[u8]| {
        fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    };
    append_source(b"\ncompile_error!(\"intentional workflow compile failure\");\n");
    let checked = scratch.json(
        "check",
        &[
            "--project",
            PROJECT,
            "--output-limit",
            "4096",
            "--timeout",
            "60",
        ],
        0,
        None,
    );
    assert_eq!(checked["inputs"]["execution"]["timeout_secs"], 60);
    assert_eq!(checked["inputs"]["execution"]["output_limit"], 4096);
    assert!(
        checked["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tag| tag == "static-checked"),
        "{checked}"
    );
    let work = scratch.0.join(PROJECT).join(".sco");
    assert!(!work.join("build.json").try_exists().unwrap());
    if work.try_exists().unwrap() {
        for generation in fs::read_dir(&work).unwrap() {
            let payload = generation.unwrap().path().join("stage/payload");
            if payload.is_dir() {
                for file in fs::read_dir(payload).unwrap() {
                    let path = file.unwrap().path();
                    assert_ne!(
                        path.extension(),
                        Some(std::ffi::OsStr::new("dll")),
                        "source-only check staged {}",
                        path.display()
                    );
                }
            }
        }
    }
    let compile = scratch.json("build", &["--project", PROJECT], 5, Some("CLI-008"));
    let failed = compile["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["state"] == "failed")
        .unwrap_or_else(|| panic!("no failed compiler step: {compile}"));
    assert!(
        ["stdout", "stderr"]
            .into_iter()
            .filter_map(|stream| failed[stream]["tail"].as_str())
            .any(|text| text.contains("intentional workflow compile failure")),
        "{compile}"
    );
    assert_eq!(
        failed["exit_code"], 101,
        "raw Cargo exit is not the CLI exit: {compile}"
    );

    fs::write(&source, &original).unwrap();
    let fixture = scratch.0.join(PROJECT).join("fixture data.txt");
    let initial = b"first load\n";
    fs::write(&fixture, initial).unwrap();
    append_source(b"\nconst _: &[u8] = include_bytes!(\"../fixture data.txt\");\n");
    let build = scratch.json("build", &["--project", PROJECT], 0, None);
    let vendored_sdk = fs::canonicalize(project.join("sco-sdk-source/sco-sdk")).unwrap();
    assert_eq!(
        Path::new(build["inputs"]["sdk"].as_str().unwrap()),
        vendored_sdk
    );
    let entry = build["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["role"] == "native-entry")
        .and_then(|artifact| artifact["path"].as_str())
        .unwrap_or_else(|| panic!("no staged native entry in build outcome: {build}"));
    let entry = scratch.0.join(entry);

    // Only the compiler-reported input outside src changes, not the Rust or manifest.
    fs::write(&fixture, b"other data\n").unwrap();
    refuse_before_host(3, "CLI-004");
    fs::write(&fixture, initial).unwrap();
    scratch.json("check", &["--project", PROJECT, "--built"], 0, None);
    let sdk_input = vendored_sdk.join("src/lib.rs");
    let sdk_bytes = fs::read(&sdk_input).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&sdk_input)
        .unwrap()
        .write_all(b"\n// wrong source kit contents\n")
        .unwrap();
    refuse_before_host(3, "CLI-004");
    fs::write(sdk_input, sdk_bytes).unwrap();

    // A real host can exit zero after a successful lifecycle, even when the author's assertion
    // did not happen. That must be a failed test, not a successful run of some other case.
    let case_path = scratch.0.join(PROJECT).join("sco-first-load.toml");
    let case = fs::read_to_string(&case_path).unwrap();
    let wrong = case.replace("hello.ready=ready", "unexpected-first-load-status");
    assert_ne!(case, wrong);
    fs::write(&case_path, wrong).unwrap();
    let host = build_host();
    let result = scratch
        .action(
            "test",
            &[
                "--project",
                PROJECT,
                "--report",
                "wrong-case.json",
                "--json",
            ],
        )
        .arg("--host")
        .arg(&host)
        .output()
        .unwrap();
    let failed_case = outcome(result, "test", 5, Some("CLI-011"));
    assert_eq!(failed_case["first_load"]["host_exit"], 0);
    assert_eq!(failed_case["first_load"]["failed"], 1);
    let report: Value =
        serde_json::from_slice(&fs::read(scratch.0.join("wrong-case.json")).unwrap()).unwrap();
    let observed = &report["extensions"][0];
    assert_eq!(report["state"], "stopped");
    assert_eq!(observed["result"], 0);
    assert_eq!(observed["retirement"], "retired");
    assert_eq!(observed["status"]["kind"], "status");
    assert_eq!(observed["status"]["text"], "hello.ready=ready");
    assert_eq!(observed["observations"].as_array().unwrap().len(), 0);
    fs::write(case_path, case).unwrap();

    let result = scratch
        .action(
            "test",
            &[
                "--project",
                PROJECT,
                "--report",
                "first-load.json",
                "--json",
                "--host",
            ],
        )
        .arg(&host)
        .env("TMP", scratch.0.join("cargo-target"))
        .output()
        .unwrap();
    let passed = outcome(result, "test", 0, None);
    let witness = &passed["first_load"];
    let report: Value =
        serde_json::from_slice(&fs::read(scratch.0.join("first-load.json")).unwrap()).unwrap();
    let row = &report["extensions"][0];
    assert_eq!(witness["passed"], 1);
    assert_eq!(witness["host_exit"], 0);
    assert_eq!(report["state"], "stopped");
    assert!(report["providers"].as_array().unwrap().is_empty());
    assert_eq!(row["status"], observed["status"]);
    assert_eq!(row["entry_sha256"], witness["binary_sha256"]);
    assert_eq!(row["digest"], witness["package_sha256"]);
    assert_eq!(row["loaded_path"], witness["installed_entry"]);
    let loaded = Path::new(row["loaded_path"].as_str().unwrap());
    assert_ne!(loaded, entry);
    assert!(loaded
        .components()
        .any(|component| component.as_os_str() == "store"));
    let cargo_target = fs::canonicalize(scratch.0.join("cargo-target")).unwrap();
    let build_root = fs::canonicalize(&work).unwrap();
    assert!(
        !loaded.starts_with(&cargo_target),
        "installed inside Cargo: {loaded:?}"
    );
    assert!(
        !loaded.starts_with(&build_root),
        "installed inside the build: {loaded:?}"
    );
    assert!(entry.is_file(), "author's staged DLL was removed");

    let extra = entry.with_file_name("not-produced-by-build.bin");
    fs::File::create_new(&extra)
        .unwrap()
        .write_all(b"unrecorded payload")
        .unwrap();
    scratch.json(
        "check",
        &["--project", PROJECT, "--built"],
        4,
        Some("CLI-012"),
    );
    fs::remove_file(extra).unwrap();

    // Change exactly one byte without changing the length or manifest, isolating the hash check.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(entry)
        .unwrap();
    let offset = file.seek(SeekFrom::End(-1)).unwrap();
    let mut byte = [0];
    file.read_exact(&mut byte).unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(&[byte[0] ^ 1]).unwrap();
    drop(file);
    refuse_before_host(4, "CLI-012");
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn build_host() -> PathBuf {
    let profile = Path::new(SCO).parent().unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "build",
            "--locked",
            "--offline",
            "-p",
            "sco-host-headless",
            "--no-default-features",
            "--bin",
            "sco-host",
            "--message-format=json-render-diagnostics",
            "--target-dir",
        ])
        .arg(profile.parent().unwrap())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "host build: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
        .stdout
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice::<Value>(line).unwrap())
        .find_map(|m| {
            (m["reason"] == "compiler-artifact" && m["target"]["name"] == "sco-host")
                .then(|| m["executable"].as_str().map(PathBuf::from))
                .flatten()
        })
        .expect("Cargo did not return the compiled sco-host")
}
