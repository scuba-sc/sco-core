# SPDX-License-Identifier: GPL-3.0-only
"""Independently check sco setup, its backups, doctor, and all four configured MCP commands."""

import argparse
from dataclasses import dataclass
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

sys.dont_write_bytecode = True
from run import Failure as RpcFailure, list_server, server_env, tool_names, unique_object


ROOT = Path(__file__).resolve().parents[3]
SCO_DIR = ROOT / "tools/sco"
RECEIPT = SCO_DIR / "target/setup-check/receipt.json"
DEFS = SCO_DIR / "crates/sco-discovery/data/tool-definitions.json"
BINARY_NAME = "sco.exe" if os.name == "nt" else "sco"
BINARY = SCO_DIR / "target/release" / BINARY_NAME
MISSING = object()


class CheckFailure(Exception):
    """Only constant, public labels, status codes and counts belong in diagnostics."""


def require(condition, message):
    if not condition:
        raise CheckFailure(message)


class Repeated(list):
    """Occurrences of one JSON key, distinguishable from a JSON array."""


def config_object(pairs):
    obj = {}
    for key, value in pairs:
        if key not in obj:
            obj[key] = value
        else:
            if not isinstance(obj[key], Repeated):
                obj[key] = Repeated([obj[key]])
            obj[key].append(value)
    return obj


def without_jsonc(text):
    """Blank the comments and trailing commas that sco setup accepts in JSON files, leaving strings alone."""
    out = []
    significant = []  # Positions in out that hold something other than white space.
    i = 0
    while i < len(text):
        ch = text[i]
        if ch == '"':
            end = i + 1
            while end < len(text) and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            significant.append(len(out))
            out.append(text[i:end + 1])
            i = end + 1
        elif text.startswith("//", i):
            while i < len(text) and text[i] not in "\r\n":
                i += 1
            out.append(" ")
        elif text.startswith("/*", i):
            i = text.index("*/", i + 2) + 2  # ValueError when the comment never ends.
            out.append(" ")
        else:
            if (ch in "}]" and len(significant) > 1 and out[significant[-1]] == ","
                    and out[significant[-2]][-1] not in "[{,:"):
                out[significant.pop()] = " "
            if ch not in " \t\r\n":
                significant.append(len(out))
            out.append(ch)
            i += 1
    return "".join(out)


@dataclass(frozen=True)
class Config:
    label: str
    path: str
    group: str

    def parse(self, raw):
        try:
            if self.path.endswith(".toml"):
                doc = tomllib.loads(raw.decode("utf-8"))
            else:
                # sco setup reads these files as JSON with comments and trailing commas.
                text = raw.decode(json.detect_encoding(raw), "surrogatepass")
                doc = json.loads(without_jsonc(text), object_pairs_hook=config_object)
        except (ValueError, RecursionError):
            raise CheckFailure("configuration or backup cannot be parsed unambiguously") from None
        require(isinstance(doc, dict), "configuration or backup is not a document of keys")
        return doc

    def backup_order(self, name):
        pattern = re.escape(Path(self.path).name) + r"\.bak-sco-([0-9]{8}T[0-9]{6}Z)(?:\.([1-9][0-9]*))?"
        match = re.fullmatch(pattern, name)
        return (match[1], int(match[2] or 0)) if match else None

    def command(self, doc, binary):
        group = doc.get(self.group)
        if isinstance(group, Repeated):
            if any(isinstance(g, dict) and "sco-core" in g for g in group[:-1]):
                return None
            group = group[-1]  # The effective root object in a normal JSON load.
        if not isinstance(group, dict) or (self.label == "Claude Code" and project_entry(doc)):
            return None
        entry = group.get("sco-core")
        if not isinstance(entry, dict):
            return None
        if self.group == "mcp":
            argv = entry.get("command")
            if type(argv) is not list or len(argv) != 2 or argv[1] != "mcp" or entry != {"type": "local", "command": argv}:
                return None
        else:
            command = entry.get("command")
            shape = {"command": command, "args": ["mcp"]}
            if self.group == "mcpServers":
                shape.update(type="stdio", env={})
            if entry != shape:
                return None
            argv = [command, *entry["args"]]
        if not isinstance(argv[0], str) or os.path.normcase(argv[0]) != os.path.normcase(str(binary)):
            return None
        return argv


