# SPDX-License-Identifier: GPL-3.0-only
"""Export the tool definitions advertised by the Python MCP server."""

import sys

sys.dont_write_bytecode = True

import argparse
import json
from pathlib import Path
import runpy


SCO_DIR = Path(__file__).resolve().parents[1]
ROOT = SCO_DIR.parents[1]
SERVER = ROOT / "tools/sco-core-mcp/server.py"
DEFINITIONS = SCO_DIR / "crates/sco-discovery/data/tool-definitions.json"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="compare the exported bytes without writing")
    args = parser.parse_args(argv)
    try:
        # Server.dispatch returns these dictionaries directly, in profile order.
        server = runpy.run_path(str(SERVER))
        definitions = {"minimal": server["TOOLS"], "extended": server["EXTENDED_TOOLS"],
                       "workflow": server["WORKFLOW_TOOLS"], "project": server["DEV_TOOLS"]}
        encoded = (json.dumps(definitions, indent=1, ensure_ascii=True) + "\n").encode("ascii")
        if args.check:
            if DEFINITIONS.read_bytes() != encoded:
                print("tool-definitions.json differs from the Python tool definitions; run export_tool_defs.py",
                      file=sys.stderr)
                return 1
            print(f"tool definitions match ({len(encoded)} bytes)")
        else:
            DEFINITIONS.write_bytes(encoded)
            print(f"exported tool definitions ({len(encoded)} bytes)")
    except (OSError, KeyError, ValueError) as error:
        print(f"export_tool_defs.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
