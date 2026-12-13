"""scripts/plurxd-split census: the lexer, the module tree and the edge counts.

Each case builds a small crate whose layout exercises one rule the census must
get right on plurxd: `#[path]` mounts (vod/ under vodserve.rs), `include!`,
test-only subtrees, use trees, `super::` and use-site counting.
"""

from __future__ import annotations

import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split import census as census_mod  # noqa: E402
from plurxd_split.rust import FileSyntax, ModuleTree, cfg_is_test_only, mask  # noqa: E402


def crate(files: dict) -> tempfile.TemporaryDirectory:
    tmp = tempfile.TemporaryDirectory()
    src = Path(tmp.name) / "crates" / "demo" / "src"
    for rel, body in files.items():
        p = src / rel if not rel.startswith("/") else Path(tmp.name) / rel[1:]
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(textwrap.dedent(body))
    tmp.src = src
    return tmp


class MaskTest(unittest.TestCase):
    def test_blanks_comments_and_literals_keeping_offsets(self):
        text = 'let a = "crate::x::Y { }"; // crate::z\n/* a /* nested */ crate::w */ let b = r#"crate::q"#;'
        out = mask(text)
        self.assertEqual(len(out), len(text))
        self.assertNotIn("crate::", out)
        self.assertIn("let b = r#\"", out)

    def test_char_literals_and_lifetimes(self):
        text = "fn f<'a>(x: &'a str) -> char { if x == \"}\" { '}' } else { '\\'' } }"
        out = mask(text)
        self.assertEqual(out.count("{"), out.count("}"))
        self.assertIn("<'a>", out)


class CfgTest(unittest.TestCase):
    def test_test_only_predicates(self):
        self.assertTrue(cfg_is_test_only("test"))
        self.assertTrue(cfg_is_test_only("all(test, unix)"))
        self.assertTrue(cfg_is_test_only('all(test, feature = "x")'))
        self.assertTrue(cfg_is_test_only("not(not(test))"))
        self.assertFalse(cfg_is_test_only("any(test, unix)"))
        self.assertFalse(cfg_is_test_only("not(test)"))
        self.assertFalse(cfg_is_test_only("unix"))

    def test_spans_cover_items_fields_and_test_fns(self):
        syn = FileSyntax(
            textwrap.dedent(
                """
                struct S {
                    a: u8,
                    #[cfg(test)]
                    probe: u8,
                }
                #[cfg(test)]
                fn helper() { let _ = 1; }
                #[test]
                fn case() {}
                #[cfg(test)]
                type Pauses = std::collections::HashMap<u8, Vec<u8>>;
                fn prod() {}
                """
            )
        )
        text = syn.text
        self.assertTrue(syn.is_test(text.index("probe")))
        self.assertFalse(syn.is_test(text.index("a: u8")))
        self.assertTrue(syn.is_test(text.index("let _")))
        self.assertTrue(syn.is_test(text.index("fn case")))
        self.assertTrue(syn.is_test(text.index("Vec<u8>>")))  # past the comma in the generics
        self.assertFalse(syn.is_test(text.index("fn prod")))


