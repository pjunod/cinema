"""scripts/plurxd-split move-proof: each verdict on a real git history.

Every case commits a change to a scratch repository and checks the verdict,
because the proof is only worth attaching if an edit can never pass as a move:
a changed literal, a reordered statement or a deleted line must each fail.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.move_proof import check_commit, run  # noqa: E402

# split so the registry scan does not read these fixture paths as real references
P = "crates/" "plurxd/src/"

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
        self.write(P + "main.rs", "mod a;\nmod b;\n")
        self.write(P + "a.rs", A_RS)
        self.write(P + "b.rs", "pub fn other() {}\n")
        self.write("validation/points.toml", f'path = "{P}a.rs"\n')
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
        self.write(P + "a.rs", "use crate::b::moving;\n" + a)
        self.write(P + "b.rs", "pub fn other() {}\n\nfn moving(x: u32) -> u32 {\n" + body_lines + "}\n")

    def test_function_moved_with_a_use_shim_is_move_only(self):
        self.move_fn("    let a = x + 1;\n    let b = a * 2;\n    b\n")
        self.commit("move")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())
        self.assertEqual(v.counts["moved"], 5)
        self.assertEqual(v.counts["wiring"], 1)

    def test_wrapping_moved_code_in_a_new_inline_module_is_reviewed(self):
        a = A_RS.replace("fn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n\n", "")
        self.write(P + "a.rs", a)
        self.write(
            P + "b.rs",
            "pub fn other() {}\n\nmod inner {\n    fn moving(x: u32) -> u32 {\n        let a = x + 1;\n"
            "        let b = a * 2;\n        b\n    }\n}\n",
        )
        self.commit("move into mod")
        v = self.check()
        # the fn moves whole, but `mod inner { … }` names no file the commit adds
        self.assertEqual(v.verdict, "MOVE+WIRING", v.report())

    def test_opening_visibility_is_mechanical(self):
        self.move_fn("    let a = x + 1;\n    let b = a * 2;\n    b\n")
        b = (self.repo / (P + "b.rs")).read_text().replace("fn moving", "pub(crate) fn moving")
        self.write(P + "b.rs", b)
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
        self.write(P + "a.rs", A_RS.replace("pub const LIMIT: u32 = 7;\n", ""))
        self.commit("delete")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())

    def test_file_rename_with_registry_update_is_move_only(self):
        self.git("mv", P + "a.rs", P + "a_mod.rs")
        self.write(P + "main.rs", '#[path = "a_mod.rs"]\nmod a;\nmod b;\n')
        self.write("validation/points.toml", f'path = "{P}a_mod.rs"\n')
        self.commit("rename")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())
        self.assertEqual(v.counts["renames"], 1)
        self.assertEqual(v.counts["path_rewrite"], 1)

    def test_unrelated_registry_edit_is_an_edit(self):
        self.write("validation/points.toml", f'path = "{P}a.rs"\nweight = 3\n')
        self.commit("registry edit")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())

    # -- moves that must stay MOVE-ONLY

    def test_inline_test_module_extracted_to_a_file_is_move_only(self):
        self.write(
            P + "b.rs",
            "pub fn other() {}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n"
            "    #[test]\n    fn t() {\n        other();\n    }\n}\n",
        )
        self.commit("inline tests")
        self.write(P + "b.rs", "pub fn other() {}\n\n#[cfg(test)]\nmod tests;\n")
        self.write(P + "b/tests.rs", "use super::*;\n\n#[test]\nfn t() {\n    other();\n}\n")
        self.commit("extract tests")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())

    def test_function_moved_to_a_new_mounted_file_is_move_only(self):
        a = A_RS.replace("fn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n\n", "")
        self.write(P + "a.rs", a)
        self.write(P + "main.rs", "mod a;\nmod b;\nmod c;\n")
        self.write(
            P + "c.rs", "use std::fmt;\n\nfn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n"
        )
        self.commit("new file")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())

    def test_items_reordered_at_module_level_are_move_only(self):
        a = A_RS.replace("pub const LIMIT: u32 = 7;\n", "")
        self.write(P + "a.rs", a.replace("use std::fmt;\n", "use std::fmt;\n\npub const LIMIT: u32 = 7;\n"))
        self.commit("reorder items")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())

    # -- finding 1: a reorder inside a body is never MOVE-ONLY

    def reordered(self, before, after):
        self.write(P + "b.rs", before)
        self.commit("before")
        self.write(P + "b.rs", after)
        self.commit("after")
        v = self.check()
        self.assertNotIn(v.verdict, ("MOVE-ONLY", "MOVE+MECHANICAL"), v.report())
        return v

    def test_swapped_statements_are_partial(self):
        v = self.reordered("fn f() {\n    lock_a();\n    lock_b();\n}\n", "fn f() {\n    lock_b();\n    lock_a();\n}\n")
        self.assertEqual(v.verdict, "MOVE+PARTIAL", v.report())

    def test_swapped_match_arms_are_partial(self):
        before = "fn f(x: u8, g: bool) -> u8 {\n    match x {\n        0 if g => 1,\n        _ => 2,\n    }\n}\n"
        after = "fn f(x: u8, g: bool) -> u8 {\n    match x {\n        _ => 2,\n        0 if g => 1,\n    }\n}\n"
        self.reordered(before, after)

    def test_swapped_enum_variants_are_partial(self):
        before = "#[derive(PartialOrd, Ord, PartialEq, Eq)]\nenum E {\n    Low,\n    High,\n}\n"
        after = "#[derive(PartialOrd, Ord, PartialEq, Eq)]\nenum E {\n    High,\n    Low,\n}\n"
        self.reordered(before, after)

    def test_swapped_returns_are_partial(self):
        body = "fn f(a: bool) -> bool {\n    if a {\n        return %s;\n    }\n    if !a {\n        return %s;\n    }\n    true\n}\n"
        self.reordered(body % ("true", "false"), body % ("false", "true"))

    def test_attribute_moved_to_the_next_fn_is_partial(self):
        self.reordered("#[cfg(unix)]\nfn a() {}\n\nfn b() {}\n", "fn a() {}\n\n#[cfg(unix)]\nfn b() {}\n")

    # -- finding 2: wiring the commit does not prove

    def wiring(self, main=None, a=None, files=None):
        if main is not None:
            self.write(P + "main.rs", main)
        if a is not None:
            self.write(P + "a.rs", a)
        for rel, text in (files or {}).items():
            self.write(rel, text)
        self.commit("wiring")
        v = self.check()
        self.assertNotEqual(v.verdict, "MOVE-ONLY", v.report())
        return v

    def test_cfg_added_above_an_existing_mod_is_unproven(self):
        self.wiring(main="mod a;\n#[cfg(test)]\nmod b;\n")

    def test_cfg_added_to_an_inline_mod_is_unproven(self):
        self.write(P + "b.rs", "mod inner {\n    pub fn x() {}\n}\n")
        self.commit("inline")
        self.wiring(files={P + "b.rs": '#[cfg(feature = "never")]\nmod inner {\n    pub fn x() {}\n}\n'})

    def test_existing_fn_wrapped_in_a_dead_mod_is_unproven(self):
        self.wiring(files={P + "b.rs": "#[cfg(any())]\nmod dead {\n    pub fn other() {}\n}\n"})

    def test_path_added_to_an_existing_mod_is_unproven(self):
        self.write(P + "c.rs", "pub fn other() {}\n")
        self.commit("c")
        self.wiring(main='mod a;\n#[path = "c.rs"]\nmod b;\n')

    def test_use_retargeted_without_a_move_is_unproven(self):
        self.write(P + "b.rs", "pub fn resolve() {}\n")
        self.write(P + "c.rs", "pub fn resolve() {}\n")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod c;\n")
        self.write(P + "a.rs", "use crate::b::resolve;\n" + A_RS)
        self.commit("two resolves")
        self.wiring(a="use crate::c::resolve;\n" + A_RS)

    def test_deleted_mod_orphaning_its_file_is_unproven(self):
        self.wiring(main="mod a;\n")

    def test_item_on_a_use_line_is_an_edit(self):
        v = self.wiring(a=A_RS.replace("use std::fmt;\n", "use std::fmt; static EVIL: u32 = 1;\n"))
        self.assertEqual(v.verdict, "EDIT", v.report())

    def test_renamed_module_file_nobody_mounts_is_unproven(self):
        self.git("mv", P + "b.rs", P + "elsewhere.rs")
        self.wiring(main="mod a;\n")

    # -- finding 3: whitespace counts outside Rust

    def test_python_dedent_is_an_edit(self):
        self.write("tool.py", "def f(x):\n    if x:\n        g()\n    h()\n")
        self.commit("py")
        self.write("tool.py", "def f(x):\n    if x:\n        g()\n        h()\n")
        self.commit("re-nest")
        self.assertEqual(self.check().verdict, "EDIT")

    def test_yaml_renesting_is_an_edit(self):
        self.write("wf.yml", "jobs:\n  a:\n    needs: b\n  c:\n    run: x\n")
        self.commit("yml")
        self.write("wf.yml", "jobs:\n  a:\n  c:\n    needs: b\n    run: x\n")
        self.commit("move under another job")
        self.assertEqual(self.check().verdict, "MOVE+PARTIAL")  # a moved line outside Rust is reviewed
        self.write("wf.yml", "jobs:\n  a:\n  c:\n  needs: b\n    run: x\n")
        self.commit("dedent")
        self.assertEqual(self.check().verdict, "EDIT")

    # -- finding 4: lines that look like diff headers are content

    def test_deleted_sql_comment_is_an_edit(self):
        self.write("schema.sql", "-- keep\ncreate table t (x int);\n-- drop me\n")
        self.commit("sql")
        self.write("schema.sql", "-- keep\ncreate table t (x int);\n")
        self.commit("delete comment")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())
        self.assertTrue(any("-- drop me" in e for e in v.edits), v.report())

    def test_added_plus_plus_line_is_an_edit(self):
        self.write(P + "b.rs", 'pub fn other() {}\npub const Q: &str = "\n++ x\n";\n')
        self.commit("plus")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())
        self.assertTrue(any("++ x" in e for e in v.edits), v.report())

    # -- finding 13: a merge in a range is not proven

    def test_merge_in_a_range_fails(self):
        base = self.git("rev-parse", "HEAD").strip()
        self.git("checkout", "-q", "-b", "side")
        self.write("side.txt", "x\n")
        self.commit("side")
        self.git("checkout", "-q", "-")
        self.write("main.txt", "y\n")
        self.commit("main")
        self.git("merge", "-q", "--no-edit", "side")
        cwd = os.getcwd()
        os.chdir(self.repo)
        try:
            with contextlib.redirect_stdout(io.StringIO()) as out:
                code = run(argparse.Namespace(target=f"{base}..HEAD"))
        finally:
            os.chdir(cwd)
        self.assertEqual(code, 1, out.getvalue())
        self.assertIn("MERGE", out.getvalue())


if __name__ == "__main__":
    unittest.main()
