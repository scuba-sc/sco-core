# SPDX-License-Identifier: GPL-3.0-only
"""Record hosted qualification costs; does not publish or promote any artifact."""

import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
from time import perf_counter_ns

BUILD_REPEATS = 3
INSTALL_REPEATS = 24
MAX_BUILD_SECONDS = 900
CARGO = os.environ.get("CARGO", "cargo")
GUEST = Path("platform/examples/hello-wasm")
NATIVE_REFERENCE = Path("platform/examples/hello-rust/Cargo.toml")
TARGETS = {"x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"}


def checked(*args, env=None, cwd=None, timeout=MAX_BUILD_SECONDS):
    start = perf_counter_ns()
    proc = subprocess.run(args, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=timeout, check=False)
    elapsed = perf_counter_ns() - start
    if proc.returncode:
        print(proc.stdout.decode(errors="replace"), file=sys.stderr)
        print(proc.stderr.decode(errors="replace"), file=sys.stderr)
        raise RuntimeError(f"{Path(args[0]).name}: exit {proc.returncode}")
    return elapsed, proc.stdout


def text(*args, **kwargs):
    return checked(*args, **kwargs)[1].decode().strip()


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def installed_status(cli, env, pin):
    info = json.loads(checked(cli, "wasm", "status", "--json", env=env)[1])
    if (info["status"], info["sha256"], info["host_abi"], info["target"]) != (
        "installed", pin["sha256"], pin["host_abi"], pin["target"],
    ):
        raise ValueError("verified install did not report the exact offered bundle")
    return info


def native_flags(workspace, target_dir, windows):
    # Match the production builder's path mapping and linker flags, not its opt-in profile.
    cargo_home = os.environ.get("CARGO_HOME") or str(Path.home() / ".cargo")
    flags = []
    paths = ((str(workspace), "/src/sco-core"), (cargo_home, "/src/cargo"),
             (str(target_dir), "/build/sco-target"))
    for old, new in paths:
        spellings = dict.fromkeys((old, old.replace("\\", "/"), old.replace("/", "\\"))) if windows else [old]
        flags.extend(f"--remap-path-prefix={spelling}={new}" for spelling in spellings)
    if windows:
        flags.append("-Clink-arg=/Brepro")
    return "\x1f".join(flags)


def stage_guest_source(workspace, root):
    # Only the independently locked author project, not a second repository checkout.
    archive = checked("git", "archive", "HEAD", str(GUEST.as_posix()), cwd=workspace)[1]
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(root, filter="data")
    return root / GUEST / "Cargo.toml"


def clean_builds(workspace, root, env, target, xtask, suffix, repeats):
    native_host = None
    selected_bundle = None
    trials = []
    timings = root / "cargo-timings"
    timings.mkdir()
    for block in range(repeats):
        order = ("native", "wasm") if block % 2 == 0 else ("wasm", "native")
        trial = {"order": order}
        for route in order:
            print(f"Clean {route} build {block + 1}/{repeats}: {target}", flush=True)
            out = root / f"{route}-{block}"
            cargo_target = out.with_suffix(".cargo")
            child = {**env, "CARGO_TARGET_DIR": str(cargo_target)}
            if route == "native":
                child["CARGO_ENCODED_RUSTFLAGS"] = native_flags(workspace, cargo_target, bool(suffix))
                trial["native_host_ns"], _ = checked(
                    CARGO, "build", "--locked", "--offline", "--release", "--timings", "--target", target,
                    "-p", "sco-host-headless", "--features", "sco-host-headless/synthetic",
                    "--bin", "sco-host", env=child,
                )
                host = cargo_target / target / "release" / f"sco-host{suffix}"
                trial["native_host_bytes"] = host.stat().st_size
                trial["native_host_sha256"] = sha256(host)
                if block == 0:
                    native_host = root / f"native-stock{suffix}"
                    shutil.copy2(host, native_host)
            else:
                trial["bundle_build_ns"], stdout = checked(
                    xtask, "wasm-bundle", "--target", target, "--out", out, "--timings", env=child,
                )
                ticks = re.findall(rb"(?m)^Wasm host release build ns: (\d+)\r?$", stdout)
                if len(ticks) != 1:
                    raise ValueError("bundle builder did not return one host build phase")
                trial["wasm_host_ns"] = int(ticks[0])
                archive = out / "sco-wasm.bundle"
                trial["bundle_sha256"] = sha256(archive)
                trial["bundle_bytes"] = archive.stat().st_size
                if block == 0:
                    selected_bundle = out
            shutil.copyfile(cargo_target / "cargo-timings" / "cargo-timing.html",
                            timings / f"{route}-{block + 1}.html")
            shutil.rmtree(cargo_target)
        trials.append(trial)
    return trials, native_host, selected_bundle


