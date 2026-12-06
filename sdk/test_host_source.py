#!/usr/bin/env python3
"""Narrow offline archive proof: python3 sdk/test_host_source.py -v.

Build only the host adapter targets and synthetic fixtures; no game runtime,
checkout includes, release workflow or full CTest suite is involved.
"""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("package", HERE / "package.py")
assert spec and spec.loader
pkg = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pkg)
ADAPTER_FILES = {"include/sco/game/host.h", "src/game/host.cpp",
                 "src/game/host_testing.h", "tests/game_host_data.cpp",
                 "tests/game_host.cpp", "docs/game/host.md",
                 "src/game/retained_host.cpp", "src/game/retained_host.h", "tests/game_host_retained.cpp",
                 "src/game/pak_retained.h", "src/game/services/process_retained.h", "tests/test_pak_retained.cpp"}

# These private synthetic evidence inputs are deliberately excluded from every SDK archive.
# List exact files so a new neighboring fixture remains subject to the ordinary census.
PRIVATE_EVIDENCE_FIXTURES = {
    "tests/fixtures/synthetic_native_evidence/README.md",
    "tests/fixtures/synthetic_native_evidence/fixture.json",
    "tests/fixtures/synthetic_native_evidence/generated-fixture.json",
    "tests/fixtures/synthetic_native_evidence/index.json",
    "tests/fixtures/synthetic_native_evidence/profile-fixture.canonical.json",
}


def required_source_dependencies(tracked):
    required = {p for p in tracked if p.startswith(("src/", "include/", "tests/",
                "third_party/tomlplusplus/", "docs/game/"))}
    required.difference_update(PRIVATE_EVIDENCE_FIXTURES)
    required.update(("plugins/lua/sco_lua_game.c", "plugins/lua/sco_lua_game.h",
                     "tools/sco-dcb.cpp", "tools/sco-sigcheck.cpp"))
    return required


def validate_host_source_metadata(files):
    """Bind supplied metadata to this source/profile and one exact current coordinate.

    Agreement between untrusted archive fields is insufficient: stable/development
    versions, source commits, ABI and game identity come from the current checkout.
    This does not replace archive membership, hashes, SBOM or standalone build proofs.
    """
    def unique_object(pairs):
        value = {}
        for key, entry in pairs:
            if key in value:
                raise ValueError(f"duplicate metadata key: {key}")
            value[key] = entry
        return value

    def document(name):
        try:
            value = json.loads(files[name], object_pairs_hook=unique_object)
        except (KeyError, TypeError, UnicodeError, json.JSONDecodeError) as error:
            raise ValueError(f"{name}: missing or invalid metadata") from error
        if not isinstance(value, dict):
            raise ValueError(f"{name}: metadata must be an object")
        return value

    def expect(actual, expected, label):
        if type(actual) is not type(expected) or actual != expected:
            raise ValueError(f"{label}: expected {expected!r}, received {actual!r}")

    commit = pkg.source_commit()
    stable, development = pkg.sdk_version(), pkg.development_version()
    game_version = pkg.game_pack()[0]
    compatibility = document("COMPATIBILITY.json")
    for field, expected in (("schema_version", 1), ("profile", "host-source-sc"),
                            ("source_commits", {"core": commit, "game-sc": commit}),
                            ("plugin_abi_version", pkg.abi_version()),
                            ("game_overlay_version", game_version), ("base_core_sha256", None)):
        if field not in compatibility:
            raise ValueError(f"COMPATIBILITY.json: missing {field}")
        expect(compatibility[field], expected, f"COMPATIBILITY.json {field}")
    version = compatibility.get("core_sdk_version")
    if not isinstance(version, str) or version not in (stable, development):
        raise ValueError("COMPATIBILITY.json: version is not the current stable or development coordinate")
    try:
        # Stable copies source VERSION with platform checkout line endings;
        # development generates LF. Hash/inventory checks retain the exact bytes.
        version_bytes = (version + "\n").encode("ascii")
        if version == stable:
            if files["sdk/VERSION"] not in (version_bytes, (version + "\r\n").encode("ascii")):
                raise ValueError("sdk/VERSION: not the validated stable coordinate")
        else:
            expect(files["sdk/VERSION"], version_bytes, "sdk/VERSION")
        notice = pkg.versions_txt("host-source-sc", version, version if version == development else None)
        expect(files["VERSIONS.txt"], notice.encode("ascii"), "VERSIONS.txt")
    except KeyError as error:
        raise ValueError(f"missing host-source version envelope: {error}") from error
    for name, schema in (("sdk-catalogue.json", 2), ("sdk-guides.json", 1), ("sdk-workflows.json", 1)):
        metadata = document(name)
        for field, expected in (("schema_version", schema), ("source_sha", commit), ("sdk_version", version)):
            expect(metadata.get(field), expected, f"{name} {field}")
        if name == "sdk-catalogue.json":
            expect(metadata.get("game_pack_version"), game_version, f"{name} game_pack_version")
    return version


