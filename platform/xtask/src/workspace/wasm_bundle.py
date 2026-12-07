# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the exact built SDK and bundle; never publish or contact a service."""
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import sys
import threading
import tomllib

from wasm_bundle_notices import check_missing_unicode_notice, check_notice_bytes

STORE_DIR = "bundles-v1"


def run(*args, env=None, fail=None):
    result = subprocess.run(args, env=env, stdin=subprocess.DEVNULL, capture_output=True,
                            encoding="utf-8", errors="replace")
    if fail is None and result.returncode:
        raise RuntimeError(f"{args[0]} {args[1:]}: exit {result.returncode}\n{result.stdout}{result.stderr}")
    if fail is not None and (result.returncode == 0 or fail not in result.stderr):
        raise RuntimeError(f"expected refusal {fail!r}: exit {result.returncode}\n{result.stdout}{result.stderr}")
    return result.stdout


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inventory(archive):
    with archive.open("rb") as stream:
        assert stream.read(8) == b"SCOWASM1"
        size = int.from_bytes(stream.read(4), "little")
        return json.loads(stream.read(size))["files"]


def check_notices(outputs, installed, cargo, target, env):
    root = Path(installed["host"]).parent
    manifest = json.loads(Path(installed["manifest"]).read_bytes())
    revision = run("git", "rev-parse", "HEAD").strip()
    assert manifest["release"]["source_commit"] == revision
    expected = subprocess.check_output(["git", "show", "HEAD:Cargo.lock"])
    lock = (root / "Cargo.lock").read_bytes()
    assert lock == expected, "bundle must ship the committed lock verbatim"
    assert manifest["cargo_lock_sha256"] == sha256(root / "Cargo.lock")
    provenance = json.loads(Path("docs/legal/provenance.json").read_bytes())["wasm_host_bundle"]
    for output in outputs:
        assert {path.name for path in output.iterdir()} == set(provenance["build_outputs"])
    installed_files = set(provenance["installed_files"]) - (
        {"sco-host"} if target.endswith("-msvc") else {"sco-host.exe"})
    assert {path.name for path in root.iterdir()} == installed_files

    tree = run(cargo, "tree", "--locked", "-p", "sco-host-headless", "--edges", "normal,build",
               "--target", target, "--features", "wasm,synthetic", "--prefix", "none", "--format", "{p}", env=env)
    selected = {}
    lock_rows = tomllib.loads(lock.decode())["package"]
    for row in lock_rows:
        selected.setdefault((row["name"], row["version"]), []).append(row.get("source", "SCO workspace"))
    expected_crates = set()
    for line in tree.splitlines():
        name, version, *_ = line.split()
        assert version.startswith("v")
        coordinates = name, version[1:]
        source, = selected[coordinates]
        expected_crates.add((*coordinates, source))

    metadata = json.loads(run(cargo, "metadata", "--locked", "--format-version", "1",
                              "--filter-platform", target,
                              "--features", "sco-host-headless/wasm,sco-host-headless/synthetic", env=env))
    notices = (root / "THIRD-PARTY-NOTICES.txt").read_bytes()
    scope = notices, expected_crates, metadata["packages"], Path.cwd(), manifest["release"]["wasmtime_version"]
    crates, texts = check_notice_bytes(*scope)
    check_missing_unicode_notice(*scope)
    return {"source_commit": revision, "lock_sha256": manifest["cargo_lock_sha256"],
            "documented_crates": crates, "verified_notice_texts": texts,
            "rejects_missing_unicode_license": True}


def check_bad_imports(root, archive, pin, sco, env, status):
    tampered = root / "refusal.bundle"
    size = pin["bytes"]
    with archive.open("rb") as stream:
        assert stream.read(8) == b"SCOWASM1"
        manifest = stream.read(int.from_bytes(stream.read(4), "little"))
    source = json.loads(manifest)["release"]["source_commit"].encode()
    abi = pin["host_abi"].encode()
    target = pin["target"].encode()
    cases = [
        ("bad-header", b"", b"!", 0, "bad Wasm bundle header"),
        ("bad-manifest", b"", b"!", 12, "bad Wasm bundle manifest"),
        ("wrong-schema", b'"schema":1', b'"schema":2', None, "unsupported Wasm bundle schema"),
        ("wrong-target", target, b"x" * len(target), None, "wrong Wasm bundle target"),
        ("wrong-abi", b'"host_abi":"' + abi, b'"host_abi":"' + b"x" * len(abi), None, "wrong Wasm bundle host ABI"),
        ("wrong-whole-digest", source, (b"0" if source[:1] != b"0" else b"1") + source[1:], None, "Wasm bundle SHA-256 mismatch"),
        ("tampered-payload", b"", b"!", size - 1, "file SHA-256 mismatch"),
        ("truncated-file", b"", b"", size - 1, "truncated Wasm bundle"),
        ("oversized-file", b"", b"!", size, "Wasm bundle size mismatch"),
    ]
    for case, marker, replacement, offset, message in cases:
        shutil.copyfile(archive, tampered)
        with tampered.open("r+b") as stream:
            if offset is None:
                offset = 12 + manifest.index(marker)
                assert len(marker) == len(replacement)
            stream.seek(offset)
            if not replacement:
                stream.truncate()
            elif case == "tampered-payload":
                original = stream.read(1)
                stream.seek(offset)
                stream.write(bytes([original[0] ^ 1]))
            else:
                stream.write(replacement)
        run(sco, "wasm", "import", tampered, env=env, fail=message)
        assert status()["status"] == "available", case
        assert not (Path(env["SCO_WASM_HOME"]) / STORE_DIR / pin["sha256"]).exists(), case
    tampered.unlink()
    return [case[0] for case in cases]


