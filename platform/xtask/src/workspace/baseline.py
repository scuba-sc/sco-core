# SPDX-License-Identifier: GPL-3.0-only
"""Build the three lock/build boundaries without importing another producer's settings."""

from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib


INCUMBENT = "ef4061b123a1f0b4f449e6c0257078d7348520e3"
DISCOVERY = "3dd71033ecd9017c4b42e1d55441da29dd40e5f9"
CONTRACTS = Path("platform/crates/sco-contracts")
CONSUMER = Path("platform/tests/workspace/consumer")


def require(condition, section, message):
    if not condition:
        raise RuntimeError(f"{section}: {message}")


def identity(path):
    with path.open("rb") as source:
        checksum = hashlib.file_digest(source, "sha256").hexdigest()
    return {"path": str(path.resolve()), "sha256": checksum}


class Baseline:
    def __init__(self, root, scratch, cargo, move_original):
        self.root = root
        self.scratch = scratch
        self.cargo = cargo
        self.move_original = move_original
        self.evidence = {"incumbent": INCUMBENT, "discovery": DISCOVERY, "commands": []}
        # Do not carry the invoking workspace's target/build overrides into independent owners.
        self.base_env = {
            key: value for key, value in os.environ.items()
            if key not in {"CARGO_TARGET_DIR", "RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CARGO_ENCODED_RUSTFLAGS", "RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"}
            and not key.startswith(("CARGO_BUILD_", "CARGO_TARGET_", "SCO_EMBED_"))
        }

    def run(self, section, argv, cwd, *, target_dir=None, refusal=None):
        argv = list(map(str, argv))
        env = self.base_env.copy()
        if target_dir:
            env["CARGO_TARGET_DIR"] = str(target_dir)
        result = subprocess.run(argv, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        stdout = result.stdout.decode("utf-8", errors="replace")
        stderr = result.stderr.decode("utf-8", errors="replace")
        self.evidence["commands"].append({
            "section": section, "cwd": str(cwd), "argv": argv,
            "target_dir": str(target_dir) if target_dir else None, "exit": result.returncode,
        })
        if refusal is None:
            require(result.returncode == 0, section, f"exit {result.returncode}\n{stdout}{stderr}")
        else:
            require(result.returncode != 0 and refusal in stderr, section, f"expected refusal {refusal!r}\n{stdout}{stderr}")
        return stdout

    def read_toml(self, path):
        return tomllib.loads(path.read_text(encoding="utf-8"))

    def toolchain(self, section, root):
        pin = self.read_toml(root / "rust-toolchain.toml")["toolchain"]["channel"]
        rustup = shutil.which("rustup") or Path(self.cargo).with_name("rustup.exe" if os.name == "nt" else "rustup")
        command = [rustup, "run", pin]
        rustc = self.run(section, [*command, "rustc", "-vV"], root)
        host = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
        if os.name == "nt":
            require(host == "x86_64-pc-windows-msvc", section, f"expected x64 MSVC toolchain, got {host}")
        self.evidence[section] = {"pin": pin, "rustc": rustc, "target": host}
        return [*command, "cargo"], host

    def metadata(self, section, cargo, source, target, target_dir, *, offline=False):
        args = [*cargo, "metadata", "--locked", "--format-version=1", "--filter-platform", target]
        if offline:
            args.append("--offline")
        return json.loads(self.run(section, args, source, target_dir=target_dir))

    @staticmethod
    def package(metadata, name):
        packages = [pkg for pkg in metadata["packages"] if pkg["name"] == name]
        require(len(packages) == 1, name, "expected one resolved package")
        return packages[0]

    @staticmethod
    def resolved_from(metadata, name, manifest):
        observed = Path(Baseline.package(metadata, name)["manifest_path"]).resolve()
        require(observed == manifest.resolve(), name, f"borrowed source: {observed} (expected {manifest})")

    def build(self, section, cargo, name, source, target, target_dir, *, offline=False, binary=False):
        args = [*cargo, "build", "--locked", "--target", target, "--package", name, "--message-format=json"]
        if offline:
            args.append("--offline")
        records = self.run(section, args, source, target_dir=target_dir)
        candidates = []
        for line in records.splitlines():
            record = json.loads(line)
            if record["reason"] != "compiler-artifact" or record["target"]["name"] not in {name, name.replace("-", "_")}:
                continue
            if binary and record["executable"]:
                candidates.append(Path(record["executable"]))
            elif not binary:
                candidates.extend(Path(path) for path in record["filenames"] if path.endswith(".rlib"))
        require(len(candidates) == 1, section, "no unique compiled artifact")
        artifact = candidates[0].resolve()
        require(artifact.is_relative_to(target_dir.resolve()) and artifact.is_file(), section, "compiled witness outside its output root or absent")
        return artifact

    @contextmanager
    def hide_checkout(self):
        if not self.move_original:
            yield
            return
        before = self.root.stat()
        parent = Path(tempfile.mkdtemp(prefix="p3-checkout-", dir=self.root.parent))
        parked = parent / "checkout"
        proof = {"original_absent": False, "original_restored": False}
        self.evidence["hosted-source-isolation"] = proof
        try:
            os.chdir(self.scratch)
            self.root.rename(parked)
            try:
                require(not os.path.lexists(self.root), "source-isolation", "original checkout is still reachable")
                proof["original_absent"] = True
                yield
                require(not os.path.lexists(self.root), "source-isolation", "original checkout reappeared during the build")
            finally:
                parked.rename(self.root)
                os.chdir(self.root)
                after = self.root.stat()
                proof["original_restored"] = (before.st_dev, before.st_ino) == (after.st_dev, after.st_ino)
                require(proof["original_restored"], "source-isolation", "different checkout restored")
        finally:
            # In particular, never remove the parked checkout if restoration failed.
            if not parked.exists():
                parent.rmdir()

    def platform_and_consumer(self):
        section = "platform"
        cargo, target = self.toolchain(section, self.root)
        target_dir = self.scratch / "platform-target"
        manifest = self.read_toml(self.root / "Cargo.toml")
        metadata = self.metadata(section, cargo, self.root, target, target_dir, offline=True)
        require("package" not in manifest and metadata["resolve"]["root"] is None, section, "root is not virtual")
        require(Path(metadata["workspace_root"]).resolve() == self.root, section, "unexpected workspace root")
        members = [Path(pkg["manifest_path"]).resolve() for pkg in metadata["packages"] if pkg["id"] in metadata["workspace_members"]]
        roots = self.root / "platform/crates", self.root / "platform/xtask"
        require(all(any(path.is_relative_to(root) for root in roots) for path in members), section, "foreign workspace member")
        self.resolved_from(metadata, "sco-contracts", self.root / CONTRACTS / "Cargo.toml")
        artifact = self.build(section, cargo, "sco-contracts", self.root, target, target_dir, offline=True)
        self.evidence[section].update(lock=identity(self.root / "Cargo.lock"), artifact=identity(artifact), members=list(map(str, members)))

        section = "external-consumer"
        producer = self.scratch / "public-source-producer"
        public = self.scratch / "public"
        shutil.copytree(self.root / CONTRACTS, producer / CONTRACTS)
        # Export exact source and manifest bytes; supply only inherited package fields.
        package = manifest["workspace"]["package"]
        inherited = "\n".join(f"{key} = {json.dumps(value)}" for key, value in package.items())
        (producer / "Cargo.toml").write_text(f'[workspace]\nmembers = ["{CONTRACTS.as_posix()}"]\nresolver = "2"\n\n[workspace.package]\n{inherited}\n', encoding="utf-8")
        producer.rename(public)
        require(not producer.exists(), section, "the staging producer is still available")
        staged_manifest = public / CONTRACTS / "Cargo.toml"
        source = self.scratch / "consumer"
        shutil.copytree(self.root / CONSUMER, source)
        lock = source / "Cargo.lock"
        fixture_lock = (self.root / CONSUMER / "Cargo.lock").read_bytes()
        target_dir = self.scratch / "consumer-target"
        with self.hide_checkout():
            metadata = self.metadata(section, cargo, source, target, target_dir, offline=True)
            require(Path(metadata["workspace_root"]).resolve() == source.resolve(), section, "external consumer did not own its workspace")
            self.resolved_from(metadata, "sco-contracts", staged_manifest)
            artifact = self.build(section, cargo, "workspace-consumer", source, target, target_dir, offline=True, binary=True)
            observation = self.run(section, [artifact], source).strip()
        require(lock.read_bytes() == fixture_lock, section, "locked build rewrote consumer lock")
        self.evidence[section] = {
            "lock": identity(lock), "resolved_manifest": str(staged_manifest.resolve()),
            "unavailable_producer": str(producer), "artifact": identity(artifact),
            "observation": observation,
        }

        lock.write_bytes((self.root / "Cargo.lock").read_bytes())
        self.run("consumer-wrong-owner-lock", [*cargo, "metadata", "--offline", "--locked", "--format-version=1"], source, target_dir=target_dir, refusal="--locked")
        lock.write_bytes(fixture_lock)
        manifest_file = source / "Cargo.toml"
        original = manifest_file.read_text(encoding="utf-8")
        staged_relative = (Path("../public") / CONTRACTS).as_posix()
        require(original.count(staged_relative) == 1, section, "expected one staged dependency declaration")
        control = "consumer-borrowed-source-control"
        borrowed_manifest = self.root / CONTRACTS / "Cargo.toml"
        manifest_file.write_text(original.replace(staged_relative, borrowed_manifest.parent.as_posix()), encoding="utf-8")
        borrowed = self.metadata(control, cargo, source, target, target_dir, offline=True)
        self.resolved_from(borrowed, "sco-contracts", borrowed_manifest)
        try:
            self.resolved_from(borrowed, "sco-contracts", staged_manifest)
        except RuntimeError as error:
            require("borrowed source" in str(error), control, str(error))
            self.evidence[control] = {"actual_manifest": str(borrowed_manifest), "refusal": str(error)}
        else:
            raise RuntimeError(f"{control}: borrowed source was accepted")
        moved = (Path("..") / producer.name / CONTRACTS).as_posix()
        manifest_file.write_text(original.replace(staged_relative, moved), encoding="utf-8")
        self.run("consumer-unavailable-producer", [*cargo, "metadata", "--offline", "--locked", "--format-version=1"], source, target_dir=target_dir, refusal=producer.name)
        manifest_file.write_text(original, encoding="utf-8")

    def incumbent(self):
        section = "incumbent-cmake"
        inputs = ["CMakeLists.txt", "include/sco_api.h", "tests/abi_v1.c"]
        self.run(section, ["git", "diff", "--exit-code", INCUMBENT, "--", *inputs], self.root)
        cmake = os.getenv("CMAKE") or shutil.which("cmake")
        cmake = [cmake] if cmake else [sys.executable, "-m", "cmake"]
        tool_version = self.run(section, [*cmake, "--version"], self.root).splitlines()[0]
        target = self.scratch / "cmake-build"
        target.mkdir()
        query = target / ".cmake/api/v1/query"
        query.mkdir(parents=True)
        (query / "toolchains-v1").touch()
        args = [*cmake, "-S", self.root, "-B", target, "-DSCO_GAME_SC=OFF", "-DSCO_BUILD_TESTS=ON"]
        if os.name == "nt":
            args.extend(["-G", "Visual Studio 17 2022", "-A", "x64"])
        self.run(section, args, self.root)
        cache = dict(
            line.partition("=")[::2]
            for line in (target / "CMakeCache.txt").read_text(encoding="utf-8").splitlines()
            if not line.startswith(("#", "//")) and "=" in line
        )
        require(cache.get("SCO_GAME_SC:BOOL") == "OFF", section, "CMake enabled the game pack")
        require(Path(cache["CMAKE_HOME_DIRECTORY:INTERNAL"]).resolve() == self.root, section, "CMake configured a different source")
        self.run(section, [*cmake, "--build", target, "--config", "Debug", "--target", "sco_abi_v1_c", "sco_abi_v1_cxx"], self.root)
        reply, = (target / ".cmake/api/v1/reply").glob("toolchains-v1-*.json")
        compilers = {record["language"]: record["compiler"] for record in json.loads(reply.read_text(encoding="utf-8"))["toolchains"]}
        for language in ("C", "CXX"):
            require(all(compilers[language].get(key) for key in ("id", "path", "version")), section, f"missing {language} compiler witness")
            if os.name == "nt":
                require(compilers[language]["id"] == "MSVC", section, f"{language} did not use MSVC")
        records = []
        for name, language in (("abi_v1.c", "c"), ("abi_v1.cpp", "cxx")):
            names = {f"{name}.obj", f"{name}.o", "abi_v1.obj"}
            object_dir = f"sco_abi_v1_{language}.dir"
            candidates = [
                path for path in target.rglob("abi_v1*")
                if path.name in names and object_dir in path.parts and path.is_file()
            ]
            require(len(candidates) == 1, section, f"missing or ambiguous artifact for {name}")
            records.append(identity(candidates[0]))
        self.evidence[section] = {"tool": tool_version, "compilers": compilers, "artifacts": records}

    def discovery(self):
        section = "discovery-tool"
        source = self.scratch / "discovery-source"
        source.mkdir()
        archive = self.scratch / "discovery.tar"
        self.run(section, ["git", "archive", "--output", archive, DISCOVERY, "tools/sco"], self.root)
        with tarfile.open(archive) as exported:
            exported.extractall(source, filter="data")
        source /= "tools/sco"
        cargo, target = self.toolchain(section, source)
        target_dir = self.scratch / "discovery-target"
        metadata = self.metadata(section, cargo, source, target, target_dir)
        require(Path(metadata["workspace_root"]).resolve() == source.resolve(), section, "wrong discovery workspace owner")
        self.resolved_from(metadata, "sco", source / "Cargo.toml")
        artifact = self.build(section, cargo, "sco", source, target, target_dir, binary=True)
        self.evidence[section].update(lock=identity(source / "Cargo.lock"), cargo_config=identity(source / ".cargo/config.toml"), artifact=identity(artifact))

    def execute(self):
        self.platform_and_consumer()
        if self.move_original:
            return
        self.incumbent()
        self.discovery()
        locks = [self.evidence[section]["lock"]["sha256"] for section in ("platform", "external-consumer", "discovery-tool")]
        require(len(set(locks)) == len(locks), "workspace-baseline", "separate lock owners must not borrow one lock")


def main():
    root = Path.cwd().resolve()
    move_original = sys.argv[2:] == ["--move-original"]
    if move_original:
        hosted = (
            sys.platform == "linux"
            and os.environ.get("CI") == "true"
            and os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.environ.get("GITHUB_WORKSPACE")
            and Path(os.environ["GITHUB_WORKSPACE"]).resolve() == root
        )
        if not hosted:
            print("workspace-baseline: --move-original requires the GitHub-hosted Linux checkout", file=sys.stderr)
            return 1
    parent = Path(os.environ.get("SCO_PLATFORM_BASELINE_ROOT", tempfile.gettempdir())).resolve()
    require(not parent.is_relative_to(root), "workspace-baseline", "scratch root must be outside the checkout")
    parent.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="p3-baseline-", dir=parent))
    baseline = Baseline(root, scratch, sys.argv[1], move_original)
    error = None
    try:
        baseline.execute()
    except (OSError, RuntimeError, ValueError) as failure:
        error = str(failure)
    receipt = scratch / "workspace-baseline.json"
    baseline.evidence.update(passed=error is None, error=error)
    receipt.write_text(json.dumps(baseline.evidence, indent=2) + "\n", encoding="utf-8")
    print(f"workspace-baseline receipt: {receipt}", flush=True)
    if error:
        print(error, file=sys.stderr)
    return 1 if error else 0


if __name__ == "__main__":
    sys.exit(main())
