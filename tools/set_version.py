#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Start a new SDK development line without publishing anything."""
import argparse
import sys

sys.dont_write_bytecode = True

from release_docs import Refusal, transactional_bump


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", metavar="X.Y.Z")
    parser.add_argument("--game-pack", metavar="A.B.C")
    parser.add_argument("--game-build", metavar="BUILD")
    args = parser.parse_args(argv)
    try:
        values, stale, regions = transactional_bump(args.version, args.game_pack, args.game_build)
    except Refusal as exc:
        print(f"refused: {exc}", file=sys.stderr)
        return 1
    print(f"SDK {values['sdk_version']}, development {values['sdk_version']}-dev.1, "
          f"candidate designation {values['download_tag']}")
    print(f"Rendered {regions} release region(s); {len(stale)} file(s) updated")
    return 0


if __name__ == "__main__":
    sys.exit(main())