def check_stock_profile(root, stock, abi, env):
    profile = root / "sco-extension.toml"
    graph = root / "native.json"
    report = root / "native-report.json"
    profile.write_text(f"""schema=1
[plugin]
id="native-only"
name="Native only"
kind="profile"
version="1.0.0"
license="GPL-3.0-only"
[platform]
sdk="{abi['sdk']}"
target="any"
[profile]
host="sco-host"
""", encoding="utf-8")
    graph.write_bytes(b'{"schema":1,"objects":{}}')
    run(stock, "--profile", profile, "--install-root", root / "objects",
        "--lab-selection", graph, "--report", report, env=env)
    result = json.loads(report.read_bytes())
    assert result["state"] == "stopped" and not result["extensions"] and not result["providers"]
    assert not Path(env["SCO_WASM_HOME"]).exists()


def check_unsafe_store(sco, home, env, windows, status):
    if windows:
        # This is a throwaway fixture owned by this test. Grant a write ACE only
        # for the negative, then restore the precise default before continuing.
        run("icacls.exe", home, "/grant", "*S-1-1-0:(WD)")
    else:
        mode = home.stat().st_mode & 0o777
        home.chmod(mode | 0o020)
    try:
        run(sco, "wasm", "status", "--json", env=env, fail="writable by other")
    finally:
        if windows:
            run("icacls.exe", home, "/remove:g", "*S-1-1-0")
        else:
            home.chmod(mode)
    assert status()["status"] == "available"


def profile_start_refusal(root, sco, stock, target, env):
    profile = root / "sco-extension.toml"
    profile.write_text(
        f"""schema=1
[plugin]
id="delivery-check"
name="Delivery check"
kind="profile"
version="1.0.0"
license="GPL-3.0-only"
[platform]
sdk="{target['sdk']}"
target="any"
[dependencies]
probe="1.0.0"
[profile]
host="sco-host"
""",
        encoding="utf-8",
    )
    # A shape-valid, deliberately unusable selection. This check requires the
    # opt-in / stock refusal to happen before lock replay or any guest entry.
    lock = root / "sco.lock.json"
    digest = "0" * 64
    lock.write_bytes((json.dumps({
        "schema": 1, "target": target, "index_packages_sha256": None,
        "profile": {"id": "delivery-check", "version": "1.0.0",
                    "manifest_sha256": digest, "artifact_sha256": None,
                    "inventory_sha256": None, "bytes": None},
        "roots": ["probe"], "dependencies": [], "providers": [], "bindings": [],
        "activation_order": ["probe"],
        "packages": [{"id": "probe", "version": "1.0.0", "kind": "wasm", "target": "any",
                      "origin": "archive", "manifest_sha256": digest, "sha256": digest,
                      "inventory_sha256": digest, "bytes": 22}],
    }, sort_keys=True, separators=(",", ":")) + "\n").encode())
    report = root / "refusal.json"
    args = ("--profile", profile, "--install-root", root / "objects", "--lock", lock, "--report", report)
    run(sco, "run", *args, env=env, fail="needs explicit consent")
    assert not report.exists(), "the profile host launched before consent"
    run(stock, *args, env=env, fail="sco wasm enable")
    refused = json.loads(report.read_bytes())
    assert refused["state"] == "failed" and not refused["extensions"]


