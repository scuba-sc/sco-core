# SPDX-License-Identifier: GPL-3.0-only
"""Join the production lock's registry coordinates with Cargo's declared licence metadata."""
import argparse
import json
from pathlib import Path
import subprocess
import tomllib


SCOPES = {
    "cargo": Path("."),
    "wasm-guest": Path("platform/examples/hello-wasm"),
}


def coordinates(package):
    return package["name"], package["version"], package["source"]


def inventory(lock, metadata):
    packages = {
        coordinates(package): package
        for package in metadata["packages"] if package.get("source")
    }
    rows = [
        "| Crate | Version | Registry source | SHA-256 | Declared SPDX expression |",
        "|---|---|---|---|---|",
    ]
    for package in sorted((p for p in lock["package"] if "source" in p), key=coordinates):
        name, version, source = coordinates(package)
        locked = packages.pop((name, version, source), None)
        if not locked or not locked.get("license") or not source.startswith("registry+") or "checksum" not in package:
            raise ValueError(f"{name} {version}: missing resolved registry, checksum or SPDX metadata")
        rows.append(f'| `{name}` | `{version}` | `{source}` | `{package["checksum"]}` | `{locked["license"]}` |')
    if packages:
        raise ValueError(f"resolved dependency outside the lock inventory: {next(iter(packages))}")
    return "\n".join(rows)


def resolve(cargo, scope):
    metadata = subprocess.run(
        [cargo, "metadata", "--locked", "--all-features", "--format-version=1"],
        cwd=scope,
        stdout=subprocess.PIPE,
        check=True,
    )
    lock = tomllib.loads((scope / "Cargo.lock").read_text(encoding="utf-8"))
    return inventory(lock, json.loads(metadata.stdout))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cargo")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--guest", action="store_true", help="render the independent Wasm guest inventory")
    options = parser.parse_args()
    try:
        if options.check:
            path = Path("docs/legal/third-party-inventory.md")
            text = path.read_text(encoding="utf-8")
            for name, scope in SCOPES.items():
                begin = f"<!-- platform-{name}-inventory:begin -->"
                end = f"<!-- platform-{name}-inventory:end -->"
                if text.count(begin) != 1 or text.count(end) != 1:
                    raise ValueError(f"{path}: missing or repeated {name} inventory markers")
                recorded = text.split(begin, 1)[1].split(end, 1)[0].strip()
                if resolve(options.cargo, scope) != recorded:
                    raise ValueError(f"{path}: {name} inventory is stale")
        else:
            print(resolve(options.cargo, SCOPES["wasm-guest" if options.guest else "cargo"]))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
