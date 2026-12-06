#!/usr/bin/env python3
"""Tests for sdk/package.py and sdk/components.json. Run: python3 sdk/test_package.py (CI's sdk job does).

1. The real manifest: valid, every profile builds twice to the same bytes, the legacy profile is the
   pre-split zip, core holds no game file, and every zip's SHA256SUMS matches its files.
2. Synthetic manifests that must be refused: each check in load_manifest / select fails closed.
"""
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
import unittest.mock
import zipfile

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("package", os.path.join(HERE, "package.py"))
assert spec and spec.loader
pkg = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pkg)

GAME_MARKERS = ("sc_actors", "sc_vehicles", "sc_world", "sc_entities", "sc_creative", "sc_spawn", "sc_spatial",
                "sc_game_events", "sc_game_pack", "sco_datacore", "scosdk/game/", "scosdk/datacore",
                "Sco.Sdk/Game/", "DataCore.cs", "quantum_pack", "travel_pack", "game-pack.md", "game-services.md",
                "docs/game/")


def sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


class RealManifest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.m = pkg.load_manifest()
        cls.tmp = tempfile.mkdtemp()

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp)

    def test_archive_executable_bits_follow_git_index_not_host_access(self):
        modes = pkg.index_executable_modes(pkg.ROOT, required=True)
        selected = pkg.select(self.m, "core")
        ordinary = next(c for c in selected if modes[c["source"]] == b"100644")
        with unittest.mock.patch.object(pkg.os, "access", return_value=True):
            _, core = pkg.archive_entries(self.m, "core")
        self.assertFalse(core[pkg.destination(self.m, "core", ordinary)][1])
        executables = [c for c in selected if modes[c["source"]] == b"100755"]
        for component in executables:
            self.assertTrue(core[pkg.destination(self.m, "core", component)][1])

    def test_overlay_binds_index_mode_core_archive(self):
        with unittest.mock.patch.object(pkg.os, "access", return_value=True):
            core_top, core = pkg.archive_entries(self.m, "core")
            _, overlay = pkg.archive_entries(self.m, "game-sc")
        descriptor = json.loads(overlay["COMPATIBILITY.json.game-sc"][0])
        self.assertEqual(descriptor["base_core_sha256"], hashlib.sha256(pkg.archive_bytes(core_top, core)).hexdigest())

    def test_startup_snapshot_sources_follow_app_into_source_kits(self):
        paths = {'src/app/plugin_startup_snapshot.cpp', 'src/app/plugin_startup_snapshot.h',
                 'tests/test_plugin_startup_snapshot.cpp'}
        for profile in ('core-source', 'host-source-sc'):
            with self.subTest(profile=profile):
                self.assertLessEqual(paths, {c['source'] for c in pkg.select(self.m, profile)})
        self.assertFalse(paths & {c['source'] for c in pkg.select(self.m, 'core')})

    def test_packaging_preserves_pending_provenance_and_rejects_unknown_metadata(self):
        provenance = json.loads(pkg.read("docs/legal/provenance.json"))
        component = next(c for c in pkg.select(self.m, "core") if c["source"] == "include/sco_api.h")
        original_read = pkg.read
        def records_with(**changes):
            doc = copy.deepcopy(provenance)
            doc["entries"].insert(0, {"path": component["source"], "origin": component["origin"],
                                      "license": component["license"], "copyright": "test holder",
                                      "status": "needs-review", **changes})
            def read(path):
                return json.dumps(doc).encode() if path == "docs/legal/provenance.json" else original_read(path)
            with unittest.mock.patch.object(pkg, "read", side_effect=read):
                return pkg.attributions(self.m, "core")
        record = records_with()[pkg.destination(self.m, "core", component)]
        self.assertEqual(record["status"], "needs-review")
        self.assertEqual(record["copyright"], "test holder")
        for changes, message in (({"status": "unknown"}, "unknown provenance status"),
                                 ({"status": "unresolved"}, "unresolved provenance"),
                                 ({"copyright": ""}, "provenance lacks copyright"),
                                 ({"license": ""}, "provenance lacks license"),
                                 ({"origin": "unknown"}, "manifest and provenance disagree")):
            with self.subTest(changes=changes), self.assertRaisesRegex(pkg.ManifestError, message):
                records_with(**changes)

    def test_shadowed_unresolved_blocks_but_pending_keeps_first_attribution(self):
        provenance = json.loads(pkg.read("docs/legal/provenance.json"))
        component = next(c for c in pkg.select(self.m, "core") if c["source"] == "include/sco_api.h")
        original_read = pkg.read
        def records_with(status, broad=False):
            doc = copy.deepcopy(provenance)
            if broad:
                doc["entries"].insert(0, {"path": component["source"], "origin": component["origin"],
                                          "license": component["license"], "copyright": "test holder",
                                          "status": "reviewed"})
            self.assertEqual(next(e for e in doc["entries"] if pkg.provenance_matches(
                e["path"], component["source"]))["status"], "reviewed")
            doc["entries"].append({"path": "include/**" if broad else component["source"],
                                   "origin": component["origin"],
                                   "license": component["license"], "copyright": "test holder",
                                   "status": status, "issue": "synthetic dispute"})
            def read(path):
                return json.dumps(doc).encode() if path == "docs/legal/provenance.json" else original_read(path)
            with unittest.mock.patch.object(pkg, "read", side_effect=read):
                return pkg.attributions(self.m, "core")
        record = records_with("needs-review")[pkg.destination(self.m, "core", component)]
        self.assertEqual(record["status"], "reviewed")
        with self.assertRaisesRegex(pkg.ManifestError, "unresolved provenance"):
            records_with("unresolved")
        with self.assertRaisesRegex(pkg.ManifestError, "unresolved provenance"):
            records_with("unresolved", broad=True)

    def test_widgets_view_ships_in_the_source_kits(self):
        # The host-side widget view header, its implementation, its tests and its doc page travel together.
        wanted = ["include/sco/widgets_view.h", "src/widgets/view.cpp", "src/widgets/view_internal.h",
                  "tests/abi_widgets_view.c", "tests/test_widgets_view.cpp",
                  "tests/test_widgets_view_reader.c", "docs/widgets-view.md"]
        for profile in ("core-source", "host-source-sc"):
            sources = {c["source"] for c in pkg.select(self.m, profile)}
            for path in wanted:
                self.assertIn(path, sources, f"{profile}: {path}")
        for profile in ("core", "game-sc", "legacy"):
            sources = {c["source"] for c in pkg.select(self.m, profile)}
            self.assertNotIn("src/widgets/view.cpp", sources, profile)

    def test_rc2_discovery_metadata_profile_selection(self):
        # The RC2 scope decision retains both files in the game-bearing kits only.
        expected = {"game-sc", "legacy", "host-source-sc"}
        for source in ("sdk/native_index.json", "sdk/status_registry.json"):
            selected = {profile for profile in self.m["profiles"]
                        if any(c["source"] == source for c in pkg.select(self.m, profile))}
            self.assertEqual(selected, expected, source)

    def test_candidate_designation_is_repository_only(self):
        self.assertIn("sdk/CANDIDATE_TAG", {item["path"] for item in self.m["excluded"]})
        self.assertFalse(any(component["source"] == "sdk/CANDIDATE_TAG"
                             for profile in self.m["profiles"]
                             for component in pkg.select(self.m, profile)))

    def test_contract_records_follow_public_headers(self):
        # Ship each per-method authority with its corresponding public header.
        records = {}
        for path in Path(HERE, "contracts").glob("*.json"):
            document = json.loads(path.read_text(encoding="utf-8"))
            headers = {r["source_header"] for r in document["records"] if r.get("source_header")}
            self.assertTrue(headers, path.name)
            records["sdk/contracts/" + path.name] = headers
        self.assertTrue(records)
        for profile in self.m["profiles"]:
            selected = pkg.select(self.m, profile)
            by_source = {c["source"]: c for c in selected}
            shipped_headers = set(by_source)
            for source, headers in records.items():
                with self.subTest(profile=profile, source=source):
                    self.assertEqual(source in by_source, headers <= shipped_headers)
                    if source in by_source:
                        self.assertEqual(pkg.destination(self.m, profile, by_source[source]),
                                         ("sdk/" if profile in ("core-source", "host-source-sc") else "")
                                         + "contracts/" + Path(source).name)

    def test_packaged_contract_records_match_catalogue(self):
        catalogue = json.loads(pkg.developer_catalogue("legacy"))
        by_id = {record["id"]: record for record in catalogue["records"]}
        self.assertEqual(len(by_id), len(catalogue["records"]))
        all_ids = set()
        for profile in ("core", "game-sc", "legacy", "core-source", "host-source-sc"):
            selected = pkg.select(self.m, profile)
            entries = pkg.archive_entries(self.m, profile)[1]
            for component in selected:
                source = component["source"]
                if not source.startswith("sdk/contracts/"):
                    continue
                destination = pkg.destination(self.m, profile, component)
                packaged = json.loads(entries[destination][0])
                original = json.loads(Path(pkg.ROOT, source).read_bytes())
                self.assertEqual(packaged, original, source)
                for record in packaged["records"]:
                    self.assertEqual(record, by_id[record["id"]], record["id"])
                    if profile == "legacy":
                        self.assertNotIn(record["id"], all_ids)
                        all_ids.add(record["id"])
        self.assertEqual(all_ids, set(by_id))

    def test_every_profile_reproducible(self):
        runs = []
        for label, tz, locale, mask in (("a", "UTC", "C", "022"),
                                        ("b", "Pacific/Honolulu", "C.UTF-8", "077")):
            cwd = os.path.join(self.tmp, "cwd-" + label)
            os.mkdir(cwd)
            env = dict(os.environ, TZ=tz, LC_ALL=locale, PYTHONHASHSEED=label == "a" and "1" or "123")
            hashes = {}
            for prof in self.m["profiles"]:
                out = os.path.join(cwd, "dist", prof)
                wrapper = ("import os,runpy,sys; os.umask(int(sys.argv[1],8)); "
                           "sys.argv=sys.argv[2:]; runpy.run_path(sys.argv[0],run_name='__main__')")
                r = subprocess.run([sys.executable, "-c", wrapper, mask, os.path.join(HERE, "package.py"),
                                    "--profile", prof, "--out", out], cwd=cwd, env=env,
                                   capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                archive, = Path(out).glob("*.zip")
                hashes[prof] = sha(archive)
                with zipfile.ZipFile(archive) as z:
                    for info in z.infolist():
                        self.assertEqual(info.date_time, pkg.FIXED_TIME)
                        self.assertIn(info.external_attr >> 16, (0o100644, 0o100755))
                        data = z.read(info)
                        self.assertNotIn(os.fsencode(pkg.ROOT), data, info.filename)
                        self.assertNotIn(os.fsencode(cwd), data, info.filename)
            runs.append(hashes)
        self.assertEqual(runs[0], runs[1])
        for prof in self.m["profiles"]:
            print(f"double-build {prof}: {runs[0][prof]} {runs[1][prof]}")

    def test_packaged_repository_links_are_commit_pinned(self):
        commit = subprocess.check_output(["git", "-C", pkg.ROOT, "rev-parse", "HEAD"], text=True).strip()
        for prof in self.m["profiles"]:
            with zipfile.ZipFile(pkg.build(self.m, prof, os.path.join(self.tmp, "links"))) as z:
                count = 0
                for name in z.namelist():
                    if not name.endswith(".md"):
                        continue
                    text = z.read(name).decode()
                    refs = re.findall(r"https://github.com/scuba-sc/sco-core/(?:blob|tree)/([^/\s)]+)", text)
                    for ref in refs:
                        self.assertEqual(ref, commit, name)
                        count += 1
                self.assertGreater(count, 0, prof)

    def test_compatibility_descriptors(self):
        core = pkg.build(self.m, "core", os.path.join(self.tmp, "compat"))
        for prof in self.m["profiles"]:
            archive = pkg.build(self.m, prof, os.path.join(self.tmp, "compat"))
            with zipfile.ZipFile(archive) as z:
                name = next((n for n in z.namelist() if "/COMPATIBILITY.json" in n), None)
                self.assertIsNotNone(name, f"{prof}: missing compatibility descriptor")
                assert name is not None
                desc = json.loads(z.read(name))
            self.assertEqual(desc["schema_version"], 1)
            self.assertEqual(desc["profile"], prof)
            self.assertEqual(desc["core_sdk_version"], pkg.sdk_version())
            self.assertEqual(desc["plugin_abi_version"], pkg.abi_version())
            self.assertEqual(desc["source_commits"]["core"], subprocess.check_output(
                ["git", "-C", pkg.ROOT, "rev-parse", "HEAD"], text=True).strip())
            self.assertEqual(desc["game_overlay_version"], pkg.game_pack()[0]
                             if prof in ("game-sc", "legacy", "host-source-sc") else None)
            self.assertEqual(desc["base_core_sha256"], sha(core) if prof == "game-sc" else None)

    def test_overlay_rejects_different_core_before_build(self):
        out = os.path.join(self.tmp, "mismatch")
        overlay = pkg.build(self.m, "game-sc", out)
        with unittest.mock.patch.object(pkg, "source_commit", return_value="a" * 40):
            other_core = pkg.build(self.m, "core", out)
        r = subprocess.run(["bash", os.path.join(HERE, "test-zip.sh"), other_core, overlay],
                           capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("base core SHA-256 mismatch", r.stdout + r.stderr)
        self.assertNotIn("unpacked over", r.stdout + r.stderr)
        self.assertNotIn("-- The C", r.stdout + r.stderr)

    def test_per_artifact_notices_and_embedded_sbom(self):
        for prof in self.m["profiles"]:
            with zipfile.ZipFile(pkg.build(self.m, prof, os.path.join(self.tmp, "sbom"))) as z:
                files = {n.split("/", 1)[1]: z.read(n) for n in z.namelist()}
            suffix = ".game-sc" if prof == "game-sc" else ""
            inventory_name, sbom_name = "ATTRIBUTIONS.json" + suffix, "SBOM.spdx.json" + suffix
            self.assertTrue(inventory_name in files, f"{prof}: missing per-artifact attributions")
            self.assertTrue(sbom_name in files, f"{prof}: missing embedded SPDX SBOM")
            inventory = json.loads(files[inventory_name])
            self.assertEqual({f["path"] for f in inventory["files"]}, set(files))
            selected = {pkg.destination(self.m, prof, c): c for c in pkg.select(self.m, prof)}
            for record in inventory["files"]:
                self.assertTrue(record["copyright"])
                self.assertTrue(record["license"])
                if record["path"] in selected:
                    self.assertEqual(record["license"], selected[record["path"]]["license"])
            sbom = json.loads(files[sbom_name])
            self.assertEqual(sbom["spdxVersion"], "SPDX-2.3")
            self.assertEqual(sbom["dataLicense"], "CC0-1.0")
            self.assertEqual(sbom["SPDXID"], "SPDXRef-DOCUMENT")
            analyzed = {f["fileName"][2:]: f for f in sbom["files"]}
            exclusions = {sbom_name, "SHA256SUMS" + suffix}
            self.assertEqual(set(analyzed), set(files) - exclusions)
            for name, record in analyzed.items():
                self.assertEqual(record["checksums"][0], {"algorithm": "SHA256",
                                 "checksumValue": hashlib.sha256(files[name]).hexdigest()})
            pkg.validate_sbom(sbom, files, sbom_name, "SHA256SUMS" + suffix)

    def test_archive_audit_refuses_invalid_embedded_sbom(self):
        audit_spec = importlib.util.spec_from_file_location("ip_audit", os.path.join(pkg.ROOT, "tools/ip_audit.py"))
        assert audit_spec and audit_spec.loader
        audit = importlib.util.module_from_spec(audit_spec)
        audit_spec.loader.exec_module(audit)
        archive = pkg.build(self.m, "core", os.path.join(self.tmp, "invalid-sbom"))
        with zipfile.ZipFile(archive) as z:
            top = z.namelist()[0].split("/")[0]
            entries = {n.split("/", 1)[1]: (z.read(n), False) for n in z.namelist()}
        sbom = json.loads(entries["SBOM.spdx.json"][0])
        del sbom["creationInfo"]
        entries["SBOM.spdx.json"] = (pkg.json_bytes(sbom), False)
        entries["SHA256SUMS"] = ("".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                                        for name, (data, _) in sorted(entries.items()) if name != "SHA256SUMS").encode(), False)
        with open(archive, "wb") as f:
            f.write(pkg.archive_bytes(top, entries))
        report = audit.audit_zip(archive, "core")
        self.assertTrue(any("SPDX 2.3" in f for f in report.failures), report.failures)

    def test_archive_refuses_private_credentials_before_writing(self):
        fixtures = [b"-----BEGIN " + kind + b" PRIVATE KEY-----\nsynthetic\n"
                    for kind in (b"RSA", b"EC", b"OPENSSH")]
        fixtures += [b"-----BEGIN " + b"PRIVATE KEY-----\nsynthetic\n",
                     b"ghp" + b"_" + b"A" * 36,
                     b"github_pat" + b"_" + b"A" * 82]
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp, "out")
            for data in fixtures:
                with self.subTest(kind=data[:8]), unittest.mock.patch.object(
                        pkg, "archive_entries", return_value=("synthetic", {"hidden.txt": (data, False)})):
                    with self.assertRaisesRegex(pkg.ManifestError, "private credential.*hidden.txt") as cm:
                        pkg.build(self.m, "core", str(out))
                    self.assertNotIn(data.decode(), str(cm.exception))
                    self.assertFalse(out.exists())

    def test_archive_audit_refuses_false_attributions(self):
        audit_spec = importlib.util.spec_from_file_location("ip_audit", os.path.join(pkg.ROOT, "tools/ip_audit.py"))
        assert audit_spec and audit_spec.loader
        audit = importlib.util.module_from_spec(audit_spec)
        audit_spec.loader.exec_module(audit)
        top, original = pkg.archive_entries(self.m, "core")
        records = pkg.attributions(self.m, "core")
        good = json.loads(original["ATTRIBUTIONS.json"][0])
        for mutate in (lambda d: d.clear(), lambda d: d["files"].pop(),
                       lambda d: d["files"].append(d["files"][0]),
                       lambda d: d["files"][0].update(license="MIT")):
            bad = copy.deepcopy(good)
            mutate(bad)
            entries = dict(original)
            entries["ATTRIBUTIONS.json"] = (pkg.json_bytes(bad), False)
            analyzed = {n: entry for n, entry in entries.items() if n not in ("SBOM.spdx.json", "SHA256SUMS")}
            sbom = pkg.sbom_document(top, pkg.sdk_version(), analyzed, records, "SBOM.spdx.json", "SHA256SUMS", pkg.source_commit())
            entries["SBOM.spdx.json"] = (pkg.json_bytes(sbom), False)
            entries["SHA256SUMS"] = ("".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                                            for name, (data, _) in sorted(entries.items()) if name != "SHA256SUMS").encode(), False)
            archive = os.path.join(self.tmp, "false-notices.zip")
            with open(archive, "wb") as f:
                f.write(pkg.archive_bytes(top, entries))
            report = audit.audit_zip(archive, "core")
            self.assertTrue(any("attribution inventory" in f for f in report.failures), report.failures)
            self.assertFalse(any("embedded SPDX" in f or "SHA256SUMS (Gate 6)" in f for f in report.failures), report.failures)

    def test_sbom_validator_refuses_corruption(self):
        archive = pkg.build(self.m, "core", os.path.join(self.tmp, "sbom-negative"))
        with zipfile.ZipFile(archive) as z:
            files = {n.split("/", 1)[1]: z.read(n) for n in z.namelist()}
        good = json.loads(files["SBOM.spdx.json"])
        mutations = [lambda d: d.pop("spdxVersion"), lambda d: d.pop("creationInfo"),
                     lambda d: d["creationInfo"].update(creators=[]),
                     lambda d: d["packages"][0].pop("downloadLocation"),
                     lambda d: d["packages"][0].update(filesAnalyzed=False),
                     lambda d: d["files"][0].pop("licenseInfoInFiles"),
                     lambda d: d["files"].append(d["files"][0]),
                     lambda d: d["files"][0]["checksums"][0].update(checksumValue="0" * 64),
                     lambda d: d["files"].pop(), lambda d: d["relationships"].pop(),
                     lambda d: d["relationships"][0].update(relatedSpdxElement="SPDXRef-Unknown"),
                     lambda d: d["packages"][0]["packageVerificationCode"].update(packageVerificationCodeValue="0" * 40),
                     lambda d: d["packages"][0]["packageVerificationCode"].update(packageVerificationCodeExcludedFiles=[])]
        for mutate in mutations:
            bad = copy.deepcopy(good)
            mutate(bad)
            with self.assertRaisesRegex(pkg.ManifestError, "SPDX 2.3"):
                pkg.validate_sbom(bad, files, "SBOM.spdx.json", "SHA256SUMS")

    def test_archive_build_refuses_checkout_include(self):
        archive = pkg.build(self.m, "core", os.path.join(self.tmp, "include-leak"))
        env = dict(os.environ, CFLAGS="-I" + os.path.join(pkg.ROOT, "include"), SCO_SDK_NO_LUA="1")
        r = subprocess.run(["bash", os.path.join(HERE, "test-zip.sh"), archive],
                           capture_output=True, text=True, env=env)
        self.assertNotEqual(r.returncode, 0, "archive test silently used checkout include path")
        self.assertIn("archive-only include violation", r.stdout + r.stderr)

    def test_archive_gnu_version_probe_consumes_output(self):
        probe = subprocess.run(["bash", "-c", "sha256sum --version"],
                               capture_output=True, text=True)
        if probe.returncode or "GNU" not in probe.stdout:
            self.skipTest("GNU sha256sum is required for the SIGPIPE regression")
        archive = pkg.build(self.m, "core", os.path.join(self.tmp, "gnu-version"))
        startup = Path(self.tmp, "gnu-version-env.sh")
        # A version banner larger than a pipe makes an early reader close fail reliably.
        # Checksum verification still delegates to the real sha256sum executable.
        startup.write_text('''sha256sum() {
  if [ "$1" = --version ]; then
    "$PYTHON" -c 'import sys; sys.stdout.write("sha256sum (GNU coreutils) regression\\n"); sys.stdout.flush(); sys.stdout.write("version detail\\n" * 100000); sys.stdout.flush()'
  else
    command sha256sum "$@"
  fi
}
shasum() { echo "unexpected shasum fallback" >&2; return 86; }
''', encoding="utf-8")
        env = dict(os.environ, CFLAGS="-I" + os.path.join(pkg.ROOT, "include"),
                   SCO_SDK_NO_LUA="1", BASH_ENV=str(startup), PYTHON=sys.executable)
        r = subprocess.run(["bash", os.path.join(HERE, "test-zip.sh"), archive],
                           capture_output=True, text=True, env=env)
        self.assertNotEqual(r.returncode, 0, "archive test silently used checkout include path")
        self.assertIn("archive-only include violation", r.stdout + r.stderr)

    def test_core_has_no_game_file(self):
        z = zipfile.ZipFile(pkg.build(self.m, "core", os.path.join(self.tmp, "c")))
        bad = [n for n in z.namelist() if any(k in n for k in GAME_MARKERS)]
        self.assertEqual(bad, [])
        host_only = {c["destination"] for c in self.m["components"] if c.get("group") == "host-source-sc"}
        held = {n.split("/", 1)[1] for n in z.namelist()}
        self.assertFalse(held & host_only, sorted(held & host_only))
        versions = pkg.metadata_names(self.m, "core")[0]
        self.assertNotIn("game pack", z.read(next(n for n in z.namelist() if n.endswith(versions))).decode())

    def test_guides_ship_beside_the_catalogue(self):
        """sdk-guides.json is generated in exactly the profiles that ship sdk-catalogue.json."""
        for prof in self.m["profiles"]:
            entries = pkg.archive_entries(self.m, prof)[1]
            with self.subTest(profile=prof):
                self.assertEqual("sdk-guides.json" in entries, "sdk-catalogue.json" in entries)
                if "sdk-guides.json" in entries:
                    self.assertEqual(entries["sdk-guides.json"][0], pkg.developer_guides(prof))
                    data = json.loads(entries["sdk-guides.json"][0])
                    self.assertEqual(data["source_sha"], pkg.source_commit())
                    self.assertFalse([s for s in data["sections"] if s["doc"].startswith(("docs/legal/", "docs/design/"))])
        self.assertEqual({p for p in self.m["profiles"] if pkg.developer_guides(p) is not None},
                         {"game-sc", "legacy", "host-source-sc"})

    def test_generated_metadata_inventory(self):
        base = ("VERSIONS.txt", "SHA256SUMS", "COMPATIBILITY.json",
                "ATTRIBUTIONS.json", "SBOM.spdx.json")
        for prof in self.m["profiles"]:
            with self.subTest(profile=prof):
                suffix = ".game-sc" if prof == "game-sc" else ""
                self.assertEqual(pkg.metadata_names(self.m, prof), tuple(n + suffix for n in base))
                expected = {n + suffix for n in base}
                if prof in ("game-sc", "legacy", "host-source-sc"):
                    expected.update(("sdk-catalogue.json", "sdk-guides.json"))
                if prof != "game-sc":
                    expected.add("sdk-workflows.json")
                self.assertEqual(pkg.generated_metadata_names(self.m, prof), expected)
                selected = {pkg.destination(self.m, prof, c) for c in pkg.select(self.m, prof)}
                entries = pkg.archive_entries(self.m, prof)[1]
                self.assertEqual(set(entries) - selected, expected)
                self.assertEqual(set(entries), selected | expected)
        unselected = copy.deepcopy(self.m)
        unselected["components"] = [c for c in unselected["components"]
                                    if c["source"] != "sdk/skills/manifest.json"]
        for prof in self.m["profiles"]:
            with self.subTest(profile=prof, manifest_selected=False):
                self.assertNotIn("sdk-workflows.json", pkg.generated_metadata_names(unselected, prof))

    def test_core_and_game_sc_partition_legacy(self):
        names = {}
        for prof in ("core", "game-sc", "legacy"):
            z = zipfile.ZipFile(pkg.build(self.m, prof, os.path.join(self.tmp, prof)))
            names[prof] = {n.split("/", 1)[1] for n in z.namelist()} - pkg.generated_metadata_names(self.m, prof)
        self.assertEqual(names["core"] | names["game-sc"], names["legacy"])
        self.assertEqual(names["core"] & names["game-sc"], {"LICENSE"})

    def test_packaged_consumer_requirements(self):
        """Bound copies of the sample work outside the checkout in every game kit."""
        sources = ("tools/sdk_consumer_requirements.py", "docs/sdk-consumer-requirements.md",
                   "sdk/examples/container_reader/consumer-requirements.template.json")
        for source in sources:
            selected = {profile for profile in self.m["profiles"]
                        if any(c["source"] == source for c in pkg.select(self.m, profile))}
            self.assertEqual(selected, {"game-sc", "legacy", "host-source-sc"})
        self.assertFalse(any(c["source"] == "tools/test_sdk_consumer_requirements.py"
                             for c in self.m["components"]))
        for layout, profiles in (("legacy", ("legacy",)), ("overlay", ("core", "game-sc")),
                                 ("host-source-sc", ("host-source-sc",))):
            with self.subTest(layout=layout), tempfile.TemporaryDirectory() as directory:
                work = Path(directory)
                kit = work / "kit"
                kit.mkdir()
                core_archive = None
                for profile in profiles:
                    archive_path = pkg.build(self.m, profile, str(work / ("out-" + profile)))
                    if profile == "core":
                        core_archive = archive_path
                    with zipfile.ZipFile(archive_path) as archive:
                        if profile == "game-sc":
                            descriptor = next(n for n in archive.namelist() if "/COMPATIBILITY.json.game-sc" in n)
                            self.assertEqual(json.loads(archive.read(descriptor))["base_core_sha256"], sha(core_archive))
                        for member in archive.infolist():
                            parts = member.filename.split("/", 1)
                            if len(parts) < 2 or not parts[1] or member.is_dir():
                                continue
                            target = kit / parts[1]
                            target.parent.mkdir(parents=True, exist_ok=True)
                            target.write_bytes(archive.read(member))
                source_layout = layout == "host-source-sc"
                sample = kit / ("sdk/examples" if source_layout else "examples") / "container_reader/consumer-requirements.template.json"
                registry = kit / ("sdk/status_registry.json" if source_layout else "status_registry.json")
                tool = kit / "tools/sdk_consumer_requirements.py"
                validator = kit / "tools/sco-core-mcp/server.py"
                self.assertEqual(tool.read_bytes(), Path(HERE, "../tools/sdk_consumer_requirements.py").read_bytes())
                self.assertEqual(validator.read_bytes(), Path(HERE, "../tools/sco-core-mcp/server.py").read_bytes())
                catalogue = kit / "sdk-catalogue.json"
                template = json.loads(sample.read_text(encoding="utf-8"))
                self.assertIsNone(template["source_sha"])
                self.assertIsNone(template["catalogue_sha256"])
                bound = copy.deepcopy(template)
                bound["source_sha"] = json.loads(catalogue.read_bytes())["source_sha"]
                bound["catalogue_sha256"] = sha(catalogue)
                self.assertEqual(bound["source_sha"], pkg.source_commit())
                req = work / "bound.json"
                def run(value, registry_file=registry):
                    req.write_text(json.dumps(value), encoding="utf-8")
                    return subprocess.run([sys.executable, "-I", str(tool), "--requirements", str(req),
                                           "--catalogue", str(catalogue), "--registry", str(registry_file)],
                                          cwd=work, capture_output=True, text=True, timeout=30)
                refused = run(template)
                self.assertEqual(refused.returncode, 2)
                self.assertEqual(refused.stdout, "")
                result = run(bound)
                self.assertEqual(result.returncode, 0, result.stderr)
                receipt = json.loads(result.stdout)
                self.assertEqual(receipt["inputs"]["source_sha"], bound["source_sha"])
                self.assertEqual(receipt["checks"]["provider"], "unestablished")
                self.assertEqual(receipt["checks"]["game"], "not_run")
                snapshot = next(row for row in receipt["items"]
                                if row["id"] == "sc-container-contents-v1-snapshot")
                self.assertEqual(snapshot["static_status"]["scope"], "explicit_method")
                self.assertEqual(snapshot["static_status"]["capabilities"][0]["default"], "OFF")
                self.assertEqual(snapshot["static_status"]["capabilities"][0]["evidence_level"], "synthetic_only")
                wrong = copy.deepcopy(bound)
                wrong["source_sha"] = "0" * 40
                refused = run(wrong)
                self.assertEqual(refused.returncode, 2)
                self.assertEqual(refused.stdout, "")
                wrong = copy.deepcopy(bound)
                wrong["catalogue_sha256"] = "0" * 64
                refused = run(wrong)
                self.assertEqual(refused.returncode, 2)
                self.assertEqual(refused.stdout, "")
                changed_registry = work / "registry.json"
                changed_registry.write_bytes(registry.read_bytes() + b" ")
                refused = run(bound, changed_registry)
                self.assertEqual(refused.returncode, 2)
                self.assertEqual(refused.stdout, "")
                unsupported = copy.deepcopy(bound)
                unsupported["items"] = [{"id": "sc-container-contents-v1-snapshot", "language": "lua"}]
                result = run(unsupported)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual(json.loads(result.stdout)["items"][0]["result"], "unsupported")

    def test_storage_examples_match_notebook_coverage(self):
        records = {record["symbol"]: record for record in json.loads(pkg.developer_catalogue("legacy"))["records"]}
        notebook = "sdk/examples/notebook/main.lua"
        for method in ("get", "put", "del", "next_key", "begin", "commit", "rollback"):
            self.assertIn(notebook, records["sco_storage_v1." + method]["examples"])
        for method in ("exec", "query", "step", "column_count", "column", "column_name", "close", "last_error"):
            self.assertNotIn(notebook, records["sco_storage_v1." + method]["examples"])

    def test_archive_agent_discovery_and_scaffold(self):
        """Real packaged stdio MCP works without a checkout or network catalogue."""
        with zipfile.ZipFile(pkg.build(self.m, "legacy", os.path.join(self.tmp, "agent"))) as archive:
            root = Path(self.tmp) / "agent-extracted"
            archive.extractall(root)
            kit = root / archive.namelist()[0].split("/")[0]
        catalogue = json.loads((kit / "sdk-catalogue.json").read_text(encoding="utf-8"))
        self.assertEqual(catalogue["source_sha"], pkg.source_commit())
        guides = json.loads((kit / "sdk-guides.json").read_text(encoding="utf-8"))
        self.assertEqual((guides["source_sha"], guides["sdk_version"]), (pkg.source_commit(), pkg.sdk_version()))
        messages = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "archive-test", "version": "1"}}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        ]
        for index, (name, arguments) in enumerate([
            ("list_services", {}),
            ("get_capability_status", {"symbol_or_id": "sc_container_contents_v1.snapshot"}),
            ("list_engine_natives", {"limit": 1}),
            ("generate_plugin_scaffold", {"id": "archive_probe", "lang": "c", "with_menu": True}),
            ("get_example", {"symbol_or_id": "sc_container_contents_v1.snapshot", "language": "c"}),
            ("validate_manifest_and_widgets", {"plugin_ini": "[plugin]\nid=archive_probe\nversion=0.1.0\napi=1.0\nkind=native\nentry=archive_probe.dll\n"}),
            ("search_guides", {"query": "start your first plugin", "limit": 1}),
            ("list_workflows", {}),
            ("get_workflow", {"id": "sco-plan-sdk-work"}),
            ("get_workflow", {"id": "sco-plan-sdk-work", "path": "skills/sco-plan-sdk-work/references/roadmap.md"}),
        ], 3):
            messages.append({"jsonrpc": "2.0", "id": index, "method": "tools/call",
                             "params": {"name": name, "arguments": arguments}})
        result = subprocess.run([sys.executable, str(kit / "tools/sco-core-mcp/server.py"),
            "--catalogue", str(kit / "sdk-catalogue.json"), "--repo-root", str(kit)],
            input="".join(json.dumps(message) + "\n" for message in messages),
            cwd=self.tmp, capture_output=True, text=True, encoding="utf-8", timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        replies = {reply["id"]: reply for reply in map(json.loads, result.stdout.splitlines())}
        tools = replies[2]["result"]["tools"]
        self.assertEqual(len(tools), 15)
        self.assertIn("get_service_status", [tool["name"] for tool in tools])
        self.assertEqual([tool["name"] for tool in tools][-2:], ["list_workflows", "get_workflow"])
        self.assertTrue(all(tool["annotations"]["readOnlyHint"] for tool in tools))
        for index in range(3, 13):
            self.assertNotIn("error", replies[index])
            self.assertFalse(replies[index]["result"].get("isError", False), replies[index])
        example = replies[7]["result"]["structuredContent"]["examples"]
        self.assertEqual([item["path"] for item in example],
                         ["sdk/examples/container_reader/container_reader.c"])
        self.assertEqual(example[0]["content"],
                         (kit / "examples/container_reader/container_reader.c").read_text(encoding="utf-8"))
        found = replies[9]["result"]["structuredContent"]
        self.assertEqual((found["guides"]["mode"], found["guides"]["matches_catalogue_source_sha"]), ("file", True))
        self.assertEqual(found["sections"][0]["doc"], "docs/getting-started.md")
        workflows = json.loads((kit / "sdk-workflows.json").read_text(encoding="utf-8"))
        listed = replies[10]["result"]["structuredContent"]
        self.assertEqual(listed["workflow_provenance"]["source_sha"], catalogue["source_sha"])
        self.assertEqual(listed["workflow_provenance"]["sdk_version"], catalogue["sdk_version"])
        self.assertEqual([item["id"] for item in listed["workflows"]], [item["id"] for item in workflows["workflows"]])
        self.assertIn("sco-plan-sdk-work", [item["id"] for item in listed["workflows"]])
        for reply_id in (11, 12):
            served = replies[reply_id]["result"]["structuredContent"]["file"]
            self.assertEqual(served["text"].encode("utf-8"), (kit / served["path"]).read_bytes())
            self.assertEqual(served["sha256"], sha(kit / served["path"]))
        self.assertIn("roadmap", replies[12]["result"]["structuredContent"]["file"]["text"].casefold())
        scaffold = replies[6]["result"]
        self.assertIn("archive_probe", json.dumps(scaffold))
        payload = json.loads(scaffold["content"][0]["text"])
        project = Path(self.tmp) / "archive_probe"
        project.mkdir()
        for name, text in payload["files"].items():
            target = project / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text, encoding="utf-8")
        for command in (["cmake", "-S", str(project), "-B", str(project / "build"),
                         "-DSCO_SDK=" + str(kit)],
                        ["cmake", "--build", str(project / "build"), "--config", "Debug", "--target", "check"]):
            checked = subprocess.run(command, cwd=self.tmp, capture_output=True, text=True, timeout=180)
            self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)

    def test_overlay_keeps_each_archives_own_metadata(self):
        """game-sc unpacks over core: its VERSIONS.txt and SHA256SUMS carry the profile name, so
        the overlay overwrites no file of the core (LICENSE is the one shared file, byte-identical)."""
        held = {}
        for prof in ("core", "game-sc"):
            z = zipfile.ZipFile(pkg.build(self.m, prof, os.path.join(self.tmp, "m" + prof)))
            held[prof] = {n.split("/", 1)[1]: z.read(n) for n in z.namelist() if not n.endswith("/")}
        self.assertIn("SHA256SUMS.game-sc", held["game-sc"])
        self.assertIn("VERSIONS.txt.game-sc", held["game-sc"])
        self.assertNotIn("SHA256SUMS.game-sc", held["core"])
        for name in set(held["core"]) & set(held["game-sc"]):
            self.assertEqual(held["core"][name], held["game-sc"][name], f"{name} differs between the zips")

    def test_sha256sums(self):
        for prof in self.m["profiles"]:
            z = zipfile.ZipFile(pkg.build(self.m, prof, os.path.join(self.tmp, "s" + prof)))
            top = z.namelist()[0].split("/")[0]
            sums_name = pkg.metadata_names(self.m, prof)[1]
            listed = {}
            for line in z.read(f"{top}/{sums_name}").decode().splitlines():
                h, name = line.split("  ", 1)
                listed[name] = h
            files = {n.split("/", 1)[1] for n in z.namelist()} - {sums_name}
            self.assertEqual(set(listed), files, prof)
            for name, h in listed.items():
                self.assertEqual(hashlib.sha256(z.read(f"{top}/{name}")).hexdigest(), h, f"{prof}: {name}")

    def test_core_source_closure(self):
        selected = pkg.select(self.m, "core-source")
        sources = {c["source"] for c in selected}
        for path in ("CMakeLists.txt", "src/host/sco_host.cpp", "src/app/sco_app.cpp",
                     "src/api/sco_tasks.cpp", "plugins/lua/sco_lua.c",
                     "third_party/sqlite/sqlite3.c", "tests/test_host.cpp",
                     "tests/issue302_test_support.h", "tests/test_synthetic_owned_session.cpp",
                     "tools/abi_snapshot.py", "tests/abi/released/sco_api.h"):
            self.assertIn(path, sources)
        self.assertFalse(any(s.startswith(("src/game/", "src/datacore/")) for s in sources))
        self.assertTrue(all(pkg.destination(self.m, "core-source", c) == c["source"] for c in selected))
        # Metadata must not depend on the omitted game-pack header/version.
        with unittest.mock.patch.object(pkg, "game_pack", side_effect=AssertionError("game version read")):
            self.assertIn("-DSCO_GAME_SC=OFF", pkg.versions_txt("core-source", "1.2.0"))

    def test_source_kits_explain_runtime_mcp_exclusion(self):
        """Both extracted source kits refuse the excluded runtime peer with an actionable reason."""
        env = os.environ.copy()
        for key in ("CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "LIBRARY_PATH",
                    "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "CMAKE_PREFIX_PATH"):
            env.pop(key, None)
        with tempfile.TemporaryDirectory(prefix="source-runtime-mcp-") as tmp:
            for profile, game in (("core-source", "OFF"), ("host-source-sc", "ON")):
                with self.subTest(profile=profile):
                    archive = pkg.build(self.m, profile, os.path.join(tmp, "dist"))
                    with zipfile.ZipFile(archive) as z:
                        files = {n.split("/", 1)[1] for n in z.namelist()}
                        self.assertNotIn("tools/sco-core-mcp-runtime/native_adapter.cpp", files)
                        versions = z.read(z.namelist()[0].split("/")[0] + "/VERSIONS.txt").decode()
                        z.extractall(os.path.join(tmp, "empty"))
                        root = Path(tmp, "empty", z.namelist()[0].split("/")[0])
                    opts = ["-DSCO_GAME_SC=" + game]
                    for tests in ("OFF", "ON"):
                        with self.subTest(profile=profile, tests=tests):
                            result = subprocess.run(
                                ["cmake", "-S", str(root), "-B", os.path.join(tmp, profile + "-on-tests-" + tests),
                                 *opts, "-DSCO_BUILD_TESTS=" + tests, "-DSCO_BUILD_RUNTIME_MCP=ON"],
                                cwd=root, env=env, capture_output=True, text=True)
                            output = " ".join((result.stdout + result.stderr).split())
                            self.assertNotEqual(result.returncode, 0, output)
                            self.assertIn("Runtime MCP peer source is missing.", output)
                            self.assertIn("full source checkout", output)
                            self.assertIn("-DSCO_BUILD_RUNTIME_MCP=OFF", output)
                    self.assertIn("Runtime MCP peer is separately packaged", versions)
                    result = subprocess.run(["cmake", "-S", str(root), "-B", os.path.join(tmp, profile + "-off"),
                                             *opts, "-DSCO_BUILD_TESTS=OFF", "-DSCO_BUILD_RUNTIME_MCP=OFF"],
                                            cwd=root, env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_core_source_has_no_game_contracts(self):
        game = {c["source"] for c in self.m["components"]
                if c.get("group") in ("game-contract", "host-source-sc") or
                ("game-sc" in c["profiles"] and c["source"] != "LICENSE")}
        # Profile membership and explicit host classification are independent of filename patterns.
        selected = {c["source"] for c in pkg.select(self.m, "core-source")}
        self.assertFalse(selected & game, sorted(selected & game))
        for path in ("tests/abi_datacore.c", "tests/abi_game_actors.c",
                     "tests/abi_spatial.c", "tests/abi_spawn.c", "tests/test_game_host_reports.cpp",
                     "tests/test_legacy_quit_owner.cpp", "src/game/quit_owner_gate.h"):
            self.assertIn(path, game)
        with zipfile.ZipFile(pkg.build(self.m, "core-source", self.tmp)) as z:
            files = {n.split("/", 1)[1] for n in z.namelist()}
            self.assertFalse(files & game, sorted(files & game))
        with zipfile.ZipFile(pkg.build(self.m, "host-source-sc", self.tmp)) as z:
            files = {n.split("/", 1)[1] for n in z.namelist()}
            self.assertIn("tests/test_game_host_reports.cpp", files)
            self.assertIn("tests/test_legacy_quit_owner.cpp", files)
            self.assertIn("src/game/quit_owner_gate.h", files)

    def test_core_source_builds_from_extracted_root(self):
        """CI and local runs exercise every neutral CTest, with no checkout include paths."""
        with tempfile.TemporaryDirectory(prefix="core-source-") as tmp:
            archive = pkg.build(self.m, "core-source", os.path.join(tmp, "dist"))
            with zipfile.ZipFile(archive) as z:
                z.extractall(os.path.join(tmp, "empty"))
                root = Path(tmp, "empty", z.namelist()[0].split("/", 1)[0])
            game = {c["source"] for c in self.m["components"]
                    if c.get("group") in ("game-contract", "host-source-sc") or
                    ("game-sc" in c["profiles"] and c["source"] != "LICENSE")}
            self.assertFalse(any((root / path).exists() for path in game))
            env = os.environ.copy()
            for key in ("CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "LIBRARY_PATH",
                        "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "CMAKE_PREFIX_PATH"):
                env.pop(key, None)
            self.assertFalse((root / ".git").exists())
            build = os.path.join(tmp, "build")
            for command in (["cmake", "-S", str(root), "-B", build, "-DSCO_GAME_SC=OFF",
                             "-DSCO_BUILD_TESTS=ON", "-DCMAKE_BUILD_TYPE=Debug",
                             "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"],
                            ["cmake", "--build", build, "--config", "Debug", "--parallel", "4"],
                            ["ctest", "--test-dir", build, "-C", "Debug", "--output-on-failure"]):
                result = subprocess.run(command, cwd=root, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            print(result.stdout)
            commands = Path(build, "compile_commands.json")
            if commands.exists():  # Make/Ninja; Visual Studio does not export this file.
                self.assertNotIn(pkg.ROOT, commands.read_text())
            refusal = subprocess.run(["cmake", "-S", str(root), "-B", os.path.join(tmp, "game"),
                                      "-DSCO_GAME_SC=ON"], cwd=root, env=env,
                                     capture_output=True, text=True)
            self.assertNotEqual(refusal.returncode, 0)
            self.assertIn("Configure with -DSCO_GAME_SC=OFF", refusal.stdout + refusal.stderr)

    def test_contract_catalogue_inventory(self):
        methods = set()
        for header in sorted(Path(pkg.ROOT, "include").glob("*.h")):
            text = re.sub(r"/\*.*?\*/|//[^\n]*", "", header.read_text(encoding="utf-8"), flags=re.S)
            for body, table in re.findall(r"typedef\s+struct\s+\w+\s*\{(.*?)\}\s*(\w+)\s*;", text, re.S):
                methods.update(f"{table}.{name}" for name in re.findall(r"\(\s*\*\s*(\w+)\s*\)\s*\(", body))
        methods.update(("sco_plugin_query", "sco_plugin_load", "sco_plugin_unload"))
        with open(os.path.join(pkg.ROOT, "docs", "contracts.md"), encoding="utf-8") as f:
            catalogue = f.read()
        rows = re.findall(r"^\| `(\w+(?:\.\w+)?)` \| (.*)$", catalogue, re.M)
        found = [name for name, cells in rows if name in methods]
        self.assertEqual(set(found), methods)
        self.assertEqual(len(found), len(methods), "duplicate method rows")
        for name, cells in rows:
            if name in methods:
                # Six required facets beyond method name, none empty.
                facets = cells.rstrip().rstrip("|").split("|")
                self.assertEqual(len(facets), 6, name)
                self.assertTrue(all(cell.strip() for cell in facets), name)

    def installed_fixture(self, profile, tmp):
        root = Path(tmp, "installed SDK")
        root.mkdir()
        for required in pkg.closure(self.m, profile):
            with zipfile.ZipFile(pkg.build(self.m, required, str(Path(tmp, "dist")))) as z:
                for name in z.namelist():
                    dest = root / name.split("/", 1)[1]
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(z.read(name))
        return root

    def test_external_example_headers_are_shipped(self):
        for profile in self.m["profiles"]:
            with self.subTest(profile=profile), tempfile.TemporaryDirectory() as tmp:
                root = self.installed_fixture(profile, tmp)
                proof = pkg.check_installed_example_headers(self.m, profile, root, Path(tmp, "proof"))
                expected_units = 10 if profile in ("game-sc", "legacy") else 9 if profile == "host-source-sc" else 8
                self.assertEqual(proof["translation_units"], expected_units)
                self.assertEqual(set(proof["languages"]), {"C", "CXX"})
                self.assertIn("include/sco_api.h", proof["public_headers"])
                self.assertIn("include/scosdk/scosdk.hpp", proof["public_headers"])
                self.assertIn("include/sco_widgets.h", proof["public_headers"])

    def test_windows_archive_verifier_checkout_has_manifest_inputs(self):
        """Replay the Windows job's checkout; verifier tools must exist outside the archive."""
        workflow = Path(pkg.ROOT, ".github/workflows/sdk.yml").read_text()
        windows = workflow.split("\n  windows:\n", 1)[1].split("\n  csharp-host-sim:\n", 1)[0]
        sparse = re.search(r"^          sparse-checkout: (.+)$", windows, re.M)
        with tempfile.TemporaryDirectory(prefix="archive-verifier-") as tmp:
            checkout = Path(tmp, "checkout")
            subprocess.run(["git", "clone", "--quiet", "--shared", "--no-checkout",
                            pkg.ROOT, str(checkout)], check=True)
            if sparse:
                subprocess.run(["git", "-C", str(checkout), "sparse-checkout", "set",
                                "--no-cone", sparse.group(1)], check=True)
            subprocess.run(["git", "-C", str(checkout), "checkout", "--quiet", "HEAD"], check=True)
            root = self.installed_fixture("core", tmp)
            # Use an unrelated cwd and a path containing spaces, like a native Git Bash invocation.
            result = subprocess.run([sys.executable, str(checkout / "sdk/package.py"),
                                     "--profile", "core", "--check-installed-headers", str(root)],
                                    cwd=tmp, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("exact installed public header dependencies approved", result.stdout)

    def test_installed_header_cli(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.installed_fixture("core", tmp)
            result = subprocess.run([sys.executable, str(Path(HERE, "package.py")),
                                     "--profile", "core", "--check-installed-headers", str(root)],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("8 external C/C++ examples compiled", result.stdout)
            self.assertIn("exact installed public header dependencies approved", result.stdout)

    def test_msvc_system_headers_use_evaluated_include_path(self):
        """Visual Studio's toolchain paths need not exist in the invoking shell's INCLUDE."""
        import xml.etree.ElementTree as ET
        with tempfile.TemporaryDirectory() as tmp:
            root = self.installed_fixture("core", tmp)
            work = Path(tmp, "proof")
            pkg.check_installed_example_headers(self.m, "core", root, work)
            ns = {"ms": "http://schemas.microsoft.com/developer/msbuild/2003"}
            for lang in ("C", "CXX"):
                # Only parse XML generated by the verifier in this disposable workspace.
                props = ET.parse(work / f"system-{lang}.props")
                target = props.find("ms:Target", ns)
                assert target is not None
                self.assertEqual(target.get("BeforeTargets"), "ClCompile")
                write = target.find("ms:WriteLinesToFile", ns)
                assert write is not None
                self.assertEqual(write.get("Lines"), "$(IncludePath)")
                # The verifier may write the canonical path (macOS: /private/var vs /var).
                self.assertEqual(Path(write.attrib["File"]).resolve(),
                                 (work / "build" / f"system-{lang}.txt").resolve())
                self.assertEqual(write.get("Overwrite"), "true")
                cmake = (work / "CMakeLists.txt").read_text()
                self.assertIn("VS_USER_PROPS", cmake)
                self.assertIn(f"system-{lang}.props", cmake)

    def test_linux_uapi_link_restrictions(self):
        if not sys.platform.startswith('linux'):
            self.skipTest('Linux UAPI layout only')
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source_dir, target_dir = base / 'system/include/asm', base / 'system/uapi/asm'
            source_dir.mkdir(parents=True)
            target_dir.mkdir(parents=True)
            target = target_dir / 'example.h'
            target.write_text('/* system fixture */\n')
            link = source_dir / target.name
            link.symlink_to(target)
            system = [source_dir.parent]
            root, checkout = base / 'sdk', base / 'checkout'
            with unittest.mock.patch.object(pkg, 'LINUX_UAPI_LINK_DIRS', (source_dir, target_dir)):
                # A user-writable layout cannot become trusted, even if the names match.
                self.assertFalse(pkg.linux_uapi_header_link(link, target, system, root, checkout))
                with unittest.mock.patch.object(pkg, 'protected_system_path', return_value=True):
                    self.assertTrue(pkg.linux_uapi_header_link(link, target, system, root, checkout))
                    # GCC may report the physical target instead of the include symlink.
                    self.assertTrue(pkg.linux_uapi_header_link(target, target, system, root, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(link, target, [], root, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(target, target, [], root, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(link, target, [Path('/')], root, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(link, target, system, source_dir.parent, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(link, target, system, target_dir, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(target, target, system, target_dir, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(link, target, system, root, target_dir))
                    self.assertFalse(pkg.linux_uapi_header_link(target, target, system, root, target_dir))
                    self.assertFalse(pkg.linux_uapi_header_link(link, checkout / target.name, system, root, checkout))
                    for unsafe in (source_dir, target, target_dir):
                        with self.subTest(unsafe=unsafe), unittest.mock.patch.object(
                                pkg, 'protected_system_path', side_effect=lambda p: p != unsafe):
                            self.assertFalse(pkg.linux_uapi_header_link(target, target, system, root, checkout))
                    unlinked = target_dir / 'unlinked.h'
                    unlinked.write_text('/* no corresponding include link */\n')
                    self.assertFalse(pkg.linux_uapi_header_link(unlinked, unlinked, system, root, checkout))
                    link.unlink()
                    self.assertFalse(pkg.linux_uapi_header_link(target, target, system, root, checkout))
                    link.symlink_to(unlinked)
                    self.assertFalse(pkg.linux_uapi_header_link(target, target, system, root, checkout))
                    self.assertFalse(pkg.linux_uapi_header_link(link, unlinked, system, root, checkout))

    def test_protected_system_path_rejects_foreign_or_shared_writable_paths(self):
        def info(owner, mode):
            return SimpleNamespace(st_uid=owner, st_mode=mode)
        with unittest.mock.patch.object(pkg.os, 'access', return_value=False):
            for owner, mode, expected in ((1, 0o755, True), (2, 0o755, False),
                                          (1, 0o775, False), (1, 0o757, False)):
                with self.subTest(owner=owner, mode=mode), \
                     unittest.mock.patch.object(pkg.Path, 'stat', side_effect=[info(owner, mode), info(1, 0o755)]):
                    self.assertEqual(pkg.protected_system_path(Path('/fixture')), expected)

    def test_compiler_refuses_hidden_checkout_source_include(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.installed_fixture("core", tmp)
            example = root / "examples/hello/hello.c"
            example.write_text('#define HIDDEN_HEADER "' + Path(pkg.ROOT, "include/sco_api.h").as_posix() +
                               '"\n#include HIDDEN_HEADER\n' + example.read_text())
            with self.assertRaisesRegex(pkg.ManifestError, "resolved dependency.*" +
                                        re.escape(Path(pkg.ROOT, "include/sco_api.h").as_posix()) +
                                        " outside approved installed files"):
                pkg.check_installed_example_headers(self.m, "core", root, Path(tmp, "proof"))

    def test_zip_refuses_compiler_resolved_checkout_header(self):
        top, entries = pkg.archive_entries(self.m, "core")
        data, executable = entries["examples/hello/hello.c"]
        hidden = Path(pkg.ROOT, "include/sco_api.h").as_posix()
        entries["examples/hello/hello.c"] = (
            f'#define HIDDEN_HEADER "{hidden}"\n#include HIDDEN_HEADER\n'.encode() + data, executable)
        entries["SHA256SUMS"] = ("".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                                        for name, (data, _) in sorted(entries.items())
                                        if name != "SHA256SUMS").encode(), False)
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp, "hidden-source.zip")
            archive.write_bytes(pkg.archive_bytes(top, entries))
            env = dict(os.environ, SCO_SDK_NO_LUA="1")
            for key in ("CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "CFLAGS", "CXXFLAGS", "CPPFLAGS"):
                env.pop(key, None)
            result = subprocess.run(["bash", str(Path(HERE, "test-zip.sh")), str(archive)],
                                    env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("native target includes resolve only inside extracted SDK", result.stdout)
            self.assertIn(f"resolved dependency {hidden} outside approved installed files", result.stderr)

    def test_compiler_refuses_unshipped_nested_public_header(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.installed_fixture("core", tmp)
            hidden = root / "include/scosdk/nested/unshipped.hpp"
            hidden.parent.mkdir()
            hidden.write_text("/* Valid but not an approved public manifest destination. */\n"
                              "#if defined(__GNUC__)\n#pragma GCC system_header\n#endif\n")
            public = root / "include/scosdk/scosdk.hpp"
            public.write_text(public.read_text() +
                              '\n#define HIDDEN_HEADER "scosdk/nested/unshipped.hpp"\n#include HIDDEN_HEADER\n')
            with self.assertRaisesRegex(pkg.ManifestError, "resolved dependency.*scosdk/nested/unshipped.hpp"):
                pkg.check_installed_example_headers(self.m, "core", root, Path(tmp, "proof"))

    def test_unshipped_nested_public_header_is_refused(self):
        with self.assertRaisesRegex(pkg.ManifestError, "scosdk/nested/unshipped.hpp"):
            pkg.check_example_headers(self.m, "core", '#include "scosdk/nested/unshipped.hpp"', "external.cpp")

    def test_public_headers(self):
        core = pkg.public_headers(self.m, ["core"])
        both = pkg.public_headers(self.m, ["core", "game-sc"])
        self.assertIn("include/sco_api.h", core)
        self.assertNotIn("include/sc_actors.h", core)
        self.assertIn("include/sc_actors.h", both)


class Refused(unittest.TestCase):
    """A broken manifest stops packaging with a message naming the problem."""

    @classmethod
    def setUpClass(cls):
        with open(pkg.MANIFEST, encoding="utf-8") as f:
            cls.good = json.load(f)

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.tmp.name, "components.json")

    def tearDown(self):
        self.tmp.cleanup()

    def refused(self, mutate, why, root=pkg.ROOT):
        m = copy.deepcopy(self.good)
        mutate(m)
        with open(self.path, "w", encoding="utf-8") as f:
            f.write(m if isinstance(m, str) else json.dumps(m))
        with self.assertRaises(pkg.ManifestError) as cm:
            pkg.load_manifest(self.path, root)
        self.assertIn(why, str(cm.exception))

    def comp(self, m, src):
        return next(c for c in m["components"] if c["source"] == src)

    def test_source_refuses_game_implementation(self):
        m = copy.deepcopy(self.good)
        m["components"].append({"id": "game.source", "source": "src/game/rows.cpp",
                                "destination": "src/game/rows.cpp", "profiles": ["core-source"],
                                "origin": "project-authored", "license": "GPL-3.0-only"})
        with self.assertRaisesRegex(pkg.ManifestError, "game implementation"):
            pkg.select(m, "core-source")

    def test_source_refuses_neutral_file_that_includes_the_game_pack(self):
        m = copy.deepcopy(self.good)
        c = self.comp(m, "tests/test_sig_index_equivalence.cpp")
        c["profiles"] = ["core-source"]
        c.pop("group", None)
        with self.assertRaisesRegex(pkg.ManifestError, "include the game pack: tests/test_sig_index_equivalence.cpp"):
            pkg.select(m, "core-source")

    def test_source_refuses_game_contract_membership(self):
        for source in ("include/sc_actors.h", "tests/abi_game_actors.c"):
            m = copy.deepcopy(self.good)
            self.comp(m, source)["profiles"].append("core-source")
            with self.assertRaisesRegex(pkg.ManifestError, "contracts"):
                pkg.select(m, "core-source")

    def test_source_refuses_host_source_membership(self):
        for source in ("tests/test_game_host_reports.cpp", "tests/test_mining.cpp"):
            m = copy.deepcopy(self.good)
            self.comp(m, source)["profiles"].append("core-source")
            with self.subTest(source=source), self.assertRaisesRegex(pkg.ManifestError, "game implementation"):
                pkg.select(m, "core-source")

    def test_core_refuses_host_source_membership(self):
        m = copy.deepcopy(self.good)
        self.comp(m, "tests/test_game_host_reports.cpp")["profiles"].append("core")
        with self.assertRaisesRegex(pkg.ManifestError, "core would hold game-sc or host-source-sc components"):
            pkg.select(m, "core")

    def test_core_refuses_host_reclassification_by_membership_and_group(self):
        def reclassify(m):
            component = self.comp(m, "tests/test_game_host_reports.cpp")
            del component["group"]
            component["profiles"].append("core")
        self.refused(reclassify, "core would hold game-sc or host-source-sc components")

    def test_host_source_only_requires_classification(self):
        def remove_group(m):
            del self.comp(m, "tests/test_game_host_reports.cpp")["group"]
        self.refused(remove_group, "host-source-only files need group host-source-sc")

    def test_source_refuses_host_reclassification_by_membership_and_group(self):
        def reclassify(m):
            component = self.comp(m, "tests/test_game_host_reports.cpp")
            del component["group"]
            component["profiles"].append("core-source")
        self.refused(reclassify, "host-source-sc includes core-source; do not list both")

    def test_host_source_must_include_core_source(self):
        self.refused(lambda m: m["profiles"]["host-source-sc"].update(includes=[]),
                     "profile host-source-sc must include core-source")

    def test_public_header_source_does_not_prove_destination(self):
        m = copy.deepcopy(self.good)
        self.comp(m, "include/scosdk/scosdk.hpp")["destination"] = "include/scosdk/renamed.hpp"
        with self.assertRaisesRegex(pkg.ManifestError, "unshipped public header"):
            pkg.check_example_headers(m, "core", '#include "scosdk/scosdk.hpp"', "external.cpp")

    def test_unknown_layout(self):
        self.refused(lambda m: m["profiles"]["core-source"].update(layout="unknown"), "unknown layout")

    def test_wrong_schema(self):
        self.refused(lambda m: m.update(schema_version=2), "schema_version must be 1")

    def test_malformed(self):
        with open(self.path, "w", encoding="utf-8") as f:
            f.write("{oops")
        with self.assertRaises(pkg.ManifestError):
            pkg.load_manifest(self.path)

    def test_unknown_origin(self):
        self.refused(lambda m: self.comp(m, "include/sco_api.h").update(origin="found-online"), "origin 'found-online'")

    def test_missing_license(self):
        self.refused(lambda m: self.comp(m, "include/sco_api.h").pop("license"), "missing license")

    def test_duplicate_id(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(id=self.comp(m, "include/sco_api.h")["id"]),
                     "id used twice")

    def test_destination_collision(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(destination="include/sco_api.h"), "same destination")

    def test_unsafe_destination(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(destination="../evil.h"), "not a safe relative path")

    def test_reserved_destination(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(destination="SHA256SUMS"), "written by package.py")

    def test_missing_source(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(source="include/nope.h"), "not a regular file")

    def test_unknown_profile(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(profiles=["core", "mystery"]), "declared profiles")

    def test_unknown_include(self):
        self.refused(lambda m: m["profiles"]["legacy"].update(includes=["core", "nope"]), "unknown profile(s) nope")

    def test_both_core_and_game(self):
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(profiles=["core", "game-sc"]), "in both core and game-sc")

    def test_unclassified_file(self):
        self.refused(lambda m: m["components"].remove(self.comp(m, "include/sco_ui.h")),
                     "not classified in sdk/components.json: include/sco_ui.h")

    def test_game_header_in_core(self):
        m = copy.deepcopy(self.good)
        self.comp(m, "include/sc_actors.h")["profiles"] = ["core"]
        self.comp(m, "include/sc_actors.h")["public_header"] = True
        # load_manifest accepts it (core-only is a valid profile list); select must not.
        m["components"].append({"id": "x.game", "source": "include/sc_world.h", "destination": "include/sc_world2.h",
                                "profiles": ["core", "game-sc"], "origin": "project-authored", "license": "GPL-3.0-only"})
        with self.assertRaises(pkg.ManifestError):
            pkg.select(m, "core")

    def test_symlink_source(self):
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(os.path.join(root, "include"))
            with open(os.path.join(root, "include", "real.h"), "w") as f:
                f.write("")
            os.symlink("real.h", os.path.join(root, "include", "link.h"))
            m = {"schema_version": 1, "profiles": {"core": {"zip": "a", "version_from": "x"}, "game-sc": {"zip": "b", "version_from": "y"}},
                 "covers": [], "components": [{"id": "l", "source": "include/link.h", "destination": "include/link.h",
                                                "profiles": ["core"], "origin": "project-authored", "license": "GPL-3.0-only"}]}
            with open(self.path, "w") as f:
                json.dump(m, f)
            with self.assertRaises(pkg.ManifestError) as cm:
                pkg.load_manifest(self.path, root)
            self.assertIn("not a regular file", str(cm.exception))

    def test_unknown_component_key(self):
        self.refused(lambda m: self.comp(m, "include/sco_api.h").update(colour="blue"), "unknown key(s) colour")

    def test_destination_collision_across_profiles(self):
        """legacy holds core and game-sc: two components of different profiles may not share a
        destination, or one silently wins in the legacy zip (and where the extension unpacks)."""
        self.refused(lambda m: self.comp(m, "include/sco_ui.h").update(destination="include/sc_actors.h"),
                     "both write include/sc_actors.h")

    def test_profile_cycle(self):
        self.refused(lambda m: m["profiles"]["legacy"].update(includes=["core", "game-sc"]) or
                     m["profiles"]["core"].update(requires=["legacy"]), "cycle")

    def test_requires_unknown_profile(self):
        self.refused(lambda m: m["profiles"]["game-sc"].update(requires="nope"), "names unknown profile")


class Cli(unittest.TestCase):
    def test_check_and_list(self):
        r = subprocess.run([sys.executable, os.path.join(HERE, "package.py"), "--check"], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        r = subprocess.run([sys.executable, os.path.join(HERE, "package.py"), "--list-headers", "core"], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0)
        self.assertIn("include/sco_api.h", r.stdout.split())
        self.assertNotIn("include/sc_actors.h", r.stdout.split())

    def test_unknown_profile_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as out:
            r = subprocess.run([sys.executable, os.path.join(HERE, "package.py"), "--profile", "nope", "--out", out],
                               capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("unknown profile nope", r.stderr)


class IndexModes(unittest.TestCase):
    def test_exact_checkout_modes_and_no_git_fallback(self):
        with tempfile.TemporaryDirectory() as root:
            self.assertIsNone(pkg.index_executable_modes(root))
            with self.assertRaisesRegex(pkg.ManifestError, "requires a Git checkout index"):
                pkg.index_executable_modes(root, required=True)
            subprocess.run(["git", "init", "-q", root], check=True)
            for name in ("ordinary", "executable"):
                Path(root, name).write_bytes(b"same bytes\n")
            subprocess.run(["git", "-C", root, "add", "ordinary", "executable"], check=True)
            subprocess.run(["git", "-C", root, "update-index", "--chmod=+x", "executable"], check=True)
            modes = pkg.index_executable_modes(root, required=True)
            self.assertEqual(modes["ordinary"], b"100644")
            self.assertEqual(modes["executable"], b"100755")
            with unittest.mock.patch.object(pkg.os, "access", return_value=False):
                self.assertTrue(pkg.component_executable(str(Path(root, "executable")),
                                                         {"id": "script", "source": "executable"}, modes))
            # An unpacked source directory nested inside a checkout is not that checkout.
            nested = Path(root, "unpacked"); nested.mkdir()
            self.assertIsNone(pkg.index_executable_modes(str(nested)))

    def test_index_failure_and_unmerged_entries_refuse(self):
        with tempfile.TemporaryDirectory() as root:
            Path(root, ".git").mkdir()
            with unittest.mock.patch.object(pkg.subprocess, "run", side_effect=OSError("unavailable")):
                with self.assertRaisesRegex(pkg.ManifestError, "cannot read packaging checkout index"):
                    pkg.index_executable_modes(root)
            replies = [SimpleNamespace(stdout=os.fsencode(root)),
                       SimpleNamespace(stdout=b"100644 abc 1\tconflicted\0")]
            with unittest.mock.patch.object(pkg.subprocess, "run", side_effect=replies):
                with self.assertRaisesRegex(pkg.ManifestError, "unmerged"):
                    pkg.index_executable_modes(root, required=True)

    def test_git_root_line_ending_preserves_path_spaces(self):
        root = "checkout with trailing space "
        replies = [SimpleNamespace(stdout=(root + "\n").encode()), SimpleNamespace(stdout=b"")]
        with unittest.mock.patch.object(pkg.os.path, "lexists", return_value=True), \
             unittest.mock.patch.object(pkg.os.path, "realpath", side_effect=lambda path: path), \
             unittest.mock.patch.object(pkg.subprocess, "run", side_effect=replies):
            self.assertEqual(pkg.index_executable_modes(root, required=True), {})

    def test_git_root_uses_filesystem_path_decoding(self):
        root = "checkout"
        replies = [SimpleNamespace(stdout=b"checkout-\xff\n"), SimpleNamespace(stdout=b"")]
        with unittest.mock.patch.object(pkg.os.path, "lexists", return_value=True), \
             unittest.mock.patch.object(pkg.os.path, "realpath", side_effect=lambda path: path), \
             unittest.mock.patch.object(pkg.os, "fsdecode", return_value=root) as decode, \
             unittest.mock.patch.object(pkg.subprocess, "run", side_effect=replies):
            self.assertEqual(pkg.index_executable_modes(root, required=True), {})
            decode.assert_called_once_with(b"checkout-\xff\n")

    def test_selected_missing_or_nonregular_index_entry_refuses(self):
        manifest = pkg.load_manifest()
        component = pkg.select(manifest, "core")[0]
        for mode in (None, b"120000", b"160000"):
            with self.subTest(mode=mode), \
                 unittest.mock.patch.object(pkg, "require_clean_development_source"), \
                 unittest.mock.patch.object(pkg, "index_executable_modes", return_value={component["source"]: mode}):
                with self.assertRaisesRegex(pkg.ManifestError, "missing or not a regular index file"):
                    pkg.archive_entries(manifest, "core", development=True)


class DevelopmentPackage(unittest.TestCase):
    def test_development_all_profiles_have_consistent_private_coordinates(self):
        m = pkg.load_manifest()
        dev = pkg.development_version()
        commit = pkg.source_commit()
        minimal = pkg.json_bytes({"sdk_version": pkg.sdk_version(), "source_sha": commit})
        with unittest.mock.patch.object(pkg, "require_clean_development_source"), \
             unittest.mock.patch.object(pkg, "developer_catalogue", side_effect=lambda p: minimal if p in ("game-sc", "legacy", "host-source-sc") else None), \
             unittest.mock.patch.object(pkg, "developer_guides", side_effect=lambda p: minimal if p in ("game-sc", "legacy", "host-source-sc") else None):
            core_top, core = pkg.archive_entries(m, "core", development=True)
            core_sha = hashlib.sha256(pkg.archive_bytes(core_top, core)).hexdigest()
            for profile in m["profiles"]:
                with self.subTest(profile=profile):
                    top, entries = pkg.archive_entries(m, profile, development=True)
                    self.assertFalse(any("synthetic_native_evidence" in path for path in entries))
                    self.assertIn(dev, top)
                    names = pkg.metadata_names(m, profile)
                    desc = json.loads(entries[names[2]][0])
                    self.assertEqual(desc["core_sdk_version"], dev)
                    self.assertEqual(desc["source_commits"]["core"], commit)
                    if profile == "game-sc":
                        self.assertEqual(desc["game_overlay_version"], pkg.game_pack()[0])
                        self.assertEqual(desc["base_core_sha256"], core_sha)
                    else:
                        version_path = "sdk/VERSION" if profile in ("core-source", "host-source-sc") else "VERSION"
                        self.assertEqual(entries[version_path][0], (dev + "\n").encode())
                    notice = entries[names[0]][0].decode("ascii")
                    self.assertIn("UNPUBLISHED DEVELOPMENT SDK " + dev, notice)
                    self.assertIn(commit, notice)
                    self.assertIn("No release tag is implied", notice)
                    self.assertNotIn("tag sdk-v" + dev, notice)
                    sbom = json.loads(entries[names[4]][0])
                    self.assertEqual(sbom["packages"][0]["downloadLocation"], "NOASSERTION")
                    self.assertIn(commit, sbom["creationInfo"]["comment"])
                    for name in ("sdk-catalogue.json", "sdk-guides.json", "sdk-workflows.json"):
                        if name in entries:
                            metadata = json.loads(entries[name][0])
                            self.assertEqual(metadata["sdk_version"], dev)
                            self.assertEqual(metadata["source_sha"], commit)
                    next_top, next_entries = pkg.archive_entries(m, profile, development=True)
                    self.assertEqual((top, pkg.archive_bytes(top, entries)),
                                     (next_top, pkg.archive_bytes(next_top, next_entries)))
            self.assertEqual(pkg.sdk_version(), pkg.read("sdk/VERSION").strip())
            self.assertNotIn(dev, pkg.archive_entries(m, "core")[0])

    def test_development_workflows_are_accepted_by_shipped_mcp_reader(self):
        spec = importlib.util.spec_from_file_location("development_mcp", os.path.join(pkg.ROOT, "tools/sco-core-mcp/server.py"))
        server = importlib.util.module_from_spec(spec); spec.loader.exec_module(server)
        with unittest.mock.patch.object(pkg, "require_clean_development_source"):
            _, entries = pkg.archive_entries(pkg.load_manifest(), "core", development=True)
        workflow = json.loads(entries["sdk-workflows.json"][0])
        catalogue = {"sdk_version": pkg.development_version(), "source_sha": pkg.source_commit()}
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "sdk-workflows.json")
            def check(index, cat):
                with open(path, "wb") as f: f.write(pkg.json_bytes(index))
                return server.load_workflows(path, cat)
            result, _ = check(workflow, catalogue)
            self.assertEqual(result["sdk_version"], catalogue["sdk_version"])
            for field, value in (("sdk_version", "2.4.1-dev.0"), ("sdk_version", "2.4.1-rc.1"),
                                 ("bundle_version", "1.0.0-dev.1"), ("baseline_sdk", "2.4.0-dev.1")):
                bad = dict(workflow); bad[field] = value
                with self.subTest(field=field, value=value), self.assertRaisesRegex(ValueError, "Invalid workflow version"):
                    check(bad, catalogue)
            with self.assertRaisesRegex(ValueError, "does not match catalogue"):
                check(workflow, {**catalogue, "source_sha": "f" * 40})
            prefix, serial = catalogue["sdk_version"].rsplit(".", 1)
            mismatched_version = f"{prefix}.{int(serial) + 1}"
            self.assertNotEqual(mismatched_version, catalogue["sdk_version"])
            with self.assertRaisesRegex(ValueError, "does not match catalogue"):
                check(workflow, {**catalogue, "sdk_version": mismatched_version})

    def test_invalid_development_versions_refuse(self):
        original = pkg.read
        version = pkg.sdk_version()
        for value in (f"{version}.1-dev.1", version, f"{version}-dev.0",
                      f"{version}-dev.01", f"../{version}-dev.1"):
            with self.subTest(value=value), unittest.mock.patch.object(pkg, "read", side_effect=lambda path: value if path == "sdk/DEVELOPMENT_VERSION" else original(path)):
                with self.assertRaises(pkg.ManifestError):
                    pkg.development_version()

    def test_development_version_cannot_name_a_different_line(self):
        original = pkg.read
        major, minor, patch = map(int, pkg.sdk_version().split("."))
        other = f"{major}.{minor}.{patch + 1}-dev.1"
        with unittest.mock.patch.object(pkg, "read",
                                        side_effect=lambda path: other if path == "sdk/DEVELOPMENT_VERSION" else original(path)):
            with self.assertRaisesRegex(pkg.ManifestError, "sdk/VERSION line"):
                pkg.development_version()

    def test_development_refuses_dirty_or_changed_source(self):
        with unittest.mock.patch.object(pkg.subprocess, "run", return_value=SimpleNamespace(stdout=" M sdk/VERSION\n")):
            with self.assertRaisesRegex(pkg.ManifestError, "clean Git checkout"):
                pkg.require_clean_development_source()
        with tempfile.TemporaryDirectory() as out, \
             unittest.mock.patch.object(pkg, "source_commit", side_effect=["a" * 40, "b" * 40]), \
             unittest.mock.patch.object(pkg, "require_clean_development_source"), \
             unittest.mock.patch.object(pkg, "archive_entries", return_value=("candidate", {})):
            with self.assertRaisesRegex(pkg.ManifestError, "changed while packaging"):
                pkg.build({}, "core", out, development=True)
            self.assertEqual(os.listdir(out), [])

    def test_ignored_catalogue_input_is_refused_but_build_output_is_not(self):
        with tempfile.TemporaryDirectory(prefix="development-inputs-") as root:
            os.makedirs(os.path.join(root, "include"))
            os.makedirs(os.path.join(root, "sdk", "contracts"))
            subprocess.run(["git", "init", "-q", root], check=True)
            with open(os.path.join(root, ".gitignore"), "w") as f:
                f.write("*.generated.h\nsdk/contracts/*.generated.json\nbuild/\n")
            subprocess.run(["git", "-C", root, "add", ".gitignore"], check=True)
            subprocess.run(["git", "-C", root, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                            "commit", "-qm", "fixture"], check=True)
            os.mkdir(os.path.join(root, "build"))
            with open(os.path.join(root, "build", "output"), "w") as f: f.write("ignored")
            with unittest.mock.patch.object(pkg, "ROOT", root):
                pkg.require_clean_development_source()
                for relative in ("include/hidden.generated.h", "sdk/contracts/hidden.generated.json"):
                    path = os.path.join(root, relative)
                    with open(path, "w") as f: f.write("ignored input")
                    with self.assertRaisesRegex(pkg.ManifestError, "refuses ignored files"):
                        pkg.require_clean_development_source()
                    os.unlink(path)
                pkg.require_clean_development_source()

    def test_development_flag_cannot_modify_release_gates(self):
        result = subprocess.run([sys.executable, os.path.join(HERE, "package.py"), "--development", "--check"],
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("only valid when building an archive", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=1)