def verify(root, target):
    windows = target.endswith("-msvc")
    root.mkdir()
    cargo = os.getenv("CARGO", "cargo")
    sdk_target = root / "sdk"
    env = {**os.environ, "CARGO_TARGET_DIR": str(sdk_target), "SCO_WASM_HOME": str(root / "user")}
    env.pop("SCO_WASM_BUNDLE_INDEX", None)
    env.pop("SCO_STOCK_HOST_SHA256", None)
    suffix = ".exe" if windows else ""
    stock = sdk_target / target / "debug" / f"sco-host{suffix}"
    sco = stock.with_name(f"sco{suffix}")
    tree = run(cargo, "tree", "--locked", "-p", "sco-host-headless", "-p", "sco-cli", "--edges", "normal", "--target", target, env=env)
    assert "wasmtime" not in tree
    run(cargo, "build", "--locked", "-p", "sco-host-headless", "--target", target, env=env)
    stock_target = json.loads(run(stock, "--describe-target"))["target"]
    assert "wasm" not in stock_target["kinds"]
    env["SCO_STOCK_HOST_SHA256"] = sha256(stock)
    assert stock_target["host_sha256"] == env["SCO_STOCK_HOST_SHA256"]
    run(cargo, "build", "--locked", "-p", "sco-cli", "--target", target, env=env)
    unpinned = root / "adjacent-wasm" / f"sco-unpinned{suffix}"
    unpinned.parent.mkdir()
    shutil.copy2(sco, unpinned)
    status = lambda: json.loads(run(sco, "wasm", "status", "--json", env=env))
    assert status()["status"] == "unavailable"
    run(sco, "wasm", "enable", "--yes", env=env, fail="no built-in Wasm bundle pin")
    assert not Path(env["SCO_WASM_HOME"]).exists()
    check_stock_profile(root, stock, stock_target, env)
    if windows:
        run(cargo, "xtask", "native-author", env=env)
        assert not Path(env["SCO_WASM_HOME"]).exists()

    requests = []
    served = {"payload": None, "truncate": None}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            if self.path != "/sco-wasm.bundle" or served["payload"] is None:
                self.send_error(404)
                return
            with served["payload"].open("rb") as stream:
                size = os.fstat(stream.fileno()).st_size
                mode = served["truncate"]
                remaining = size - (mode in ("short", "wire"))
                extra = 65536 if mode == "oversize" else 0
                advertised = remaining if mode == "short" else size + extra
                self.send_response(200)
                self.send_header("Content-Length", str(advertised))
                self.end_headers()
                while remaining:
                    block = stream.read(min(remaining, 65536))
                    self.wfile.write(block)
                    remaining -= len(block)
                if extra:
                    try:
                        self.wfile.write(b"x" * extra)
                    except (BrokenPipeError, ConnectionResetError, ssl.SSLEOFError):
                        pass  # The SDK may close the pipe after its single overflow byte.

    cert = root / "cert.pem"
    key = root / "key.pem"
    config = root / "openssl.cnf"
    config.write_text("[req]\ndistinguished_name=dn\n[dn]\n", encoding="utf-8")
    run("openssl", "req", "-config", config, "-x509", "-newkey", "rsa:2048", "-nodes",
        "-days", "1", "-subj", "/CN=SCO hosted loopback", "-addext", "subjectAltName=IP:127.0.0.1",
        "-addext", "extendedKeyUsage=serverAuth", "-keyout", key, "-out", cert)
    env["NO_PROXY"] = "127.0.0.1"
    env["CURL_CA_BUNDLE"] = str(cert)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    source = f"https://127.0.0.1:{server.server_port}/sco-wasm.bundle"
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        outputs = [root / "first", root / "second"]
        for out in outputs:
            # Independent Cargo output trees; share only the pinned toolchain / crate cache.
            out_env = {**env, "CARGO_TARGET_DIR": str(out.with_suffix(".cargo"))}
            run(cargo, "xtask", "wasm-bundle", "--target", target, "--out", out, "--source", source, env=out_env)
        archive, second = (out / "sco-wasm.bundle" for out in outputs)
        pinned = json.loads((outputs[0] / "sco-wasm-index.json").read_text(encoding="utf-8"))
        first_sha, second_sha = map(sha256, (archive, second))
        assert first_sha == pinned["sha256"], "producer index did not pin the exact output"
        if first_sha != second_sha:
            raise AssertionError(
                f"bundle bytes differ: {first_sha} {inventory(archive)}; "
                f"{second_sha} {inventory(second)}"
            )
        print(f"Two locked builds: {first_sha}; {pinned['bytes']} bytes; target {target}", flush=True)
        env["SCO_WASM_BUNDLE_INDEX"] = str(outputs[0] / "sco-wasm-index.json")
        run(cargo, "build", "--locked", "-p", "sco-cli", "--target", target, env=env)
        assert status()["status"] == "available"
        run(sco, "wasm", "enable", env=env, fail="needs explicit consent")
        assert not requests
        assert status()["status"] == "available"

        refused_imports = check_bad_imports(root, archive, pinned, sco, env, status)
        home = Path(env["SCO_WASM_HOME"]) / STORE_DIR
        check_unsafe_store(sco, home, env, windows, status)
        served["payload"] = archive
        untrusted_env = {k: v for k, v in env.items() if k != "CURL_CA_BUNDLE"}
        run(sco, "wasm", "enable", "--yes", env=untrusted_env, fail="Wasm bundle download failed")
        assert not requests and status()["status"] == "available"
        negative = [
            ("short", "truncated Wasm bundle"),
            ("wire", "Wasm bundle download failed"),
            ("oversize", f"received at least {pinned['bytes'] + 1}; nothing installed"),
        ]
        for kind, message in negative:
            served["truncate"] = kind
            run(sco, "wasm", "enable", "--yes", env=env, fail=message)
            assert status()["status"] == "available"
            assert not (home / "download.part").exists()
            assert not (home / first_sha).exists()
        pending = home / "pending"
        pending.mkdir()
        (pending / stock.name).write_bytes(b"interrupted installation")
        (home / "download.part").write_bytes(b"interrupted download")
        assert status()["status"] == "available"
        served["truncate"] = None
        run(sco, "wasm", "enable", "--yes", env=env)
        assert requests == ["/sco-wasm.bundle"] * 4
        assert not pending.exists() and not (home / "download.part").exists()
        online = status()
        run(sco, "wasm", "remove", env=env)
        run(sco, "wasm", "import", archive, env=env)
        installed = status()
        assert installed == online
        assert installed["status"] == "installed" and installed["sha256"] == first_sha
        run(sco, "wasm", "enable", env=env)
        assert len(requests) == 4
        manifest = json.loads(Path(installed["manifest"]).read_text(encoding="utf-8"))
        assert manifest["release"]["host_abi"] == pinned["host_abi"]
        host_target = json.loads(run(installed["host"], "--describe-target"))["target"]
        assert "wasm" in host_target["kinds"] and host_target["abi"] == pinned["host_abi"]
        assert host_target["host_sha256"] == sha256(Path(installed["host"]))
        assert host_target["host_sha256"] == pinned["host_sha256"]
        routing_env = {**env, "SCO_ROUTE_RECEIPTS": str(root / "host-routing"),
                       "SCO_ROUTE_WASM_HOST": installed["host"],
                       "SCO_ROUTE_UNPINNED_CLI": str(unpinned)}
        witness = "locked_host_selects_exact_binary_without_package_kind_heuristics"
        output = run(cargo, "test", "--locked", "-p", "sco-cli", "--target", target,
                     "--test", "wasm_routing", witness, "--", "--ignored", "--exact", env=routing_env)
        assert f"test {witness} ... ok" in output
        assert len(requests) == 4
        notice_receipt = check_notices(outputs, installed, cargo, target, env)
        with Path(installed["host"]).open("ab") as corrupt:
            corrupt.write(b"tampered install")
        run(sco, "wasm", "status", "--json", env=env, fail="installed file size mismatch")
        run(sco, "wasm", "enable", "--yes", env=env, fail="installed file size mismatch")
        run(sco, "wasm", "remove", env=env)
        run(sco, "wasm", "import", archive, env=env)
        assert status() == installed
        run(sco, "wasm", "remove", env=env)
        assert not Path(installed["host"]).exists()
        profile_start_refusal(root, sco, stock, host_target, env)
        assert len(requests) == 4
        return {
            "target": target, "sha256": first_sha, "bytes": pinned["bytes"],
            "equal_independent_builds": True, "offline_import_and_reuse": True,
            "consent_refusal": True, "https_source_requests": len(requests),
            "untrusted_tls_rejected": True,
            "native_host_excludes_wasmtime": True, "installed_host_declares_wasm": True,
            "profile_start_requires_preflight": True, "stock_component_refusal": True,
            "refused_offline_imports": refused_imports, "truncated_download_refusals": 2,
            "interrupted_install_recovery": True, "tampered_install_recovery": True,
            "stock_profile_completed_without_bundle": True, "windows_native_plugin_loaded": windows,
            "notice_coverage": notice_receipt,
            "oversize_download_capped": True, "writable_store_refused": True, "stock_and_bundle_host_pins_replayed": True,
            "adjacent_wasm_cannot_bypass_consent_or_pin": True,
        }
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == "__main__":
    directory, triple = Path(sys.argv[1]).resolve(), sys.argv[2]
    receipt = verify(directory, triple)
    (directory / "qualification.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
