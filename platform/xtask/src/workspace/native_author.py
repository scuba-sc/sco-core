# SPDX-License-Identifier: GPL-3.0-only
"""Build the CLI and host, then independently witness a relocated author's installed load."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def run(args, cwd, env):
    result = subprocess.run(args, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    verb = str(args[1])
    if result.returncode:
        detail = (result.stdout + result.stderr)[-32768:].decode("utf-8", errors="replace")
        raise RuntimeError(f"{verb}: exit {result.returncode}\n{detail}")
    return result.stdout


def require(condition, stage):
    if not condition:
        raise RuntimeError(f"native-author: {stage}")


def build_tools(cargo, root, env):
    output = run([
        cargo, "build", "--locked", "-p", "sco-cli", "-p", "sco-host-headless", "--message-format=json",
    ], root, env)
    names = {"sco", "sco-host"}
    bins = {}
    for line in output.splitlines():
        row = json.loads(line)
        if row["reason"] == "compiler-artifact" and row["executable"]:
            name = row["target"]["name"]
            if name in names:
                bins[name] = Path(row["executable"])
    require(bins.keys() == names, "Cargo did not identify both built executables")
    return bins


def action(exe, verb, cwd, env, evidence, *options):
    output = run([exe, verb, "--json", *options], cwd, env)
    result = json.loads(output)
    require(
        result["schema"] == 1 and result["action"] == verb and result["ok"] is True
        and result["exit_code"] == 0 and evidence in result["evidence"],
        f"{verb} did not report its required {evidence} evidence",
    )
    return result


def verify_loaded(report, extension_id, staged, expected_digest):
    require(report["schema"] == 1 and report["state"] == "stopped", "host did not stop normally")
    require(not report["providers"], "starter selected an unexpected provider")
    require(len(report["extensions"]) == 1, "starter did not run exactly one extension")
    row = report["extensions"][0]
    require(
        row["id"] == extension_id and row["owner"] is not None and row["execution_authorized"]
        and row["initialised"] and row["activated"] and row["result"] == 0,
        "host did not admit and activate the selected starter",
    )
    expected = {"kind": "status", "text": "hello.ready=ready"}
    require(row["status"] == expected, "starter did not produce its typed first-load status")
    require(expected["text"] not in row["observations"], "status was incorrectly projected as an INFO observation")
    require(
        row["retirement"] == "retired" and row["unloaded"] and row["remaining_entries"] == 0
        and row["in_flight"] == 0,
        "host did not retire the starter and release its native module reference",
    )
    actual = Path(row["loaded_path"]).resolve()
    digest_root = ("store", "sha256", row["digest"], "payload")
    require(actual != staged and actual.parts[-5:-1] == digest_root, "host did not load from the selected digest store")
    require(row["entry_sha256"] == expected_digest, "mapped entry digest differs from the built artifact")


def main():
    require(os.name == "nt", "the native admission witness requires Windows x64")
    root = Path.cwd().resolve()
    cargo = sys.argv[1]
    env = os.environ.copy()
    env.pop("SCO_SDK", None)
    bins = build_tools(cargo, root, env)
    with tempfile.TemporaryDirectory(prefix="sco-native-author-") as tmp:
        scratch = Path(tmp)
        seed = scratch / "author project"
        seed.mkdir()
        extension = "native-author-smoke"
        action(bins["sco"], "new", seed, env, "project-created", "--id", extension,
               "--sdk", root / "platform/crates/sco-sdk")
        relocated = scratch / "portable" / "nested" / "relocated project"
        relocated.parent.mkdir(parents=True)
        seed.rename(relocated)
        sdk_env = env | {"CARGO_TARGET_DIR": str(scratch / "author-target")}
        built = action(bins["sco"], "build", relocated, sdk_env, "artifact-built")
        staged, = [Path(item["path"]).resolve() for item in built["artifacts"] if item["role"] == "native-entry"]
        require(staged.is_file(), "build produced no native entry")
        metadata = json.loads(run([cargo, "metadata", "--locked", "--offline", "--format-version=1"], relocated, sdk_env))
        with staged.open("rb") as artifact:
            expected_digest = hashlib.file_digest(artifact, "sha256").hexdigest()
        sdk, = [package for package in metadata["packages"] if package["name"] == "sco-sdk"]
        actual_sdk = Path(sdk["manifest_path"]).resolve(strict=True)
        relocated_sdk = (relocated / "sco-sdk-source/sco-sdk/Cargo.toml").resolve(strict=True)
        require(actual_sdk == relocated_sdk, "Cargo resolved an SDK outside the relocated source kit")
        action(bins["sco"], "check", relocated, sdk_env, "static-checked", "--built")
        report = scratch / "host-report.json"
        action(bins["sco"], "test", relocated, sdk_env, "synthetic-observed", "--host", bins["sco-host"], "--report", report)
        verify_loaded(json.loads(report.read_text(encoding="utf-8")), extension, staged, expected_digest)
    replay = "synthetic::installed_first_load_replays_after_fixture_stage_removal"
    replay_output = run(
        [cargo, "test", "--locked", "-p", "sco-project", "--lib", replay, "--", "--ignored", "--exact"],
        root,
        env | {"SCO_HOST": str(bins["sco-host"])},
    )
    require(f"test {replay} ... ok".encode() in replay_output, "the staged-source removal replay did not execute")
    print("native-author: relocated Rust project observed and retired; independent replay passed after staging copies were removed")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, RuntimeError) as error:
        print(error, file=sys.stderr)
        sys.exit(1)
