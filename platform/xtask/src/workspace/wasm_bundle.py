# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the exact built SDK and bundle; never publish or contact a service."""
import functools
import hashlib
import http.server
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
import threading


def run(*args, env=None, fail=None):
    result = subprocess.run(args, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True)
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
    root.mkdir()
    windows = target.endswith("-msvc")
    cargo = os.getenv("CARGO", "cargo")
    sdk_target = root / "sdk"
    env = {**os.environ, "CARGO_TARGET_DIR": str(sdk_target), "SCO_WASM_HOME": str(root / "user")}
    env.pop("SCO_WASM_BUNDLE_INDEX", None)
    suffix = ".exe" if windows else ""
    stock = sdk_target / target / "debug" / f"sco-host{suffix}"
    sco = stock.with_name(f"sco{suffix}")
    tree = run(cargo, "tree", "--locked", "-p", "sco-host-headless", "-p", "sco-cli", "--edges", "normal", "--target", target, env=env)
    assert "wasmtime" not in tree
    run(cargo, "build", "--locked", "-p", "sco-cli", "-p", "sco-host-headless", "--target", target, env=env)
    status = lambda: json.loads(run(sco, "wasm", "status", "--json", env=env))
    assert status()["status"] == "unavailable"
    run(sco, "wasm", "enable", "--yes", env=env, fail="no built-in Wasm bundle pin")
    assert not Path(env["SCO_WASM_HOME"]).exists()
    assert "wasm" not in json.loads(run(stock, "--describe-target"))["target"]["kinds"]

    requests = []
    served = {"payload": None, "truncate": False}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            if self.path != "/sco-wasm.bundle" or served["payload"] is None:
                self.send_error(404)
                return
            with served["payload"].open("rb") as stream:
                size = os.fstat(stream.fileno()).st_size
                if served["truncate"]:
                    size -= 1
                self.send_response(200)
                self.send_header("Content-Length", str(size))
                self.end_headers()
                remaining = size
                while remaining:
                    block = stream.read(min(remaining, 65536))
                    self.wfile.write(block)
                    remaining -= len(block)

    server = None
    if windows:
        source = "https://127.0.0.1:1/sco-wasm.bundle"
    else:
        cert = root / "cert.pem"
        key = root / "key.pem"
        run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=loopback",
            "-addext", "subjectAltName=IP:127.0.0.1", "-keyout", key, "-out", cert)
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

        if server is not None:
            served["payload"] = archive
            served["truncate"] = True
            run(sco, "wasm", "enable", "--yes", env=env, fail="truncated Wasm bundle")
            assert status()["status"] == "available"
            served["truncate"] = False
            run(sco, "wasm", "enable", "--yes", env=env)
            assert requests == ["/sco-wasm.bundle"] * 2
            online = status()
            run(sco, "wasm", "remove", env=env)
        else:
            online = None
        run(sco, "wasm", "import", archive, env=env)
        installed = status()
        assert online is None or installed == online
        assert installed["status"] == "installed" and installed["sha256"] == first_sha
        run(sco, "wasm", "enable", env=env)
        assert len(requests) == (2 if server is not None else 0)
        manifest = json.loads(Path(installed["manifest"]).read_text(encoding="utf-8"))
        assert manifest["release"]["host_abi"] == pinned["host_abi"]
        host_target = json.loads(run(installed["host"], "--describe-target"))["target"]
        assert "wasm" in host_target["kinds"] and host_target["abi"] == pinned["host_abi"]
        assert host_target["host_sha256"] == sha256(Path(installed["host"]))
        run(sco, "wasm", "remove", env=env)
        assert not Path(installed["host"]).exists()
        profile_start_refusal(root, sco, stock, host_target, env)
        assert len(requests) == (2 if server is not None else 0)
        return {
            "target": target, "sha256": first_sha, "bytes": pinned["bytes"],
            "equal_independent_builds": True, "offline_import_and_reuse": True,
            "consent_refusal": True, "https_source_requests": len(requests),
            "native_host_excludes_wasmtime": True, "installed_host_declares_wasm": True,
            "profile_start_requires_preflight": True, "stock_component_refusal": True,
        }
    finally:
        if server is not None:
            server.shutdown()
            server.server_close()
            thread.join()


if __name__ == "__main__":
    directory, triple = Path(sys.argv[1]).resolve(), sys.argv[2]
    receipt = verify(directory, triple)
    (directory / "qualification.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