def guest_builds(manifest, root, env):
    audit = manifest.parent / "examples" / "inventory-audit.rs"
    original = audit.read_bytes()
    old, new = b"Inventory audit {container:?}", b"Container audit {container:?}"
    if original.count(old) != 1:
        raise ValueError("expected one guest-only report label for the warm rebuild")
    source_patch = original.replace(old, new)
    command = (CARGO, "build", "--manifest-path", manifest, "--locked", "--offline", "--release",
               "--target", "wasm32-wasip2", "--example", "inventory-audit")
    trials = []
    shared_audit = root / "inventory_audit.wasm"
    scalar = root / "hello_wasm.wasm"
    for block in range(BUILD_REPEATS):
        cargo_target = root / f"guest-{block}.cargo"
        child = {**env, "CARGO_TARGET_DIR": str(cargo_target)}
        release = cargo_target / "wasm32-wasip2" / "release"
        built = release / "examples" / "inventory_audit.wasm"
        print(f"Clean and warm component builds {block + 1}/{BUILD_REPEATS}", flush=True)
        clean_ns, _ = checked(*command, env=child)
        clean_sha = sha256(built)
        bytes_on_disk = built.stat().st_size
        if block == 0:
            shutil.copy2(built, shared_audit)
        try:
            audit.write_bytes(source_patch)
            warm_ns, _ = checked(*command, env=child)
            warm_sha = sha256(built)
            if warm_sha == clean_sha:
                raise ValueError("warm source change did not reach the component bytes")
        finally:
            audit.write_bytes(original)
        if block == 0:
            checked(CARGO, "build", "--manifest-path", manifest, "--locked", "--offline", "--release",
                    "--target", "wasm32-wasip2", "--lib", env=child)
            shutil.copy2(release / "hello_wasm.wasm", scalar)
        trials.append({"clean_ns": clean_ns, "warm_ns": warm_ns, "clean_sha256": clean_sha,
                       "warm_sha256": warm_sha, "audit_bytes": bytes_on_disk})
        shutil.rmtree(cargo_target)
    return trials, shared_audit, scalar


def installs(root, env, bundle, cli):
    index = bundle / "sco-wasm-index.json"
    archive = bundle / "sco-wasm.bundle"
    pin = json.loads(index.read_bytes())
    if pin["bytes"] != archive.stat().st_size or pin["sha256"] != sha256(archive):
        raise ValueError("offered archive differs from the built-in SDK pin")
    print(f"Verify/install: one practice and {INSTALL_REPEATS} measured pairs", flush=True)
    samples = []
    saved = None
    for n in range(INSTALL_REPEATS + 1):
        home = root / f"user-{n:02}"
        child = {**env, "SCO_WASM_HOME": str(home)}
        # No home exists before cold import. This is not a boot-cold page cache.
        cold, _ = checked(cli, "wasm", "import", archive, env=child, timeout=30)
        warm, _ = checked(cli, "wasm", "import", archive, env=child, timeout=30)
        reuse, _ = checked(cli, "wasm", "enable", env=child, timeout=30)
        info = installed_status(cli, child, pin)
        if n:
            samples.append({"cold_import_ns": cold, "warm_import_ns": warm, "warm_enable_ns": reuse})
        if n == 1:
            saved = info
        else:
            shutil.rmtree(home)
    host = Path(saved["host"])
    manifest = Path(saved["manifest"])
    release = json.loads(manifest.read_bytes())["release"]
    size = {file.name: file.stat().st_size for file in manifest.parent.iterdir()}
    if len(size) != 4:
        raise ValueError("installed bundle must contain four verified files")
    return {"archive_bytes": pin["bytes"], "archive_sha256": pin["sha256"],
            "installed_bytes": sum(size.values()), "installed_file_bytes": size,
            "host_bytes": host.stat().st_size, "host_sha256": sha256(host),
            "release": release, "samples": samples}, host


def runner_cpu():
    if os.name == "nt":
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
            return winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
    values = Path("/proc/cpuinfo").read_text(encoding="utf-8")
    return next(line.partition(":")[2].strip() for line in values.splitlines()
                if line.startswith("model name"))