class HostSourceMetadata(unittest.TestCase):
    @staticmethod
    def envelope(version=None):
        """Metadata-only fixture, not a packaged archive or a clean-source proof."""
        version = version or pkg.sdk_version()
        commit = pkg.source_commit()
        version_bytes = (Path(pkg.ROOT, "sdk/VERSION").read_bytes() if version == pkg.sdk_version()
                         else (version + "\n").encode("ascii"))
        files = {"sdk/VERSION": version_bytes,
                 "VERSIONS.txt": pkg.versions_txt("host-source-sc", version,
                                    version if version == pkg.development_version() else None).encode("ascii")}
        files["COMPATIBILITY.json"] = pkg.json_bytes({
            "schema_version": 1, "profile": "host-source-sc", "core_sdk_version": version,
            "plugin_abi_version": pkg.abi_version(), "game_overlay_version": pkg.game_pack()[0],
            "source_commits": {"core": commit, "game-sc": commit}, "base_core_sha256": None})
        for name, schema in (("sdk-catalogue.json", 2), ("sdk-guides.json", 1), ("sdk-workflows.json", 1)):
            metadata = {"schema_version": schema, "sdk_version": version, "source_sha": commit}
            if name == "sdk-catalogue.json":
                metadata["game_pack_version"] = pkg.game_pack()[0]
            files[name] = pkg.json_bytes(metadata)
        return files

    @staticmethod
    def change(files, name, **values):
        record = json.loads(files[name])
        record.update(values)
        files[name] = pkg.json_bytes(record)

    def test_current_stable_metadata(self):
        files = self.envelope()
        self.assertEqual(files["sdk/VERSION"], Path(pkg.ROOT, "sdk/VERSION").read_bytes())
        self.assertEqual(validate_host_source_metadata(files), pkg.sdk_version())

    def test_current_development_metadata(self):
        files = self.envelope(pkg.development_version())
        self.assertEqual(validate_host_source_metadata(files), pkg.development_version())

    def test_stable_version_checkout_line_endings(self):
        for ending in ("\n", "\r\n"):
            with self.subTest(ending=ending):
                files = self.envelope()
                files["sdk/VERSION"] = (pkg.sdk_version() + ending).encode("ascii")
                self.assertEqual(validate_host_source_metadata(files), pkg.sdk_version())

    def test_development_fixture_exposes_original_assertion(self):
        files = self.envelope(pkg.development_version())
        with self.assertRaises(AssertionError):
            # The original archive assertion rejected this exact legitimate coordinate.
            self.assertEqual(json.loads(files["sdk-workflows.json"])["sdk_version"], pkg.sdk_version())

    def test_mixed_versions_refuse(self):
        for version in (pkg.sdk_version(), pkg.development_version()):
            other = pkg.development_version() if version == pkg.sdk_version() else pkg.sdk_version()
            for name in ("sdk-catalogue.json", "sdk-guides.json", "sdk-workflows.json", "COMPATIBILITY.json"):
                with self.subTest(version=version, file=name):
                    files = self.envelope(version)
                    key = "core_sdk_version" if name == "COMPATIBILITY.json" else "sdk_version"
                    self.change(files, name, **{key: other})
                    with self.assertRaises(ValueError):
                        validate_host_source_metadata(files)
            files = self.envelope(version)
            files["sdk/VERSION"] = (other + "\n").encode("ascii")
            with self.assertRaises(ValueError):
                validate_host_source_metadata(files)

    def test_unknown_coherent_version_refuses(self):
        # Uniform agreement inside the supplied envelope is not source qualification.
        version_line, serial = pkg.development_version().rsplit(".", 1)
        for version in (f"{version_line}.{int(serial) + 1}", "99.0.0"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                validate_host_source_metadata(self.envelope(version))

    def test_foreign_coherent_source_refuses(self):
        files = self.envelope()
        foreign = "0" * 40 if pkg.source_commit() != "0" * 40 else "1" * 40
        for name in ("sdk-catalogue.json", "sdk-guides.json", "sdk-workflows.json"):
            self.change(files, name, source_sha=foreign)
        self.change(files, "COMPATIBILITY.json", source_commits={"core": foreign, "game-sc": foreign})
        with self.assertRaises(ValueError):
            validate_host_source_metadata(files)

    def test_individual_foreign_source_refuses(self):
        for name in ("sdk-catalogue.json", "sdk-guides.json", "sdk-workflows.json"):
            with self.subTest(file=name):
                files = self.envelope()
                self.change(files, name, source_sha="foreign")
                with self.assertRaises(ValueError):
                    validate_host_source_metadata(files)
        for field in ("core", "game-sc"):
            with self.subTest(source=field):
                files = self.envelope()
                commits = {"core": pkg.source_commit(), "game-sc": pkg.source_commit()}
                commits[field] = "foreign"
                self.change(files, "COMPATIBILITY.json", source_commits=commits)
                with self.assertRaises(ValueError):
                    validate_host_source_metadata(files)

    def test_wrong_envelope_profile_abi_and_game_refuse(self):
        for field, value in (("profile", "core-source"), ("schema_version", 2),
                             ("plugin_abi_version", "99.0"), ("game_overlay_version", "99.0"),
                             ("base_core_sha256", "0" * 64)):
            with self.subTest(field=field):
                files = self.envelope()
                self.change(files, "COMPATIBILITY.json", **{field: value})
                with self.assertRaises(ValueError):
                    validate_host_source_metadata(files)
        files = self.envelope()
        self.change(files, "sdk-catalogue.json", game_pack_version="99.0")
        with self.assertRaises(ValueError):
            validate_host_source_metadata(files)

    def test_missing_malformed_or_wrong_schema_refuses(self):
        for name in ("COMPATIBILITY.json", "sdk-catalogue.json", "sdk-guides.json", "sdk-workflows.json"):
            for replacement in (None, b"not json", b"[]", b'{"schema_version": 1, "schema_version": 2}'):
                with self.subTest(file=name, replacement=replacement):
                    files = self.envelope()
                    if replacement is None:
                        del files[name]
                    else:
                        files[name] = replacement
                    with self.assertRaises(ValueError):
                        validate_host_source_metadata(files)
        for name in ("sdk-catalogue.json", "sdk-guides.json", "sdk-workflows.json"):
            files = self.envelope()
            self.change(files, name, schema_version=True)
            with self.assertRaises(ValueError):
                validate_host_source_metadata(files)

    def test_versions_notice_refuses_wrong_version_or_source(self):
        for version in (pkg.sdk_version(), pkg.development_version()):
            with self.subTest(version=version):
                files = self.envelope(version)
                files["VERSIONS.txt"] = b"not the current source/version notice\n"
                with self.assertRaises(ValueError):
                    validate_host_source_metadata(files)


class HostSourceArchive(unittest.TestCase):
    def test_supplied_archive_requires_host_inventory(self):
        m = pkg.load_manifest()
        with tempfile.TemporaryDirectory(prefix="host-source-wrong-profile-") as tmp:
            archive = pkg.build(m, "core-source", str(Path(tmp, "dist")))
            env = os.environ.copy()
            env["SCO_HOST_SOURCE_ARCHIVE"] = archive
            result = subprocess.run(
                [sys.executable, str(Path(__file__).resolve()),
                 "HostSourceArchive.test_standalone_game_source_archive"],
                env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_adapter_manifest_requires_all_real_sources(self):
        script = HERE / "add_host_adapter_components.py"
        self.assertTrue(script.is_file(), "G1 manifest integration script is missing")
        if all(Path(pkg.ROOT, p).is_file() for p in ADAPTER_FILES):
            self.skipTest("Adapter already integrated; standalone archive verifies its private membership")
        before = (HERE / "components.json").read_bytes()
        result = subprocess.run([sys.executable, str(script)], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing real adapter files", result.stdout + result.stderr)
        self.assertEqual(before, (HERE / "components.json").read_bytes())

    def test_private_evidence_census_exemption_is_narrow(self):
        tracked = set(pkg.tracked_files(pkg.ROOT))
        self.assertLessEqual(PRIVATE_EVIDENCE_FIXTURES, tracked)
        sources = {c["source"] for c in pkg.select(pkg.load_manifest(), "host-source-sc")}
        self.assertFalse(PRIVATE_EVIDENCE_FIXTURES & sources)
        neighbor = "tests/fixtures/synthetic_native_evidence/unlisted-new-fixture.json"
        required = required_source_dependencies(tracked | {neighbor})
        self.assertFalse(PRIVATE_EVIDENCE_FIXTURES & required)
        self.assertIn(neighbor, required - sources)

    def test_standalone_game_source_archive(self):
        m = pkg.load_manifest()
        self.assertIn("host-source-sc", m["profiles"], "G16 host source profile is missing")
        profile = m["profiles"]["host-source-sc"]
        self.assertEqual(profile["layout"], "source")
        self.assertEqual(profile["includes"], ["core-source"])
        self.assertFalse(profile.get("requires"), "host source must not require a plugin overlay")
        chosen = pkg.select(m, "host-source-sc")
        sources = {c["source"] for c in chosen}
        neutral = {c["source"] for c in pkg.select(m, "core-source")}
        tracked = set(pkg.tracked_files(pkg.ROOT))
        self.assertLessEqual(PRIVATE_EVIDENCE_FIXTURES, tracked)
        self.assertFalse(PRIVATE_EVIDENCE_FIXTURES & sources)
        # Files the manifest names one by one as repository-only (not whole folders) are not kit
        # dependencies; CMake only uses them when they exist.
        repository_only = {e["path"] for e in m.get("excluded", []) if not e["path"].endswith("/")}
        required = required_source_dependencies(tracked) - repository_only
        neighbor = "tests/fixtures/synthetic_native_evidence/unlisted-new-fixture.json"
        self.assertIn(neighbor, required_source_dependencies(tracked | {neighbor}) - sources)
        self.assertFalse(required - sources, f"missing tracked source dependencies: {sorted(required - sources)}")
        self.assertLessEqual(neutral, sources)
        self.assertTrue(all(pkg.destination(m, "host-source-sc", c) == c["source"] for c in chosen))
        game = {c["source"] for c in chosen if c.get("group") in ("game-contract", "host-source-sc")
                or "game-sc" in c["profiles"]}
        self.assertFalse((game - {"LICENSE"}) & neutral)
        # Integrated G1 files must be private host-source components, never plugin headers.
        for path in ADAPTER_FILES & tracked:
            c, = [c for c in m["components"] if c["source"] == path]
            self.assertEqual(c["profiles"], ["host-source-sc"])
            self.assertFalse(c.get("public_header", False))
        env = os.environ.copy()
        for key in ("CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "LIBRARY_PATH",
                    "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "CMAKE_PREFIX_PATH"):
            env.pop(key, None)
        with tempfile.TemporaryDirectory(prefix="host-source-sc-") as tmp:
            archive = os.environ.get("SCO_HOST_SOURCE_ARCHIVE")
            if archive is None:
                archive = pkg.build(m, "host-source-sc", str(Path(tmp, "dist")))
            with zipfile.ZipFile(archive) as z:
                files = {n.split("/", 1)[1]: z.read(n) for n in z.namelist()}
                self.assertFalse(PRIVATE_EVIDENCE_FIXTURES & files.keys())
                self.assertEqual(set(files), sources | pkg.generated_metadata_names(m, "host-source-sc"))
                archive_version = validate_host_source_metadata(files)
                workflows = json.loads(files["sdk-workflows.json"])
                self.assertEqual(workflows["schema_version"], 1)
                self.assertEqual(workflows["source_sha"], pkg.source_commit())
                self.assertEqual(workflows["sdk_version"], archive_version)
                self.assertEqual(workflows["manifest_path"], "sdk/skills/manifest.json")
                manifest_bytes = files[workflows["manifest_path"]]
                manifest = json.loads(manifest_bytes)
                self.assertEqual(workflows["manifest_sha256"], hashlib.sha256(manifest_bytes).hexdigest())
                self.assertEqual(workflows["bundle_version"], manifest["bundle_version"])
                self.assertEqual(workflows["baseline_sdk"], manifest["baseline_sdk"])
                self.assertEqual([w["id"] for w in workflows["workflows"]],
                                 [s["id"] for s in manifest["skills"]])
                for workflow, skill in zip(workflows["workflows"], manifest["skills"]):
                    directory = "sdk/skills/" + skill["id"] + "/"
                    paths = [directory + name for name in ["SKILL.md", *skill["resources"]]]
                    self.assertEqual(workflow["entry"], paths[0])
                    self.assertEqual([f["path"] for f in workflow["files"]], paths)
                    for record in workflow["files"]:
                        self.assertEqual(record["text"].encode("utf-8"), files[record["path"]])
                        self.assertEqual(record["sha256"], hashlib.sha256(files[record["path"]]).hexdigest())
                self.assertEqual(workflows["content_sha256"],
                                 hashlib.sha256(pkg.json_bytes(workflows["workflows"])).hexdigest())
                sums = dict(line.split("  ", 1)[::-1] for line in files["SHA256SUMS"].decode().splitlines())
                self.assertEqual(set(sums), set(files) - {"SHA256SUMS"})
                for path, digest in sums.items():
                    self.assertEqual(hashlib.sha256(files[path]).hexdigest(), digest, path)
                pkg.validate_sbom(json.loads(files["SBOM.spdx.json"]), files,
                                  "SBOM.spdx.json", "SHA256SUMS")
                records = json.loads(files["ATTRIBUTIONS.json"])["files"]
                self.assertEqual({r["path"] for r in records}, set(files))
                self.assertFalse(any(r["status"] == "unresolved" for r in records))
                for c in chosen:
                    r, = [r for r in records if r["path"] == c["source"]]
                    self.assertEqual((r["origin"], r["license"]), (c["origin"], c["license"]))
                compatibility = json.loads(files["COMPATIBILITY.json"])
                self.assertEqual(compatibility["profile"], "host-source-sc")
                self.assertEqual(compatibility["game_overlay_version"], pkg.game_pack()[0])
                self.assertEqual(compatibility["source_commits"]["game-sc"], pkg.source_commit())
                self.assertIsNone(compatibility["base_core_sha256"])
                self.assertIn(b"-DSCO_GAME_SC=ON", files["VERSIONS.txt"])
                z.extractall(Path(tmp, "empty"))
                root = Path(tmp, "empty", z.namelist()[0].split("/", 1)[0]).resolve()
            self.assertFalse((root / ".git").exists())
            build = Path(tmp, "build").resolve()
            commands = [["cmake", "-S", str(root), "-B", str(build), "-DSCO_GAME_SC=ON",
                         "-DSCO_BUILD_TESTS=ON", "-DCMAKE_BUILD_TYPE=Debug",
                         "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"],
                        ["cmake", "--build", str(build), "--config", "Debug", "--parallel", "4",
                         "--target", "test_game_host", "test_game_host_data"],
                        ["ctest", "--test-dir", str(build), "-C", "Debug", "--output-on-failure",
                         "-R", "^game_host(_loss|_quit(_missing)?|_data)?$"]]
            for command in commands:
                result = subprocess.run(command, cwd=root, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("5/5", result.stdout)
            self.assertIn("SCO_GAME_SC:BOOL=ON", (build / "CMakeCache.txt").read_text())
            compile_commands = build / "compile_commands.json"
            if compile_commands.exists():
                self.assertNotIn(pkg.ROOT, compile_commands.read_text())
                units = json.loads(compile_commands.read_text())
                # CMake also emits ABI C++ pins/probes inside the fresh build root.
                self.assertTrue(all(Path(u["file"]).resolve().is_relative_to(root)
                                    or Path(u["file"]).resolve().is_relative_to(build) for u in units))
                self.assertTrue(any(Path(u["file"]) == root / "src/game/pak_hooks.cpp" for u in units))
            print(result.stdout)
            # The neutral archive physically excludes the same classified game inventory.
            with zipfile.ZipFile(pkg.build(m, "core-source", str(Path(tmp, "neutral")))) as z:
                held = {n.split("/", 1)[1] for n in z.namelist()}
                self.assertFalse(held & (game - {"LICENSE"}))
                self.assertFalse(any(p.startswith(("src/game/", "src/datacore/")) for p in held))


if __name__ == "__main__":
    unittest.main()
