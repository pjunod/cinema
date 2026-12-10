"""Argument parsing for scripts/plurxd-split."""

from __future__ import annotations

import argparse
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / "crates" / "plurxd" / "src"


def main(argv=None) -> int:
    p = argparse.ArgumentParser(prog="plurxd-split", description=__doc__)
    sub = p.add_subparsers(dest="command", required=True)

    c = sub.add_parser("census", help="edge-level module census, SCCs, http/AppState importers")
    c.add_argument("--src", default=str(SRC), help="crate src directory (default: plurxd)")
    c.add_argument("--depth", type=int, default=1, help="module segments per node (default 1)")
    c.add_argument("--out", help="write census.json, census.md and edges.tsv here")
    c.add_argument("--compare", help="a baseline census.json: print (and write) the delta")
    c.add_argument("--item-limit", type=int, default=0, help="cap item rows per edge in census.md (0: all)")

    m = sub.add_parser("move-proof", help="prove a commit (or each commit of base..head) only moves code")
    m.add_argument("target", help="a commit, or base..head")

    t = sub.add_parser("test-count", help="static #[test] / #[tokio::test] count per crate and target")
    t.add_argument("--repo", default=str(REPO))
    t.add_argument("--json", action="store_true", help="print JSON instead of a table")
    t.add_argument("--out", help="also write the JSON here")
    t.add_argument("--compare", help="a baseline JSON: print the delta, exit 1 if the workspace total dropped")

    args = p.parse_args(argv)
    if args.command == "census":
        from . import census

        return census.run(args)
    if args.command == "move-proof":
        from . import move_proof

        return move_proof.run(args)
    if args.command == "test-count":
        from . import test_count

        return test_count.run(args)
    p.error(f"unknown command {args.command}")
    return 2
