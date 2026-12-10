"""scripts/plurxd-split move-proof: each verdict on a real git history.

Every case commits a change to a scratch repository and checks the verdict,
because the proof is only worth attaching if an edit can never pass as a move:
a changed literal, a reordered statement or a deleted line must each fail.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.move_proof import check_commit  # noqa: E402

A_RS = """\
use std::fmt;

pub fn keep() -> u32 {
    1
}

fn moving(x: u32) -> u32 {
    let a = x + 1;
    let b = a * 2;
    b
}

pub const LIMIT: u32 = 7;
"""


class MoveProofTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.repo = Path(self.tmp.name)
        env = dict(os.environ, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@e", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@e")
        self.env = env
        self.git("init", "-q")
        self.write("crates/plurxd/src/main.rs", "mod a;\nmod b;\n")
        self.write("crates/plurxd/src/a.rs", A_RS)
        self.write("crates/plurxd/src/b.rs", "pub fn other() {}\n")
        self.write("validation/points.toml", 'path = "crates/plurxd/src/a.rs"\n')
        self.commit("base")

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True, capture_output=True, text=True).stdout

    def write(self, rel, text):
        p = self.repo / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(textwrap.dedent(text))

    def commit(self, msg):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", msg)
        return self.git("rev-parse", "HEAD").strip()

    def check(self):
        cwd = os.getcwd()
        os.chdir(self.repo)
        try:
            return check_commit("HEAD")
        finally:
            os.chdir(cwd)

    def move_fn(self, body_lines):
        a = A_RS.replace(
            "fn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n\n", ""
        )
        self.write("crates/plurxd/src/a.rs", "use crate::b::moving;\n" + a)
        self.write("crates/plurxd/src/b.rs", "pub fn other() {}\n\nfn moving(x: u32) -> u32 {\n" + body_lines + "}\n")

    def test_function_moved_with_a_use_shim_is_move_only(self):
        self.move_fn("    let a = x + 1;\n    let b = a * 2;\n    b\n")
        self.commit("move")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())
        self.assertEqual(v.counts["moved"], 5)
        self.assertEqual(v.counts["wiring"], 1)

    def test_reindented_move_into_an_inline_module_is_move_only(self):
        a = A_RS.replace("fn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n\n", "")
        self.write("crates/plurxd/src/a.rs", a)
        self.write(
            "crates/plurxd/src/b.rs",
            "pub fn other() {}\n\nmod inner {\n    fn moving(x: u32) -> u32 {\n        let a = x + 1;\n"
            "        let b = a * 2;\n        b\n    }\n}\n",
        )
        self.commit("move into mod")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())

    def test_opening_visibility_is_mechanical(self):
        self.move_fn("    let a = x + 1;\n    let b = a * 2;\n    b\n")
        b = (self.repo / "crates/plurxd/src/b.rs").read_text().replace("fn moving", "pub(crate) fn moving")
        self.write("crates/plurxd/src/b.rs", b)
        self.commit("move + open")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+MECHANICAL", v.report())
        self.assertEqual(v.counts["mechanical"], 1)

    def test_reordered_statements_are_flagged(self):
        self.move_fn("    let b = a * 2;\n    let a = x + 1;\n    b\n")
        self.commit("move + reorder")
        v = self.check()
        self.assertNotIn(v.verdict, ("MOVE-ONLY", "MOVE+MECHANICAL"), v.report())

    def test_changed_literal_is_an_edit(self):
        self.move_fn("    let a = x + 2;\n    let b = a * 2;\n    b\n")
        self.commit("move + edit")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())
        self.assertTrue(any("x + 2" in e for e in v.edits))

    def test_deleted_line_is_an_edit(self):
        self.write("crates/plurxd/src/a.rs", A_RS.replace("pub const LIMIT: u32 = 7;\n", ""))
        self.commit("delete")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())

    def test_file_rename_with_registry_update_is_move_only(self):
        self.git("mv", "crates/plurxd/src/a.rs", "crates/plurxd/src/a_mod.rs")
        self.write("crates/plurxd/src/main.rs", '#[path = "a_mod.rs"]\nmod a;\nmod b;\n')
        self.write("validation/points.toml", 'path = "crates/plurxd/src/a_mod.rs"\n')
        self.commit("rename")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())
        self.assertEqual(v.counts["renames"], 1)
        self.assertEqual(v.counts["path_rewrite"], 1)

    def test_unrelated_registry_edit_is_an_edit(self):
        self.write("validation/points.toml", 'path = "crates/plurxd/src/a.rs"\nweight = 3\n')
        self.commit("registry edit")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())


if __name__ == "__main__":
    unittest.main()
