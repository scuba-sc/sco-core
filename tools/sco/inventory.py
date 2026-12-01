#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 the sco-core contributors
# SPDX-License-Identifier: GPL-3.0-only
"""Generate or check the sco crate table in the repository's third-party inventory."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
LOCKFILE = "tools/sco/Cargo.lock"
MANIFEST = "tools/sco/Cargo.toml"
INVENTORY = "docs/legal/third-party-inventory.md"
BEGIN = "<!-- sco-crates:begin -->"
END = "<!-- sco-crates:end -->"
HEADER = "| Crate | Version | Licence (SPDX) | Upstream | Cargo checksum |"
SEPARATOR = "|---|---|---|---|---|"
ROW_ID = re.compile(r"^\|\s*`([^`]+)`\s*\|\s*`([^`]+)`\s*\|")


def is_registry(package):
    return (package.get("source") or "").startswith(("registry+", "sparse+"))


def cargo_licences():
    try:
        output = subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1", "--manifest-path", MANIFEST],
            cwd=ROOT,
        )
    except FileNotFoundError:
        raise ValueError("cargo is not on PATH; cargo metadata is required for crate licences") from None
    except subprocess.CalledProcessError as exc:
        raise ValueError(f"cargo metadata --locked failed (exit {exc.returncode})") from None
    return {
        (p["name"], p["version"]): (p.get("license"), p.get("license_file"))
        for p in json.loads(output)["packages"] if is_registry(p)
    }


def crate_table(newline):
    with (ROOT / LOCKFILE).open("rb") as lock:
        crates = sorted((p["name"], p["version"], p["checksum"])
                       for p in tomllib.load(lock)["package"] if is_registry(p))
    licences = cargo_licences()
    rows = [HEADER + newline, SEPARATOR + newline]
    expressions = set()
    for name, version, checksum in crates:
        if (name, version) not in licences:
            raise ValueError(f"{name} {version} is in {LOCKFILE} but absent from cargo metadata")
        expression, filename = licences[name, version]
        if expression:
            expressions.add(expression)
            cell = f"`{expression}`"
        elif filename:
            cell = f"see licence file `{Path(filename).name}`"
        else:
            raise ValueError(f"{name} {version} declares neither license nor license_file")
        rows.append(f"| `{name}` | `{version}` | {cell} | <https://crates.io/crates/{name}/{version}>"
                    f" | `{checksum}` |{newline}")
    return rows, len(crates), expressions


def table_span(lines):
    positions = {}
    for index, line in enumerate(lines):
        marker = line.rstrip("\r\n")
        if marker in (BEGIN, END):
            if marker in positions:
                raise ValueError(f"{INVENTORY}: duplicate marker {marker}")
            positions[marker] = index
    for marker in (BEGIN, END):
        if marker not in positions:
            raise ValueError(f"{INVENTORY}: missing marker {marker}")
    begin, end = positions[BEGIN], positions[END]
    if begin > end:
        raise ValueError(f"{INVENTORY}: {END} precedes {BEGIN}")
    return begin + 1, end, lines[begin][len(BEGIN):]


def report_drift(recorded, expected):
    print(f"{INVENTORY} differs; run python tools/sco/inventory.py --write", file=sys.stderr)
    old, new = Counter(recorded), Counter(expected)

    def crate_ids(delta):
        return Counter(f"{m[1]} {m[2]}" for row in delta.elements() if (m := ROW_ID.match(row)))

    extra, missing = crate_ids(old - new), crate_ids(new - old)
    different = missing & extra
    for label, crates in (("missing", missing - different), ("extra", extra - different),
                          ("different", different)):
        if crates:
            print(f"  {label}: {', '.join(sorted(crates))}", file=sys.stderr)
    if not (extra or missing):
        print("  table header, row order or formatting differs", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--write", action="store_true", help="update only the marked table")
    modes.add_argument("--check", action="store_true", help="check the marked table (default)")
    args = parser.parse_args()

    document = ROOT / INVENTORY
    with document.open(encoding="utf-8", newline="") as source:
        lines = source.readlines()
    start, end, newline = table_span(lines)
    expected, count, expressions = crate_table(newline)
    recorded = lines[start:end]
    stale = recorded != expected
    if stale and args.write:
        lines[start:end] = expected
        with document.open("w", encoding="utf-8", newline="") as target:
            target.writelines(lines)
    elif stale:
        report_drift(recorded, expected)
    print(f"{count} crates; {len(expressions)} distinct licence expressions: "
          f"{'; '.join(sorted(expressions)) or '(none)'}")
    return int(stale and not args.write)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        sys.exit(str(error))
