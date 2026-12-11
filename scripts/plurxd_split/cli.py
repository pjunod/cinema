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

    r = sub.add_parser("registries", help="path-keyed references to plurxd source; stale ones; what a move must rewrite")
    r.add_argument("--repo", default=str(REPO))
    r.add_argument("--out", help="write registries.json and registries.md here")
    r.add_argument("--check", action="store_true", help="exit 1 on a stale registry/tooling/rust reference")
    r.add_argument("--baseline", help="registries.json whose stale references --check ignores")
    r.add_argument("--moved", action="append", metavar="OLD=NEW", help="list references a move must rewrite (repeatable)")

    k = sub.add_parser(
        "cargo-test-check",
        help="warn (exit 1) when a single-process cargo test would run native Source tests",
    )
    k.add_argument("--repo", default=str(REPO))
    k.add_argument("--command", dest="command_string", help="the shell command, as one string")
    k.add_argument("command_args", nargs=argparse.REMAINDER, metavar="-- COMMAND", help="or the command's words, after --")

    s = sub.add_parser("test-support", help="cfg(test) helpers used across subsystems")
    s.add_argument("--src", default=str(SRC))
    s.add_argument("--out", help="write test-support.json and test-support.md here")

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
    if args.command == "registries":
        from . import registries

        return registries.run(args)
    if args.command == "cargo-test-check":
        from . import cargo_test_check

        if args.command_args and args.command_args[0] == "--":
            args.command_args = args.command_args[1:]
        args.command = args.command_args
        return cargo_test_check.run(args)
    if args.command == "test-support":
        from . import test_support

        return test_support.run(args)
    p.error(f"unknown command {args.command}")
    return 2
