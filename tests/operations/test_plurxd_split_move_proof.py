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
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split import move_proof  # noqa: E402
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
        self.write("crates/plurxd/Cargo.toml", '[package]\nname = "plurxd"\n')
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

    def test_function_moved_with_a_use_shim_is_move_items(self):
        self.move_fn("    let a = x + 1;\n    let b = a * 2;\n    b\n")
        self.commit("move")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertTrue(v.items, v.report())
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
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.write("validation/points.toml", f'path = "{P}logbuf.rs"\n')
        self.commit("logbuf")
        self.git("mv", P + "logbuf.rs", P + "ringlog.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod ringlog;\n")
        self.write("validation/points.toml", f'path = "{P}ringlog.rs"\n')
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

    def test_inline_test_module_extracted_to_a_file_is_move_items(self):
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
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertTrue(v.items, v.report())

    def test_function_moved_to_a_new_mounted_file_is_move_items(self):
        a = A_RS.replace("fn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n\n", "")
        self.write(P + "a.rs", a)
        self.write(P + "main.rs", "mod a;\nmod b;\nmod c;\n")
        self.write(
            P + "c.rs", "use std::fmt;\n\nfn moving(x: u32) -> u32 {\n    let a = x + 1;\n    let b = a * 2;\n    b\n}\n"
        )
        self.commit("new file")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertTrue(v.items, v.report())

    def test_items_reordered_at_module_level_are_move_items(self):
        a = A_RS.replace("pub const LIMIT: u32 = 7;\n", "")
        self.write(P + "a.rs", a.replace("use std::fmt;\n", "use std::fmt;\n\npub const LIMIT: u32 = 7;\n"))
        self.commit("reorder items")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertTrue(v.items, v.report())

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

    def test_use_retargeted_without_a_move_is_reviewed(self):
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

    # -- second review, N1: string literals are compared as they are

    def literal_case(self, before, after):
        self.write(P + "b.rs", before)
        self.commit("literal")
        self.write(P + "b.rs", after)
        self.commit("literal change")
        v = self.check()
        self.assertNotEqual(v.verdict, "MOVE-ONLY", v.report())
        return v

    def test_lines_swapped_inside_a_string_are_not_a_move(self):
        self.literal_case(
            'pub const SQL: &str = "\nDELETE FROM t;\nINSERT INTO t VALUES (1);\n";\n',
            'pub const SQL: &str = "\nINSERT INTO t VALUES (1);\nDELETE FROM t;\n";\n',
        )

    def test_line_moved_between_strings_is_not_a_move(self):
        self.literal_case(
            'pub const A: &str = "\nx=1\ny=2\n";\npub const B: &str = "\nz=3\n";\n',
            'pub const A: &str = "\nx=1\n";\npub const B: &str = "\ny=2\nz=3\n";\n',
        )

    def test_reindent_inside_a_string_is_an_edit(self):
        v = self.literal_case('pub const Y: &str = "\na:\n  b: 1\n";\n', 'pub const Y: &str = "\na:\nb: 1\n";\n')
        self.assertEqual(v.verdict, "EDIT", v.report())

    def test_blank_line_inside_a_string_is_an_edit(self):
        v = self.literal_case(
            'pub const H: &str = "GET / HTTP/1.1\nHost: x\n\nbody";\n', 'pub const H: &str = "GET / HTTP/1.1\nHost: x\nbody";\n'
        )
        self.assertEqual(v.verdict, "EDIT", v.report())

    # -- N2: the place an item lands in

    def test_methods_swapped_between_impls_are_partial(self):
        before = "pub trait Tr { fn v(&self) -> u8; }\npub struct A;\npub struct B;\n\nimpl Tr for A {\n    fn v(&self) -> u8 {\n        1\n    }\n}\n\nimpl Tr for B {\n    fn v(&self) -> u8 {\n        2\n    }\n}\n"
        after = before.replace("        1\n", "        @\n").replace("        2\n", "        1\n").replace("        @\n", "        2\n")
        self.reordered(before, after)

    def test_override_moved_to_another_impl_is_partial(self):
        head = "pub trait Tr { fn v(&self) -> u8 { 0 } fn w(&self) {} }\npub struct A;\npub struct B;\n\n"
        method = "    fn v(&self) -> u8 {\n        1\n    }\n"
        before = head + "impl Tr for A {\n" + method + "    fn w(&self) {}\n}\n\nimpl Tr for B {\n    fn w(&self) {}\n}\n"
        after = head + "impl Tr for A {\n    fn w(&self) {}\n}\n\nimpl Tr for B {\n    fn w(&self) {}\n" + method + "}\n"
        v = self.reordered(before, after)
        self.assertTrue(any("another impl" in p for p in v.partial), v.report())

    def test_functions_swapped_between_files_are_partial(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod d;\n")
        one, two = "pub fn f() -> u8 {\n    1\n}\n", "pub fn f() -> u8 {\n    2\n}\n"
        self.write(P + "b.rs", one + "\npub fn keep_b() {}\n")
        self.write(P + "d.rs", two + "\npub fn keep_d() {}\n")
        self.commit("two f")
        self.write(P + "b.rs", "pub fn keep_b() {}\n\n" + two)
        self.write(P + "d.rs", "pub fn keep_d() {}\n\n" + one)
        self.commit("swap")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+PARTIAL", v.report())
        self.assertTrue(all("a swap" in p for p in v.partial), v.report())

    def test_fn_moved_out_of_a_cfg_mod_is_partial(self):
        before = '#[cfg(unix)]\nmod native {\n    #[no_mangle]\n    pub extern "C" fn hook() {}\n}\n'
        after = '#[cfg(unix)]\nmod native {\n}\n\n#[no_mangle]\npub extern "C" fn hook() {}\n'
        self.reordered(before, after)

    def test_test_moved_into_a_dead_mod_is_partial(self):
        # the dead module is a file, mounted by `#[cfg(any())] mod dead;`: the mount chain counts
        test = "#[test]\nfn t() {\n    assert!(false);\n}\n"
        self.write(P + "main.rs", "mod a;\nmod b;\n#[cfg(any())]\nmod dead;\n")
        self.write(P + "dead.rs", "pub fn x() {}\n")
        self.write(P + "b.rs", "pub fn other() {}\n\n" + test)
        self.commit("dead file")
        self.write(P + "b.rs", "pub fn other() {}\n")
        self.write(P + "dead.rs", "pub fn x() {}\n\n" + test)
        self.commit("into the dead module")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+PARTIAL", v.report())
        self.assertTrue(any("module cfg" in p for p in v.partial), v.report())

    # -- N3: a mod line follows its own file

    def test_path_to_an_unrelated_renamed_file_is_unproven(self):
        self.write(P + "z.rs", "pub fn f() -> u8 {\n    2\n}\n")
        self.commit("z")
        self.git("mv", P + "z.rs", P + "c.rs")
        self.wiring(main='mod a;\n#[path = "c.rs"]\nmod b;\n')

    def test_crossed_path_lines_are_unproven(self):
        self.write(P + "main.rs", 'mod a;\n#[path = "b.rs"]\nmod b;\n#[path = "d.rs"]\nmod d;\n')
        self.write(P + "d.rs", "pub fn g() {}\n")
        self.commit("two paths")
        self.git("mv", P + "b.rs", P + "x.rs")
        self.git("mv", P + "d.rs", P + "y.rs")
        self.wiring(main='mod a;\n#[path = "y.rs"]\nmod b;\n#[path = "x.rs"]\nmod d;\n')

    def test_whole_file_moved_with_an_added_path_is_move_items(self):
        self.git("mv", P + "b.rs", P + "x.rs")
        self.write(P + "main.rs", 'mod a;\n#[path = "x.rs"]\nmod b;\n')
        self.commit("rename b")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())

    def test_whole_file_moved_to_another_crate_is_mechanical_only_for_pub(self):
        base = "crates/" "plurxd-base/src/"
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.write(P + "a.rs", "use crate::logbuf::rotate;\n" + A_RS)
        self.write(base + "lib.rs", "pub mod other;\n")
        self.write(base + "other.rs", "")
        self.write("validation/points.toml", f'path = "{P}a.rs"\nalso = "{P}logbuf.rs"\n')
        self.commit("two crates")
        self.git("mv", P + "logbuf.rs", base + "logbuf.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\n")
        self.write(base + "lib.rs", "pub mod other;\npub mod logbuf;\n")
        self.write(P + "a.rs", "use plurxd_base::logbuf::rotate;\n" + A_RS)
        self.write("validation/points.toml", f'path = "{P}a.rs"\nalso = "{base}logbuf.rs"\n')
        self.commit("cross-crate move")
        v = self.check()
        # `mod logbuf;` -> `pub mod logbuf;` is the one reviewed line; the import and registry follow
        self.assertEqual(v.verdict, "MOVE+MECHANICAL", v.report())
        self.assertEqual(len(v.mechanical), 1, v.report())
        self.assertEqual((v.counts["wiring"], v.counts["path_rewrite"]), (2, 1), v.report())

    # -- N4: imports

    def test_use_respelled_to_the_same_target_is_mechanical(self):
        self.write(P + "b.rs", "pub fn resolve() {}\n")
        self.write(P + "a.rs", "use super::b::resolve;\n" + A_RS)
        self.commit("super use")
        self.write(P + "a.rs", "use crate::b::resolve;\n" + A_RS)
        self.commit("crate use")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+MECHANICAL", v.report())

    def test_use_retargeted_when_an_unrelated_namesake_moves_is_reviewed(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod c;\nmod x;\nmod y;\n")
        self.write(P + "b.rs", "pub fn resolve() {}\n")
        self.write(P + "c.rs", "pub fn resolve() {}\n")
        self.write(P + "x.rs", "pub fn resolve() -> u8 {\n    9\n}\n")
        self.write(P + "y.rs", "pub fn other_y() {}\n")
        self.write(P + "a.rs", "use crate::b::resolve;\n" + A_RS)
        self.commit("namesakes")
        self.write(P + "x.rs", "")
        self.write(P + "y.rs", "pub fn other_y() {}\n\npub fn resolve() -> u8 {\n    9\n}\n")
        self.wiring(a="use crate::c::resolve;\n" + A_RS)

    def test_cfg_added_above_a_use_is_not_wiring(self):
        self.write(P + "a.rs", "use crate::b::*;\n" + A_RS)
        self.commit("glob")
        self.wiring(a="#[cfg(windows)]\nuse crate::b::*;\n" + A_RS)

    # -- N5: a renamed module's name in a string is not a path

    def test_string_renamed_with_its_module_is_an_edit(self):
        self.write(P + "main.rs", 'mod a;\nmod b;\nmod vod;\npub const NAME: &str = "vod";\n')
        self.write(P + "vod.rs", "pub fn v() {}\n")
        self.commit("vod")
        self.git("mv", P + "vod.rs", P + "vodserve.rs")
        self.write(P + "main.rs", 'mod a;\nmod b;\nmod vodserve;\npub const NAME: &str = "vodserve";\n')
        self.commit("rename vod")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())
        self.assertTrue(any('"vodserve"' in e for e in v.edits), v.report())

    def test_module_renamed_in_code_paths_is_a_path_rewrite(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod vod;\npub fn go() {\n    vod::v();\n}\n")
        self.write(P + "vod.rs", "pub fn v() {}\n")
        self.commit("vod")
        self.git("mv", P + "vod.rs", P + "vodserve.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod vodserve;\npub fn go() {\n    vodserve::v();\n}\n")
        self.commit("rename vod")
        v = self.check()
        # a module-stem rewrite in code needs name resolution: reviewed, with the rewrite listed
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertEqual(v.counts["path_rewrite"], 1, v.report())

    # -- N6: a mode change is an edit

    def test_mode_change_is_an_edit(self):
        self.git("update-index", "--chmod=+x", P + "b.rs")
        self.git("commit", "-q", "-m", "chmod")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())
        self.assertIn(f"mode {P}b.rs: 100644 -> 100755", v.edits)

    # -- round 3: MOVE-ONLY is narrow by design

    def test_renamed_file_with_super_paths_is_move_items(self):
        self.write(P + "b.rs", "pub fn other() {\n    super::a::keep();\n}\n")
        self.commit("b uses super")
        self.git("mv", P + "b.rs", P + "x.rs")
        self.write(P + "main.rs", 'mod a;\n#[path = "x.rs"]\nmod b;\n')
        self.commit("rename b")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertIn("position-dependent", "\n".join(v.items))

    def test_moved_block_comment_end_is_partial(self):
        self.write(P + "b.rs", "pub fn other() {}\n/* a note\n*/\npub struct S;\n\nimpl Drop for S {\n    fn drop(&mut self) {}\n}\n")
        self.commit("comment")
        self.write(P + "b.rs", "pub fn other() {}\n/* a note\npub struct S;\n\nimpl Drop for S {\n    fn drop(&mut self) {}\n}\n*/\n")
        self.commit("move */")
        v = self.check()
        self.assertIn(v.verdict, ("MOVE+PARTIAL", "EDIT"), v.report())

    def test_fn_moved_into_a_file_with_an_inner_cfg_is_partial(self):
        self.write(P + "b.rs", "#![cfg(test)]\npub fn other() {}\n")
        self.commit("inner cfg")
        self.write(P + "a.rs", A_RS.replace(A_RS[A_RS.index("fn moving") : A_RS.index("pub const")], ""))
        self.write(P + "b.rs", "#![cfg(test)]\npub fn other() {}\n\n" + A_RS[A_RS.index("fn moving") : A_RS.index("pub const")])
        self.commit("move into cfg(test) file")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+PARTIAL", v.report())

    def test_impl_moved_into_a_nested_tests_file_is_partial(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod fic;\n")
        drop = "impl Drop for S {\n    fn drop(&mut self) {}\n}\n"
        self.write(P + "fic.rs", "pub struct S;\n\n" + drop + "\n#[cfg(test)]\nmod tests;\n")
        self.write(P + "fic/tests.rs", "mod timed;\n")
        self.write(P + "fic/tests/timed.rs", "pub fn t() {}\n")
        self.commit("fic")
        self.write(P + "fic.rs", "pub struct S;\n\n#[cfg(test)]\nmod tests;\n")
        self.write(P + "fic/tests/timed.rs", "pub fn t() {}\n\n" + drop)
        self.commit("move impl under tests")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+PARTIAL", v.report())

    def test_use_moved_between_fn_bodies_is_partial(self):
        self.write(P + "b.rs", "pub fn g() {\n    use crate::a::keep as f;\n    f();\n}\n\npub fn h() {\n    f();\n}\n")
        self.commit("body use")
        self.write(P + "b.rs", "pub fn g() {\n    f();\n}\n\npub fn h() {\n    use crate::a::keep as f;\n    f();\n}\n")
        self.commit("move body use")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE+PARTIAL", v.report())

    def test_override_moved_between_same_text_impls_in_two_files_is_partial(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod c;\npub trait Tr {\n    fn w(&self) {}\n}\n")
        imp = "impl crate::Tr for X {\n    fn w(&self) {\n        println!(\"x\");\n    }\n}\n"
        self.write(P + "b.rs", "pub struct X;\n\n" + imp)
        self.write(P + "c.rs", "pub struct X;\n\nimpl crate::Tr for X {\n}\n")
        self.commit("two X")
        self.write(P + "b.rs", "pub struct X;\n\nimpl crate::Tr for X {\n}\n")
        self.write(P + "c.rs", "pub struct X;\n\n" + imp)
        self.commit("move override")
        v = self.check()
        self.assertIn(v.verdict, ("MOVE+PARTIAL", "EDIT"), v.report())
        self.assertNotIn(v.verdict, ("MOVE-ONLY", "MOVE-ITEMS"))

    def test_path_changed_on_an_inline_mod_is_unproven(self):
        self.write(P + "main.rs", 'mod a;\nmod b;\n#[path = "p"]\nmod inner {\n    pub mod x;\n}\n')
        self.write(P + "p/x.rs", "pub fn one() {}\n")
        self.write(P + "q/x.rs", "pub fn two() {}\n")
        self.commit("inline path")
        self.write(P + "main.rs", 'mod a;\nmod b;\n#[path = "q"]\nmod inner {\n    pub mod x;\n}\n')
        self.commit("retarget inline path")
        v = self.check()
        self.assertNotIn(v.verdict, ("MOVE-ONLY", "MOVE-ITEMS", "MOVE+MECHANICAL"), v.report())

    def test_registry_entry_of_an_unmoved_file_rewritten_to_a_new_dir_is_an_edit(self):
        (self.repo / P / "util").mkdir()
        self.git("mv", P + "b.rs", P + "util/b.rs")
        self.write(P + "main.rs", 'mod a;\n#[path = "util/b.rs"]\nmod b;\n')
        self.write("validation/points.toml", f'path = "{P}util/a.rs"\n')
        self.commit("move b, retarget a's entry")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())

    def test_added_empty_file_is_an_edit(self):
        self.write("scripts/__init__.py", "")
        self.commit("empty")
        v = self.check()
        self.assertEqual(v.verdict, "EDIT", v.report())

    # -- round 4: MOVE-ONLY is a positive allow-list

    def rename_b_to_x(self, main_after):
        self.git("mv", P + "b.rs", P + "x.rs")
        self.write(P + "main.rs", main_after)

    def test_rename_with_its_mod_line_replaced_in_place_is_move_only(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.commit("logbuf")
        self.git("mv", P + "logbuf.rs", P + "ringlog.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod ringlog;\n")
        self.commit("rename logbuf")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ONLY", v.report())

    # -- round 5

    def test_old_module_name_still_used_after_the_rename_is_not_move_only(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\nmod helpers;\nuse helpers::*;\npub fn go() {\n    logbuf::rotate();\n}\n")
        self.write(P + "helpers.rs", "pub mod logbuf {\n    pub fn rotate() {}\n}\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.commit("glob namesake")
        self.git("mv", P + "logbuf.rs", P + "ringlog.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod ringlog;\nmod helpers;\nuse helpers::*;\npub fn go() {\n    logbuf::rotate();\n}\n")
        self.commit("rename: logbuf:: now resolves through the glob")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())

    def namesake_elsewhere(self, path):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.write(path, "use helpers::*;\nfn t() {\n    ringlog::rotate();\n}\n")
        self.commit("a use site outside src/")
        self.git("mv", P + "logbuf.rs", P + "ringlog.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod ringlog;\n")
        self.commit("rename logbuf")
        return self.check()

    def test_namesake_in_an_integration_test_is_not_move_only(self):
        self.assertEqual(self.namesake_elsewhere("crates/plurxd/tests/t.rs").verdict, "MOVE-ITEMS")

    def test_namesake_in_another_crate_is_not_move_only(self):
        self.assertEqual(self.namesake_elsewhere("crates/plurx-core/tests/shared.rs").verdict, "MOVE-ITEMS")

    def test_namesake_in_an_included_non_rust_file_is_not_move_only(self):
        self.assertEqual(self.namesake_elsewhere("crates/plurxd/src/gen.inc").verdict, "MOVE-ITEMS")

    def test_unreadable_blob_fails_the_namesake_search_closed(self):
        # a partial clone or damaged store: a listed file git cannot produce
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.write("crates/plurx-core/tests/far.rs", "fn far() {}\n")
        self.commit("a far file")
        blob = self.git("rev-parse", "HEAD:crates/plurx-core/tests/far.rs").strip()
        (self.repo / ".git" / "objects" / blob[:2] / blob[2:]).unlink()
        self.git("mv", P + "logbuf.rs", P + "ringlog.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod ringlog;\n")
        self.git("add", P + "main.rs")
        self.git("commit", "-q", "-m", "rename logbuf")
        v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertIn("far.rs", "\n".join(v.items))

    def logbuf_rename(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod logbuf;\n")
        self.write(P + "logbuf.rs", "pub fn rotate() {}\n")
        self.write("crates/plurx-core/tests/far.rs", "fn far() {}\n")
        self.commit("a far file")
        far = self.git("rev-parse", "HEAD:crates/plurx-core/tests/far.rs").strip()
        self.git("mv", P + "logbuf.rs", P + "ringlog.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod ringlog;\n")
        self.commit("rename logbuf")
        return far

    def test_clean_rename_control_is_move_only(self):
        self.logbuf_rename()
        self.assertEqual(self.check().verdict, "MOVE-ONLY")

    def test_any_read_error_fails_closed(self):
        far = self.logbuf_rename()
        real = move_proof._Batch.read

        def read(batch, sha):
            if sha == far:
                raise ValueError("malformed header")
            return real(batch, sha)

        with mock.patch.object(move_proof._Batch, "read", read):
            v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())

    def test_cat_file_exit_code_fails_closed(self):
        self.logbuf_rename()
        real = move_proof._Batch.close
        with mock.patch.object(move_proof._Batch, "close", lambda batch: real(batch) or 1):
            v = self.check()
        self.assertEqual(v.verdict, "MOVE-ITEMS", v.report())
        self.assertIn("exited 1", "\n".join(v.items))

    def test_dead_cat_file_raises_unreadable(self):
        far = self.logbuf_rename()
        batch = move_proof._Batch(str(self.repo))
        batch.proc.kill()
        batch.proc.wait()
        with self.assertRaises(move_proof._Unreadable):
            batch.read(far)
        self.assertNotEqual(batch.close(), 0)

    def fake_batch(self, reply):
        batch = move_proof._Batch.__new__(move_proof._Batch)
        batch.proc = mock.Mock(stdin=io.BytesIO(), stdout=io.BytesIO(reply))
        return batch

    def test_malformed_or_short_cat_file_replies_raise_unreadable(self):
        for reply in (b"abc blob xyz\n", b"abc blob 10\nshort\n", b"", b"abc blob 3\nabcX"):
            with self.subTest(reply=reply), self.assertRaises(move_proof._Unreadable):
                self.fake_batch(reply).read("abc")
        self.assertIsNone(self.fake_batch(b"abc missing\n").read("abc"))
        self.assertEqual(self.fake_batch(b"abc blob 3\nabc\n").read("abc"), "abc")

    def test_git_diff_opts_in_the_environment_are_ignored(self):
        os.environ["GIT_DIFF_OPTS"] = "--unified=5"
        self.addCleanup(os.environ.pop, "GIT_DIFF_OPTS", None)
        self.test_mod_line_moved_elsewhere_is_not_move_only()

    def test_bin_and_lib_root_renames_are_not_move_only(self):
        self.write(P + "bin/tool.rs", "fn main() {}\n")
        self.commit("bin")
        self.git("mv", P + "bin/tool.rs", P + "bin/tool2.rs")
        self.commit("rename the binary")
        self.assertEqual(self.check().verdict, "MOVE-ITEMS")
        self.git("mv", P + "main.rs", P + "lib.rs")
        self.commit("main -> lib")
        self.assertEqual(self.check().verdict, "MOVE-ONLY")
        self.git("mv", P + "lib.rs", P + "main.rs")
        self.commit("lib -> main")
        self.assertEqual(self.check().verdict, "MOVE-ITEMS")

    def test_inter_hunk_context_config_does_not_fuse_pairs(self):
        self.git("config", "diff.interHunkContext", "10")
        self.test_mod_line_moved_elsewhere_is_not_move_only()

    def test_call_moved_between_functions_beside_a_rename_is_not_move_only(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nfn foo() {\n    b::other();\n}\nfn bar() {\n}\n")
        self.commit("calls")
        self.rename_b_to_x("mod a;\nmod x;\nfn foo() {\n}\nfn bar() {\n    x::other();\n}\n")
        self.commit("rename b, move the call")
        self.assertNotEqual(self.check().verdict, "MOVE-ONLY")

    def test_registry_entry_moved_to_another_section_is_not_move_only(self):
        self.write("validation/points.toml", f'[fast]\npath = "{P}b.rs"\n[slow]\n')
        self.commit("sections")
        self.rename_b_to_x("mod a;\nmod x;\n")
        self.write("validation/points.toml", f'[fast]\n[slow]\npath = "{P}x.rs"\n')
        self.commit("rename b, move the entry")
        self.assertNotEqual(self.check().verdict, "MOVE-ONLY")

    def test_use_moved_between_files_without_a_rename_is_not_move_only(self):
        self.write(P + "a.rs", "use crate::b::{other, more};\n" + A_RS)
        self.write(P + "b.rs", "pub fn other() {}\npub fn more() {}\n")
        self.commit("imports")
        self.write(P + "a.rs", "use crate::b::{more};\n" + A_RS)
        self.write(P + "main.rs", "use crate::b::other;\nmod a;\nmod b;\n")
        self.commit("move an import")
        v = self.check()
        self.assertNotEqual(v.verdict, "MOVE-ONLY", v.report())
        self.assertEqual(self.run_cli("HEAD"), 1)

    def test_rename_into_a_cfg_test_module_is_not_move_only(self):
        self.write(P + "main.rs", "mod a;\nmod b;\n#[cfg(test)]\nmod sub;\n")
        self.write(P + "sub.rs", "")
        self.commit("sub")
        (self.repo / P / "sub").mkdir()
        self.git("mv", P + "b.rs", P + "sub/b.rs")
        self.write(P + "main.rs", "mod a;\n#[cfg(test)]\nmod sub;\n")
        self.write(P + "sub.rs", "mod b;\n")
        self.commit("move b under cfg(test)")
        self.assertNotEqual(self.check().verdict, "MOVE-ONLY")

    def test_junk_file_renamed_onto_an_existing_module_is_not_move_only(self):
        self.write(P + "main.rs", "mod a;\nmod b;\nmod junk;\n")
        self.write(P + "junk.rs", "pub fn junk() {}\n")
        self.commit("junk")
        self.git("mv", P + "b.rs", P + "x.rs")
        (self.repo / P / "b").mkdir()
        self.git("mv", P + "junk.rs", P + "b/mod.rs")
        self.write(P + "main.rs", "mod a;\nmod b;\nmod x;\n")
        self.commit("swap bodies")
        self.assertNotEqual(self.check().verdict, "MOVE-ONLY")

    def test_build_script_and_non_rust_renames_are_not_move_only(self):
        self.write("crates/plurxd/build.rs", "fn main() {}\n")
        self.write("scripts/test_thing.py", "def test_x():\n    pass\n")
        self.commit("build.rs and a python test")
        self.git("mv", "crates/plurxd/build.rs", "crates/plurxd/build.rs.off")
        self.git("mv", "scripts/test_thing.py", "scripts/thing_disabled.py")
        self.commit("disable")
        self.assertNotEqual(self.check().verdict, "MOVE-ONLY")

    def test_mod_line_moved_elsewhere_is_not_move_only(self):
        self.write(P + "main.rs", "mod a;\nmacro_rules! m { () => {} }\nmod b;\n")
        self.commit("macro")
        self.rename_b_to_x("mod x;\nmod a;\nmacro_rules! m { () => {} }\n")
        self.commit("rename b, move its mod line above the macro")
        self.assertNotEqual(self.check().verdict, "MOVE-ONLY")

    def run_cli(self, target):
        cwd = os.getcwd()
        os.chdir(self.repo)
        try:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return run(argparse.Namespace(target=target))
        finally:
            os.chdir(cwd)

    def test_empty_range_and_unknown_revision_exit_2(self):
        self.assertEqual(self.run_cli("HEAD..HEAD"), 2)
        self.assertEqual(self.run_cli("no-such-rev"), 2)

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
