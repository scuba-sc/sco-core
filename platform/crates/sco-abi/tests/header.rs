// SPDX-License-Identifier: GPL-3.0-only
#[path = "support/matrix.rs"]
mod matrix;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CRATE: &str = env!("CARGO_MANIFEST_DIR");
const NATIVE: &str = "tests/native";

#[test]
fn checked_in_header_is_current() {
    assert!(
        include_bytes!("../../../include/sco_abi2.h") == sco_abi::header::generate().as_bytes(),
        "run cargo xtask header",
    );
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        // create_dir claims the name atomically; no stale path is opened or removed on failure.
        let parent = env::temp_dir();
        for n in 0.. {
            let path = parent.join(format!("sco-abi-layout-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
        unreachable!()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(cmd: &mut Command) {
    let output = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        output.status.success(),
        "{cmd:?}: {}\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Compiler {
    exe: OsString,
    msvc: bool,
}
impl Compiler {
    fn select(cpp: bool) -> Self {
        let var = if cpp { "CXX" } else { "CC" };
        let exe = env::var_os(var).unwrap_or_else(|| {
            OsString::from(if cfg!(windows) {
                "cl.exe"
            } else if cpp {
                "c++"
            } else {
                "cc"
            })
        });
        let stem = Path::new(&exe)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let msvc = stem.eq_ignore_ascii_case("cl") || stem.eq_ignore_ascii_case("clang-cl");
        Self { exe, msvc }
    }

    fn compile(&self, build: &Path, file: &str, object: &str, use_header: bool) -> Command {
        let cpp = file.ends_with(".cpp");
        let mut cmd = Command::new(&self.exe);
        cmd.current_dir(build);
        if self.msvc {
            cmd.args(["/nologo", "/W4", "/WX", "/c"]);
            cmd.arg(if cpp { "/std:c++20" } else { "/std:c11" });
            cmd.arg(format!("/Fo{object}"));
            if use_header {
                cmd.arg("/Ipublic");
            }
        } else {
            cmd.args([
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                "-fPIC",
                "-fvisibility=hidden",
            ]);
            cmd.arg(if cpp { "-std=c++20" } else { "-std=c11" });
            cmd.args(["-o", object]);
            if use_header {
                cmd.args(["-I", "public"]);
            }
        }
        cmd.arg(Path::new("probes").join(file));
        cmd
    }

    fn link(&self, build: &Path, output: &str, objects: &[&str], shared: bool) {
        let mut cmd = Command::new(&self.exe);
        cmd.current_dir(build);
        if self.msvc {
            cmd.arg("/nologo").arg(format!("/Fe{output}"));
            if shared {
                cmd.arg("/LD");
            }
            cmd.args(objects);
        } else {
            cmd.args(["-o", output]);
            if shared {
                cmd.arg("-shared");
            }
            cmd.args(objects);
            if !cfg!(windows) && !shared {
                cmd.arg("-ldl");
            }
        }
        run(&mut cmd);
    }
}

fn expect_refusal(cmd: &mut Command, diagnostic: &str) {
    let output = cmd.output().unwrap_or_else(|err| panic!("{cmd:?}: {err}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && (stdout.contains(diagnostic) || stderr.contains(diagnostic)),
        "{cmd:?} must reject {diagnostic}: {}\n{stdout}{stderr}",
        output.status,
    );
}

#[test]
fn c11_and_cpp20_match_rust_and_run_frozen_abi20_reader() {
    let temp = Temp::new();
    let build = &temp.0;
    fs::create_dir(build.join("public")).unwrap();
    fs::create_dir(build.join("probes")).unwrap();
    let header = include_str!("../../../include/sco_abi2.h");
    let staged = build.join("public/sco_abi2.h");
    fs::write(&staged, header).unwrap();
    fs::write(build.join("probes/layout_checks.h"), matrix::checks()).unwrap();
    for source in [
        "frozen20.c",
        "current.c",
        "consumer.cpp",
        "producer.c",
        "helpers.c",
        "typed.c",
    ] {
        fs::copy(
            Path::new(CRATE).join(NATIVE).join(source),
            build.join("probes").join(source),
        )
        .unwrap();
    }
    let cc = Compiler::select(false);
    let cxx = Compiler::select(true);
    run(&mut cc.compile(build, "frozen20.c", "frozen.obj", false));
    for (source, object) in [
        ("current.c", "current.obj"),
        ("producer.c", "producer.obj"),
        ("helpers.c", "helpers.obj"),
        ("typed.c", "typed.obj"),
    ] {
        run(&mut cc.compile(build, source, object, true));
    }
    run(&mut cxx.compile(build, "consumer.cpp", "consumer.obj", true));
    let (binary, library) = if cfg!(windows) {
        ("layout.exe", "abi2_witness.dll")
    } else {
        ("layout", "abi2_witness.so")
    };
    cc.link(build, library, &["producer.obj"], true);
    cxx.link(
        build,
        binary,
        &[
            "current.obj",
            "consumer.obj",
            "frozen.obj",
            "producer.obj",
            "helpers.obj",
        ],
        false,
    );
    let mut run_layout = Command::new(build.join(binary));
    run_layout.current_dir(build);
    run(&mut run_layout);

    for flag in ["WRONG_LEASE", "WRONG_LITERAL", "WIDE_LITERAL"] {
        let mut command = cc.compile(build, "typed.c", "must-refuse.obj", true);
        command.arg(format!("{}{flag}", if cc.msvc { "/D" } else { "-D" }));
        expect_refusal(&mut command, "typed.c");
    }
    for (original, changed) in [
        (
            "    sco_operation_poll_fn operation_poll;\n",
            "    uint64_t moved;\n    sco_operation_poll_fn operation_poll;\n",
        ),
        (
            "typedef uint32_t sco_result;",
            "typedef int32_t sco_result;",
        ),
        (
            "sco_handle subscription, const sco_event * event);",
            "sco_handle subscription, sco_event * event);",
        ),
    ] {
        assert_eq!(header.matches(original).count(), 1, "{original}");
        fs::write(&staged, header.replacen(original, changed, 1)).unwrap();
        expect_refusal(
            &mut cc.compile(build, "current.c", "must-refuse.obj", true),
            "layout_checks.h",
        );
    }
    fs::write(&staged, header).unwrap();
    let mut wrong_export = cc.compile(build, "producer.c", "wrong-export.obj", true);
    wrong_export.arg(if cc.msvc {
        "/Dsco_extension_query=sco_wrong_query"
    } else {
        "-Dsco_extension_query=sco_wrong_query"
    });
    run(&mut wrong_export);
    cc.link(build, library, &["wrong-export.obj"], true);
    expect_refusal(&mut run_layout, "symbol != NULL");
}