class ModuleTreeTest(unittest.TestCase):
    def test_path_mounts_include_and_test_subtrees(self):
        with crate(
            {
                "main.rs": """
                    mod vodserve;
                    mod transcode;
                    #[cfg(test)]
                    mod test_support;
                    """,
                "vodserve.rs": """
                    #[path = "vod/session.rs"]
                    mod session;
                    mod inner {
                        #[path = "deep.rs"]
                        mod deep;
                    }
                    """,
                "vod/session.rs": "mod child;\n",
                "vod/child.rs": "pub fn c() {}\n",
                "vodserve/inner/deep.rs": "pub fn d() {}\n",
                "transcode.rs": """
                    mod manager;
                    #[cfg(test)]
                    mod tests;
                    """,
                "transcode/manager.rs": "pub fn m() {}\n",
                "transcode/tests.rs": 'include!("tests/chunk_01.rs");\n',
                "transcode/tests/chunk_01.rs": "fn t() {}\n",
                "test_support/mod.rs": "pub fn helper() {}\n",
            }
        ) as tmp:
            tree = ModuleTree(Path(tmp) / "crates" / "demo" / "src")
            by = {tree.rel(f.path): f for f in tree.files}
            self.assertEqual(by["vod/session.rs"].module, ("vodserve", "session"))
            # a #[path] file is a mod-rs file for its children
            self.assertEqual(by["vod/child.rs"].module, ("vodserve", "session", "child"))
            self.assertEqual(by["vodserve/inner/deep.rs"].module, ("vodserve", "inner", "deep"))
            self.assertTrue(by["transcode/tests/chunk_01.rs"].included)
            self.assertEqual(by["transcode/tests/chunk_01.rs"].module, ("transcode", "tests"))
            self.assertTrue(by["transcode/tests/chunk_01.rs"].test)
            self.assertTrue(by["test_support/mod.rs"].test)
            self.assertFalse(by["transcode/manager.rs"].test)
            self.assertEqual(tree.unreached(), [])
            self.assertEqual(tree.missing, [])

    def test_lib_root_wins_over_main(self):
        with crate({"lib.rs": "mod a;\n", "main.rs": "fn main() {}\n", "a.rs": "\n"}) as tmp:
            tree = ModuleTree(Path(tmp) / "crates" / "demo" / "src")
            self.assertEqual(tree.root.name, "lib.rs")