CONFIGS = (Config("Claude Code", ".claude.json", "mcpServers"),
           Config("Codex", ".codex/config.toml", "mcp_servers"),
           Config("OpenCode", ".config/opencode/opencode.json", "mcp"),
           Config("OMP", ".omp/agent/mcp.json", "mcpServers"))


def objects(value):
    for item in (value if isinstance(value, Repeated) else (value,)):
        if isinstance(item, dict):
            yield item


def project_entry(doc):
    return any("sco-core" in servers for projects in objects(doc.get("projects"))
               for value in projects.values() for project in objects(value)
               for servers in objects(project.get("mcpServers")))


def same(a, b):
    # TOML distinguishes booleans, integers and floats; NaN is also a legal TOML value.
    if type(a) is not type(b):
        return False
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(same(value, b[k]) for k, value in a.items())
    if isinstance(a, list):
        return len(a) == len(b) and all(same(x, y) for x, y in zip(a, b))
    return (isinstance(a, float) and math.isnan(a) and math.isnan(b)) or a == b


def without_entry(group):
    # Introducing an otherwise empty MCP table is part of adding its first entry.
    if group is MISSING:
        return {}
    if isinstance(group, Repeated):
        return Repeated(without_entry(item) for item in group)
    if isinstance(group, dict) and "sco-core" in group:
        return {k: v for k, v in group.items() if k != "sco-core"}
    return group


def unrelated_count(config, before, after):
    count = 0
    for key in before.keys() | after.keys():
        a, b = before.get(key, MISSING), after.get(key, MISSING)
        if key == config.group:
            a, b = without_entry(a), without_entry(b)
        count += not same(a, b)
    return count


@dataclass
class Snapshot:
    raw: bytes
    document: dict
    backups: set

    @classmethod
    def read(cls, home, config):
        path = home / config.path
        raw = path.read_bytes()
        return cls(raw, config.parse(raw), {p.name for p in path.parent.glob(path.name + ".bak-sco-*")})


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def load_receipts():
    try:
        raw = RECEIPT.read_bytes()
    except FileNotFoundError:
        return []
    try:
        doc = json.loads(raw, object_pairs_hook=unique_object)
    except (ValueError, RecursionError):
        raise CheckFailure("invalid setup-check receipt") from None
    require(isinstance(doc, dict) and set(doc) == {"files"} and isinstance(doc["files"], list), "invalid setup-check receipt")
    configs = {c.label: c for c in CONFIGS}
    for row in doc["files"]:
        require(isinstance(row, dict) and set(row) == {"label", "backup", "before_sha256", "after_sha256", "other_top_level_changes"}
                and isinstance(row["label"], str) and row["label"] in configs and isinstance(row["backup"], str)
                and configs[row["label"]].backup_order(row["backup"]) is not None
                and all(isinstance(row[k], str) and re.fullmatch(r"[0-9a-f]{64}", row[k]) for k in ("before_sha256", "after_sha256"))
                and row["before_sha256"] != row["after_sha256"] and type(row["other_top_level_changes"]) is int
                and row["other_top_level_changes"] == 0, "invalid setup-check receipt record")
    return doc["files"]


def save_receipts(rows):
    RECEIPT.parent.mkdir(parents=True, exist_ok=True)
    name = None
    try:
        with tempfile.NamedTemporaryFile(dir=RECEIPT.parent, delete=False) as stream:
            name = stream.name
            stream.write((json.dumps({"files": rows}, indent=2) + "\n").encode("ascii"))
        os.replace(name, RECEIPT)
    finally:
        if name is not None:
            Path(name).unlink(missing_ok=True)