def run(root, target, profile_only):
    if target not in TARGETS:
        raise ValueError("unknown Wasm bundle target")
    root.mkdir()
    suffix = ".exe" if os.name == "nt" else ""
    workspace = Path.cwd().resolve()
    source = text("git", "rev-parse", "HEAD")
    env = {**os.environ, "CARGO": CARGO, "CARGO_INCREMENTAL": "0", "CARGO_PROFILE_RELEASE_DEBUG": "0",
           "CARGO_PROFILE_RELEASE_STRIP": "symbols", "CARGO_TERM_COLOR": "never"}
    for name in ("SCO_WASM_BUNDLE_INDEX", "SCO_WASM_HOME", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(name, None)
    tools = {**env, "CARGO_TARGET_DIR": str(root / "tools.cargo")}
    if not profile_only:
        manifest = stage_guest_source(workspace, root / "guest-source")
        checked("rustup", "target", "add", "wasm32-wasip2", env=tools)
        checked(CARGO, "fetch", "--manifest-path", manifest, "--locked", "--target", "wasm32-wasip2", env=tools)
    checked(CARGO, "fetch", "--locked", "--target", target, env=tools)
    env["CARGO_NET_OFFLINE"] = tools["CARGO_NET_OFFLINE"] = "true"
    print("Building untimed controller tools", flush=True)
    host_profile = "wasm-host-msvc" if suffix else "wasm-host"
    profile = "release" if profile_only else host_profile
    features = () if profile_only else ("--features", "wasm-qualification")
    # The scalar controller runs the same MSVC compiler code as the bundled host.
    if suffix and not profile_only:
        checked(CARGO, "rustc", "--locked", "--offline", "--profile", profile,
                "-p", "xtask", "--bin", "xtask", *features, "--",
                "-Clink-arg=/STACK:8388608", env=tools)
    else:
        checked(CARGO, "build", "--locked", "--offline", "--profile", profile, "-p", "xtask", *features, env=tools)
    tools_target = Path(tools["CARGO_TARGET_DIR"])
    xtask = tools_target / profile / f"xtask{suffix}"
    builds, native, bundle = clean_builds(
        workspace, root, env, target, xtask, suffix, 1 if profile_only else BUILD_REPEATS,
    )
    receipt = {"source_commit": source, "target": target, "host_builds": builds}
    (root / "host-build-profile.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    if len({trial["bundle_sha256"] for trial in builds}) != 1:
        raise ValueError("clean build produced different Wasm bundle bytes")
    if profile_only:
        return
    guest, audit, scalar = guest_builds(manifest, root, env)
    if len({trial["clean_sha256"] for trial in guest}) != 1:
        raise ValueError("clean guest builds produced different Inventory Audit bytes")
    checked(CARGO, "build", "--locked", "--offline", "--release", "-p", "sco-cli", "--bin", "sco",
            env={**tools, "SCO_WASM_BUNDLE_INDEX": str(bundle / "sco-wasm-index.json")})
    delivery, installed_host = installs(root, env, bundle, tools_target / "release" / f"sco{suffix}")
    if delivery["release"]["source_commit"] != source:
        raise ValueError("installed host was not built from this commit")
    print("Measuring actual locked host startup and process peaks", flush=True)
    native_reference = {}
    if target == "x86_64-pc-windows-msvc":
        # Compile the existing locked reference outside every measured build or startup interval.
        checked(CARGO, "build", "--locked", "--offline", "--release", "--target", target,
                "--manifest-path", NATIVE_REFERENCE, env=tools)
        dll = Path(tools["CARGO_TARGET_DIR"]) / target / "release" / "hello_rust.dll"
        native_reference["SCO_COST_NATIVE_REFERENCE"] = str(dll)
    checked(CARGO, "test", "--locked", "--offline", "--release", "-p", "sco-host-headless",
            "--test", "wasm_cost", "--", "--ignored", "--nocapture", env={**tools,
            "SCO_COST_DIR": str(root), "SCO_COST_STOCK": str(native),
            "SCO_COST_WASM": str(installed_host), "SCO_COST_AUDIT": str(audit), **native_reference})
    print("Measuring the checked scalar capability routes", flush=True)
    scalar_json = root / "scalar.json"
    checked(xtask, "wasm-cost-scalar", "--component", scalar, "--json", scalar_json, env=tools)
    startup = json.loads((root / "startup.json").read_bytes())
    details = {
        "schema": 1, "source_commit": source, "target": target,
        "runner": {"label": os.environ.get("SCO_COST_RUNNER"), "image": os.environ.get("ImageOS"),
                   "image_version": os.environ.get("ImageVersion"), "system": platform.system(),
                   "kernel_release": platform.release(), "cpu": runner_cpu(), "logical_cpus": os.cpu_count(),
                   "github_run_id": os.environ.get("GITHUB_RUN_ID"),
                   "github_job": os.environ.get("GITHUB_JOB"),
                   "github_run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
                   "rustc": text("rustc", "-Vv"), "cargo": text(CARGO, "--version")},
        "workspace_lock_sha256": sha256(workspace / "Cargo.lock"),
        "guest_lock_sha256": sha256(manifest.with_name("Cargo.lock")),
        "host_builds": builds, "guest_builds": guest, "delivery": delivery,
        "startup": startup, "scalar": json.loads(scalar_json.read_bytes()),
    }
    receipt = root / "wasm-optin-cost.json"
    with receipt.open("x", encoding="utf-8", newline="\n") as file:
        json.dump(details, file, indent=2, allow_nan=False)
        file.write("\n")


if __name__ == "__main__":
    from argparse import ArgumentParser

    parser = ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("target", choices=sorted(TARGETS))
    parser.add_argument("--profile-only", action="store_true", help="diagnostic clean build pair, not cost qualification")
    args = parser.parse_args()
    run(args.out.resolve(), args.target, args.profile_only)