class CensusTest(unittest.TestCase):
    FILES = {
        "main.rs": "mod a;\nmod b;\nmod c;\n",
        "a.rs": """
            use crate::b::{Thing, other::{One, Two as Deux}, helper};
            use crate::c::*;
            mod sub;
            pub fn go() {
                let t = Thing::new();
                helper();
                helper();
                let _ = Deux;
                crate::b::direct();
                let _s = "crate::b::quoted";
            }
            #[cfg(test)]
            mod tests {
                use super::*;
                #[test]
                fn t() { crate::c::only_in_tests(); }
            }
            """,
        "a/sub.rs": "pub fn s() { super::super::b::up(); }\n",
        "b.rs": "pub mod other;\npub struct Thing;\npub fn helper() {}\npub fn direct() {}\npub fn up() {}\npub fn back() { crate::a::go(); }\n",
        "b/other.rs": "pub struct One;\npub struct Two;\n",
        "c.rs": "pub fn only_in_tests() {}\n",
    }

    def run_census(self):
        tmp = crate(self.FILES)
        self.addCleanup(tmp.cleanup)
        return census_mod.Census(Path(tmp.name) / "crates" / "demo" / "src")

    def test_edges_refs_and_items(self):
        c = self.run_census()
        rows = {(r["from"], r["to"]): r for r in c.edge_rows()}
        ab = rows[("a", "b")]
        # imports: Thing, other::One, other::Two, helper
        self.assertEqual(ab["prod_imports"], 4)
        # refs: Thing (1 use), helper (2 uses), Deux (1 use), crate::b::direct, super::super::b::up
        self.assertEqual(ab["prod_refs"], 6)
        items = {r["item"] for r in c.item_table("a", "b")}
        self.assertEqual(items, {"Thing", "helper", "direct", "up", "other::One", "other::Two"})
        ac = rows[("a", "c")]
        self.assertEqual(ac["prod_globs"], 1)
        self.assertEqual(ac["test_refs"], 1)
        self.assertEqual(ac["prod_refs"], 0)

    def test_scc_and_delta(self):
        c = self.run_census()
        data = c.to_json("x")
        self.assertEqual(data["scc"]["prod"]["largest"]["members"], ["a", "b"])
        self.assertEqual(data["scc"]["prod_without_root"]["largest"]["modules"], 2)
        # cut b -> a: the cycle disappears in the delta
        self.FILES = dict(self.FILES, **{"b.rs": self.FILES["b.rs"].replace("crate::a::go();", "")})
        after = self.run_census().to_json("y")
        delta = census_mod.compare(data, after)
        self.assertIn("largest SCC (prod): 2 -> 1 modules", delta)
        self.assertIn("removed: b->a", delta)
        self.assertIn("census schemas differ", census_mod.compare(dict(data, schema=1), after))

    def test_external_aliases_do_not_close_a_root_cycle(self):
        with crate(
            {
                "lib.rs": """
                    mod alias_only;
                    mod mixed;
                    pub(crate) use dep::{self as compat, Clock};
                    pub(crate) use ::other_dep as external;
                    pub(crate) use self::external as forwarded;
                    fn local() {
                        alias_only::go();
                        mixed::go();
                    }
                    """,
                "alias_only.rs": "pub fn go() { crate::compat::read(); crate::forwarded::work(); }",
                "mixed.rs": "use super::Clock; pub fn go() { Clock::now(); crate::local(); }",
            }
        ) as tmp:
            census = census_mod.Census(Path(tmp) / "crates" / "demo" / "src")
            data = census.to_json()
            self.assertEqual(data["scc"]["prod"]["largest"]["members"], ["<root>", "mixed"])
            self.assertEqual(census.graph(False)["alias_only"], set())
            self.assertEqual([r["item"] for r in census.item_table("mixed", "<root>")], ["local"])
            self.assertEqual(
                {(r["from"], r["alias"], r["crate"]) for r in data["external_root_edges"]},
                {
                    ("<root>", "external", "other_dep"),
                    ("alias_only", "compat", "dep"),
                    ("alias_only", "forwarded", "other_dep"),
                    ("mixed", "Clock", "dep"),
                },
            )

    def test_local_root_aliases_follow_the_target_module_at_depth(self):
        with crate(
            {
                "lib.rs": """
                    mod a;
                    mod b;
                    pub(crate) use crate::b::inner as local;
                    pub(crate) use self::local as forwarded;
                    """,
                "a.rs": "pub fn go() { crate::forwarded::call(); }",
                "b.rs": "pub(crate) mod inner { pub fn call() { crate::a::go(); } }",
            }
        ) as tmp:
            census = census_mod.Census(Path(tmp) / "crates" / "demo" / "src", depth=2)
            self.assertEqual(census.to_json()["scc"]["prod"]["largest"]["members"], ["a", "b::inner"])
            self.assertEqual(census.graph(False)["a"], {"b::inner"})
            self.assertEqual([r["item"] for r in census.item_table("a", "b::inner")], ["call"])

    def test_test_only_root_binding_and_root_glob_preserve_test_edges(self):
        with crate(
            {
                "lib.rs": """
                    mod worker;
                    #[cfg(not(test))]
                    pub(crate) use dep::run as hook;
                    #[cfg(test)]
                    fn hook() { worker::go(); }
                    fn run() { worker::go(); }
                    """,
                "worker.rs": """
                    pub fn go() { super::hook(); }
                    #[cfg(test)]
                    mod tests {
                        use super::super::*;
                        fn check() { crate::hook(); }
                    }
                    """,
            }
        ) as tmp:
            census = census_mod.Census(Path(tmp) / "crates" / "demo" / "src")
            data = census.to_json()
            self.assertEqual(census.graph(False)["worker"], set())
            self.assertEqual(data["scc"]["prod_and_test"]["largest"]["members"], ["<root>", "worker"])
            self.assertEqual(
                census.item_table("worker", "<root>"),
                [{"item": "(module)", "prod": 0, "test": 1}, {"item": "hook", "prod": 0, "test": 1}],
            )

    def test_target_specific_root_definition_keeps_its_production_edge(self):
        with crate(
            {
                "lib.rs": """
                    mod worker;
                    #[cfg(unix)]
                    pub(crate) use dep::hook;
                    #[cfg(not(unix))]
                    const fn hook() {}
                    fn run() { worker::go(); }
                    """,
                "worker.rs": "pub fn go() { crate::hook(); }",
            }
        ) as tmp:
            census = census_mod.Census(Path(tmp) / "crates" / "demo" / "src")
            data = census.to_json()
            self.assertEqual(data["scc"]["prod"]["largest"]["members"], ["<root>", "worker"])
            self.assertEqual(data["external_root_edges"], [])
            self.assertEqual(census.item_table("worker", "<root>"), [{"item": "hook", "prod": 1, "test": 0}])


if __name__ == "__main__":
    unittest.main()
