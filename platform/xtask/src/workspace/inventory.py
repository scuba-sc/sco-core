# SPDX-License-Identifier: GPL-3.0-only
"""Join the production lock's registry coordinates with Cargo's declared licence metadata."""
import argparse
import json
from pathlib import Path
import subprocess
import tomllib


BEGIN = "<!-- platform-cargo-inventory:begin -->"
END = "<!-- platform-cargo-inventory:end -->"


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cargo")
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    metadata = subprocess.run([
        options.cargo, "metadata", "--locked", "--all-features", "--format-version=1",
    ], stdout=subprocess.PIPE)
    if metadata.returncode:
        parser.exit(metadata.returncode, "Cargo could not resolve the locked inventory\n")
    try:
        lock = tomllib.loads(Path("Cargo.lock").read_text(encoding="utf-8"))
        output = inventory(lock, json.loads(metadata.stdout))
        if options.check:
            path = Path("docs/legal/third-party-inventory.md")
            text = path.read_text(encoding="utf-8")
            if text.count(BEGIN) != 1 or text.count(END) != 1:
                raise ValueError(f"{path}: missing or repeated inventory markers")
            recorded = text.split(BEGIN, 1)[1].split(END, 1)[0].strip()
            if output != recorded:
                raise ValueError(f"{path}: Cargo inventory is stale; run cargo xtask inventory")
        else:
            print(output)
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