def audit_first(home, config, binary, before, after, receipts):
    require(config.command(after.document, binary) is not None, "entry count, location, shape or command is incorrect")
    path = home / config.path
    if before.raw != after.raw:
        n = unrelated_count(config, before.document, after.document)
        require(n == 0, f"{n} unrelated top-level keys changed")
        require(config.command(before.document, binary) is None, "setup rewrote an already-current file")
        fresh = after.backups - before.backups
        require(before.backups <= after.backups and len(fresh) == 1, "expected one new backup and no removed backups")
        backup = fresh.pop()
        require(config.backup_order(backup) is not None, "new backup has the wrong name format")
        require((path.parent / backup).read_bytes() == before.raw, "new backup does not contain the original bytes")
        receipt = {"label": config.label, "backup": backup, "before_sha256": sha(before.raw),
                   "after_sha256": sha(after.raw), "other_top_level_changes": 0}
        return "updated; original bytes backed up; 0 unrelated top-level keys changed", receipt
    require(before.backups == after.backups, "setup changed the backups of an already-current file")
    ranked = ((order, name) for name in after.backups if (order := config.backup_order(name)) is not None)
    backup = max(ranked, default=(None, None))[1]
    require(backup is not None, "already current but no timestamped backup exists")
    raw = (path.parent / backup).read_bytes()
    n = unrelated_count(config, config.parse(raw), after.document)
    if n:
        digest = sha(raw)
        require(any(row["label"] == config.label and row["backup"] == backup and row["before_sha256"] == digest
                    for row in receipts), f"{n} unrelated top-level keys differ from the newest backup; no matching receipt")
        return f"already current; {n} unrelated top-level keys differ; earlier changing-run receipt matches the backup hash", None
    return "already current; newest backup compared; 0 unrelated top-level keys changed", None


def invoke(binary, action, home):
    # Even a failing or nonconforming program may print private configuration to either stream.
    try:
        proc = subprocess.run([binary, action, "--home", home], cwd=home, env=server_env(), stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
    except subprocess.TimeoutExpired:
        raise CheckFailure(f"{action} timed out") from None
    except OSError:
        raise CheckFailure(f"could not launch {action}") from None
    require(proc.returncode == 0, f"{action} exited {proc.returncode}")


def check(args):
    sco, home = args.sco.expanduser().resolve(), args.home.expanduser().resolve()
    binary = home / ".local/bin" / BINARY_NAME
    with DEFS.open(encoding="utf-8") as stream:
        definitions = json.load(stream)
    names = [t["name"] for group in ("minimal", "extended", "workflow") for t in definitions[group]]
    receipts = load_receipts()
    before = {}
    for config in CONFIGS:
        try:
            before[config] = Snapshot.read(home, config)
        except (OSError, CheckFailure, RecursionError):
            raise CheckFailure(f"{config.label}: could not read and parse original configuration") from None
    invoke(sco, "setup", home)
    print("PASS first setup: exit 0")
    first = {}
    new_receipts = []
    failed = False
    for config in CONFIGS:
        try:
            first[config] = Snapshot.read(home, config)
            detail, row = audit_first(home, config, binary, before[config], first[config], receipts)
            print(f"PASS {config.label}: {detail}")
            if row is not None and row not in receipts:
                new_receipts.append(row)
        except CheckFailure as error:
            print(f"FAIL {config.label}: {error}")
            failed = True
        except (OSError, RecursionError):
            print(f"FAIL {config.label}: could not read or compare configuration and backup")
            failed = True
    if new_receipts:
        save_receipts(receipts + new_receipts)
    require(not failed, "first setup did not establish all four configurations")
    invoke(sco, "setup", home)
    for config in CONFIGS:
        snapshot = Snapshot.read(home, config)
        require(snapshot.raw == first[config].raw and snapshot.backups == first[config].backups,
                f"{config.label}: second setup changed file bytes or the backup list")
    print("PASS second setup: all four files and backup lists unchanged")
    invoke(sco, "doctor", home)
    print("PASS doctor: exit 0")
    for config in CONFIGS:
        # Launch the stored argv, not the checker executable or a reconstructed default.
        argv = config.command(first[config].document, binary)
        try:
            actual = tool_names(list_server(argv, home))
        except (RpcFailure, OSError, ValueError, subprocess.SubprocessError, RecursionError):
            raise CheckFailure(f"{config.label}: configured MCP command failed initialization or listing") from None
        require(actual == names, f"{config.label}: configured MCP tool names or order do not match")
        print(f"PASS {config.label}: configured command listed {len(names)} tools in order")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sco", type=Path, default=BINARY, help="sco executable (default: the workspace release binary)")
    parser.add_argument("--home", type=Path, default=Path.home(), help="agent configuration home (default: your home)")
    args = parser.parse_args(argv)
    try:
        check(args)
    except CheckFailure as error:
        print(f"FAIL setup check: {error}")
        return 1
    except (OSError, ValueError, KeyError, TypeError, RecursionError, subprocess.SubprocessError):
        # Parser and OS exceptions can include paths, input keys or entire private lines.
        print("FAIL setup check: could not read, compare or write the required evidence")
        return 1
    print("PASS setup check: four registrations verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
