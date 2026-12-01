# SPDX-License-Identifier: GPL-3.0-only
"""Build the embedded SDK data and the locked sco release."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


SCO_DIR = Path(__file__).resolve().parent
ROOT = SCO_DIR.parents[1]
TARGET = SCO_DIR / "target"
EMBED = TARGET / "embed"
KIT = TARGET / "kit"
CATALOGUE = EMBED / "sdk-catalogue.json"
WORKFLOWS = EMBED / "sdk-workflows.json"
BINARY = TARGET / "release" / ("sco.exe" if os.name == "nt" else "sco")


def executable(name):
    path = shutil.which(name)
    if path is None:
        raise RuntimeError(f"{name} is required; put it on PATH")
    return Path(path).absolute()


def run(stage, command, **kwargs):
    try:
        return subprocess.run(command, check=True, **kwargs)
    except subprocess.CalledProcessError as error:
        raise RuntimeError(f"{stage} failed (exit {error.returncode})") from None
    except OSError as error:
        raise RuntimeError(f"could not run {stage}: {error}") from None


def coordinates(path):
    with path.open(encoding="utf-8") as stream:
        data = json.load(stream)
    return data["source_sha"], data["sdk_version"]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data-only", action="store_true", help="build the SDK data without running Cargo")
    args = parser.parse_args(argv)
    try:
        python = sys.executable
        if sys.version_info.major != 3 or not python or not Path(python).is_file():
            raise RuntimeError("a runnable Python 3 interpreter is required")
        git = executable("git")
        cargo = None if args.data_only else executable("cargo")
        sha = run("git rev-parse HEAD", [git, "rev-parse", "HEAD"], cwd=ROOT,
                  stdout=subprocess.PIPE, text=True).stdout.strip()
        EMBED.mkdir(parents=True, exist_ok=True)
        # The SDK builder locates Clang, including standard Windows installations,
        # and diagnoses an absent compiler. Do not substitute a second search.
        run("SDK catalogue build (requires Clang; set CLANG or install Clang)",
            [python, "-B", ROOT / "tools/sdk_catalogue.py", "build", "--out", CATALOGUE,
             "--source-sha", sha], cwd=ROOT)
        run("SDK workflow index build",
            [python, "-B", ROOT / "tools/sdk_workflows.py", "--root", ROOT, "--out", WORKFLOWS], cwd=ROOT)
        if coordinates(CATALOGUE) != coordinates(WORKFLOWS):
            raise RuntimeError("the SDK catalogue and workflow index do not match; rebuild from a stable checkout")
        KIT.mkdir(parents=True, exist_ok=True)
        for source in (CATALOGUE, WORKFLOWS):
            shutil.copyfile(source, KIT / source.name)
        run("SDK guide index build",
            [python, "-B", ROOT / "tools/sdk_guides.py", "build", "--root", ROOT,
             "--out", KIT / "sdk-guides.json", "--source-sha", sha], cwd=ROOT)
        if args.data_only:
            print(EMBED)
            return 0
        env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), SCO_EMBED_CATALOGUE=str(CATALOGUE),
                   SCO_EMBED_WORKFLOWS=str(WORKFLOWS), SCO_EMBED_ROOT=str(ROOT))
        # rustup resolves the workspace's toolchain from the working directory.
        run("Cargo release build", [cargo, "build", "--release", "--locked", "--manifest-path", SCO_DIR / "Cargo.toml"],
            cwd=SCO_DIR, env=env)
        if not BINARY.is_file():
            raise RuntimeError("Cargo did not produce the expected release binary")
    except (RuntimeError, OSError, ValueError, KeyError) as error:
        print(f"build.py: {error}", file=sys.stderr)
        return 1
    print(BINARY)
    return 0


if __name__ == "__main__":
    sys.exit(main())
