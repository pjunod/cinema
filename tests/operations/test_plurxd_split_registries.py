"""scripts/plurxd-split registries: reference forms, staleness and move rewrites."""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.registries import covers, moved, run, scan, summarize  # noqa: E402

SRC = "crates/" "plurxd/src/"  # split so the real registry scan skips these fixtures
BASE = "crates/" "plurxd-base/src/"
B = "plurxd_" "base"
BASE_PACKAGE = "plurxd-" "base"


class RegistriesTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name)
        files = {
            "Cargo.toml": '[workspace]\nmembers = [\n    "crates/plurx-core",\n    "crates/plurxd",\n    "crates/plurxd-base",\n]\n',
            BASE + "lib.rs": "pub mod logbuf;\n",
            BASE + "logbuf.rs": "pub fn rotate() {}\n",
            BASE + "release_metrics.rs": "pub fn render() {}\n",
            "scripts/campaign.py": "binary = artifact('plurxd', 'plurxd', 'bin')\nbuild([\"-p\", \"plurxd\", \"--bin\", \"plurxd\"])\n",
            "tests/test_metrics.py": textwrap.dedent(
                f"""\
                from pathlib import Path

                ROOT = Path(__file__).resolve().parents[1]
                CRATES: Path = ROOT / "crates"
                METRICS = ROOT / "crates" / "{BASE_PACKAGE}" / "src" / "release_metrics.rs"
                OTHER = CRATES.joinpath("{BASE_PACKAGE}", "src", "release_metrics.rs")
                DYNAMIC = fixture_root() / "crates" / "{BASE_PACKAGE}" / "src" / "ignored.rs"
                LITERAL = (
                    ROOT /
                    "{BASE}logbuf.rs"
                )
                if use_fixtures:
                    CRATES = fixture_root()
                UNKNOWN = CRATES / "{BASE_PACKAGE}" / "src" / "missing.rs"
                """
            ),
            SRC + "main.rs": "mod fixseg;\nmod http;\n",
            SRC + "fixseg.rs": '#[cfg(test)]\nmod tests {\n    #[test]\n    fn keeps_order() {}\n    const T: &str = include_str!("http/fixture.txt");\n}\n',
            SRC + "http/mod.rs": "pub fn route() {}\n",
            SRC + "http/fixture.txt": "x\n",
            "validation/points.toml": textwrap.dedent(
                f"""\
                live = "{SRC}fixseg.rs"
                glob = "{SRC}**/*.rs"
                gone = "{SRC}removed.rs"
                test = "{SRC}fixseg.rs::fixseg::tests::keeps_order"
                old_test = "{SRC}fixseg.rs::fixseg::tests::renamed_away"
                filter = "fixseg::tests::keeps"
                stale_filter = "fixseg::tests::vanished_case"
                other = "cargo test -p plurx-core fixseg::not_ours"
                brace = "{SRC}{{fixseg,gone_alt}}.rs"
                pair = "{SRC}{{fixseg,http/mod}}.rs"
                base_id = "{B}::logbuf::rotate"
                base_stale = "{B}::logbuf::vanished"
                base_path = "{BASE}logbuf.rs"
                whole = "{SRC}"
                """
            ),
            "validation/points.py": 'POINTS = "validation/points.toml"\n',
            "validation/moves.toml": (
                f'[[moves]]\nfrom = "{SRC}removed.rs"\nto = "{BASE}logbuf.rs"\n'
                f"[[moves]]\nfrom = '{SRC}old.rs'\nto = '{BASE}missing.rs'\n"
            ),
            "validation/merge-errata.toml": f'reason = "fixed in {SRC}removed.rs"\n',
            "docs/NOTES.md": f"See `{SRC}also_removed.rs`.\n",
            "Makefile": "test:\n\tcargo test -p plurxd --bin plurxd\n",
        }
        for rel, body in files.items():
            p = self.repo / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(body)
        env = dict(os.environ, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@e", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@e")
        for cmd in (["init", "-q"], ["add", "-A"], ["commit", "-q", "-m", "base"]):
            subprocess.run(["git", *cmd], cwd=self.repo, env=env, check=True)
        self.refs, _ = scan(self.repo)

    def stale(self):
        return {(r[0], r[4]) for r in self.refs if not r[5]}

    def test_staleness_by_form(self):
        stale = self.stale()
        self.assertIn(("validation/points.toml", SRC + "removed.rs"), stale)
        self.assertIn(("validation/points.toml", SRC + "fixseg.rs::fixseg::tests::renamed_away"), stale)
        self.assertIn(("validation/points.toml", "fixseg::tests::vanished_case"), stale)
        live = {(r[0], r[4]) for r in self.refs if r[5]}
        self.assertIn(("validation/points.toml", SRC + "fixseg.rs"), live)
        self.assertIn(("validation/points.toml", SRC + "**/*.rs"), live)
        self.assertIn(("validation/points.toml", SRC + "fixseg.rs::fixseg::tests::keeps_order"), live)
        self.assertIn(("validation/points.toml", "fixseg::tests::keeps"), live)  # a filter prefix
        self.assertNotIn("fixseg::not_ours", {r[4] for r in self.refs})  # another crate's module

    def test_classes_kinds_and_readers(self):
        kinds = {(r[0], r[3]) for r in self.refs}
        self.assertIn((SRC + "fixseg.rs", "include"), kinds)
        self.assertIn(("Makefile", "binary-id"), kinds)
        data = summarize(self.refs, self.repo)
        files = data["registry_files"]
        self.assertEqual(files["validation/merge-errata.toml"]["class"], "historical")
        self.assertEqual(files["docs/NOTES.md"]["class"], "docs")
        self.assertEqual(files["validation/points.toml"]["class"], "registry")
        self.assertEqual(files["validation/points.toml"]["readers"], ["validation/points.py"])

    def test_moved_rewrites_paths_test_ids_and_module_ids(self):
        rows = moved(self.refs, [(SRC + "fixseg.rs", BASE + "fixseg.rs"), ("fixseg", B + "::fixseg")])
        got = {(r[0], r[4], r[5]) for r in rows}
        self.assertIn(("validation/points.toml", SRC + "fixseg.rs", BASE + "fixseg.rs"), got)
        self.assertIn(
            (
                "validation/points.toml",
                SRC + "fixseg.rs::fixseg::tests::keeps_order",
                BASE + "fixseg.rs::fixseg::tests::keeps_order",
            ),
            got,
        )
        self.assertIn(("validation/points.toml", "fixseg::tests::keeps", B + "::fixseg::tests::keeps"), got)
        self.assertFalse(any(r[0] == "validation/merge-errata.toml" for r in rows))  # history is not rewritten


    def test_move_origins_are_historical_but_destinations_must_stay_live(self):
        rel = "validation/moves.toml"
        refs = [r for r in self.refs if r[0] == rel]
        self.assertEqual(
            [(r[3], r[4]) for r in refs],
            [
                ("move-origin", SRC + "removed.rs"),
                ("path", BASE + "logbuf.rs"),
                ("move-origin", SRC + "old.rs"),
                ("path", BASE + "missing.rs"),
            ],
        )
        pairs = [(SRC + "removed.rs", BASE + "other.rs"), (BASE + "logbuf.rs", SRC + "logbuf.rs")]
        self.assertEqual([r[4] for r in moved(refs, pairs)], [BASE + "logbuf.rs"])
        args = argparse.Namespace(repo=str(self.repo), moved=None, out=None, check=True, baseline=None)
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run(args), 1)
        lines = [line for line in out.getvalue().splitlines() if rel in line]
        self.assertEqual(lines, [f"stale: {rel}:6 (path) {BASE}missing.rs"])

        baseline = self.repo / "baseline.json"
        baseline.write_text(json.dumps(summarize(self.refs, self.repo, with_readers=False)))
        args.baseline = str(baseline)
        table = self.repo / rel
        table.write_text(table.read_text().replace(BASE + "logbuf.rs", SRC + "old.rs"))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run(args), 1)
        self.assertIn(f"stale: {rel}:3 (path) {SRC}old.rs", out.getvalue())

    def test_patterns_every_brace_alternative_must_match(self):
        stale, live = self.stale(), {(r[0], r[4]) for r in self.refs if r[5]}
        self.assertIn(("validation/points.toml", SRC + "{fixseg,gone_alt}.rs"), stale)
        self.assertIn(("validation/points.toml", SRC + "{fixseg,http/mod}.rs"), live)

    def test_moved_reports_patterns_that_cover_the_path(self):
        rows = moved(self.refs, [(SRC + "fixseg.rs", BASE + "fixseg.rs")])
        got = {(r[4], r[5]) for r in rows if r[0] == "validation/points.toml"}
        for tok in (SRC + "**/*.rs", SRC + "{fixseg,gone_alt}.rs", SRC + "{fixseg,http/mod}.rs"):
            self.assertIn((tok, f"pattern covers {SRC}fixseg.rs: make it cover {BASE}fixseg.rs too, or split the entry"), got)
        self.assertTrue(covers(SRC + "http", SRC + "http/mod.rs"))
        self.assertFalse(covers(SRC + "{a,b}.rs", SRC + "c.rs"))
        self.assertFalse(covers(SRC + "*.rs", SRC + "http/mod.rs"))

    def test_moved_leaves_the_whole_src_tree_out(self):
        rows = moved(self.refs, [(SRC + "fixseg.rs", BASE + "fixseg.rs")])
        self.assertFalse(any(r[4] == SRC for r in rows))
        self.assertEqual(moved.whole_src, 1)

    def test_baseline_keys_each_dead_alternative(self):
        refs, idx = scan(self.repo)
        baseline = self.repo.parent / (self.repo.name + "-baseline.json")
        self.addCleanup(lambda: baseline.unlink(missing_ok=True))
        baseline.write_text(json.dumps(summarize(refs, self.repo, with_readers=False, idx=idx)))
        args = argparse.Namespace(repo=str(self.repo), moved=None, out=None, check=True, baseline=str(baseline))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run(args), 0, out.getvalue())
        # a second alternative of the already-stale pattern dies: that is new
        (self.repo / (SRC + "fixseg.rs")).unlink()
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run(args), 1, out.getvalue())
        line = next(x for x in out.getvalue().splitlines() if "gone_alt" in x)
        self.assertTrue(line.endswith("[matches nothing: " + SRC + "fixseg.rs]"), out.getvalue())

    def test_computed_paths_follow_the_same_move_and_staleness_checks(self):
        rel = "tests/test_metrics.py"
        old, new = BASE + "release_metrics.rs", SRC + "release_metrics.rs"
        found = sorted((r[1], r[3], r[4], r[5]) for r in self.refs if r[0] == rel)
        self.assertEqual(found, [
            (5, "path", old, True),
            (6, "path", old, True),
            (10, "path", BASE + "logbuf.rs", True),
        ])
        self.assertEqual(
            [(r[1], r[5]) for r in moved(self.refs, [(old, new)]) if r[0] == rel],
            [(5, new), (6, new)],
        )
        refs, idx = scan(self.repo)
        baseline = self.repo / "baseline.json"
        baseline.write_text(json.dumps(summarize(refs, self.repo, with_readers=False, idx=idx)))
        (self.repo / old).rename(self.repo / new)
        args = argparse.Namespace(repo=str(self.repo), moved=None, out=None, check=True, baseline=str(baseline))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run(args), 1, out.getvalue())
        self.assertIn(f"stale: {rel}:5 (path) {old}", out.getvalue())
        self.assertIn(f"stale: {rel}:6 (path) {old}", out.getvalue())
        script = self.repo / rel
        script.write_text(script.read_text().replace(f'"{BASE_PACKAGE}"', '"plurxd"'))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run(args), 0, out.getvalue())

    def test_binary_ids_in_split_forms(self):
        found = {r[4] for r in self.refs if r[0] == "scripts/campaign.py" and r[3] == "binary-id"}
        self.assertEqual(found, {"'plurxd', 'bin'", '"--bin", "plurxd"'})

    def test_every_plurxd_crate_is_a_root(self):
        stale, live = self.stale(), {(r[0], r[4]) for r in self.refs if r[5]}
        self.assertIn(("validation/points.toml", B + "::logbuf::rotate"), live)
        self.assertIn(("validation/points.toml", B + "::logbuf::vanished"), stale)
        self.assertIn(("validation/points.toml", BASE + "logbuf.rs"), live)


if __name__ == "__main__":
    unittest.main()
