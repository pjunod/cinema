"""scripts/plurxd-split cargo-test-check: native Source tests stay out of single-process cargo test."""

from __future__ import annotations

import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.cargo_test_check import lib_test_names, native_source_hits, parse  # noqa: E402


def write(root: Path, rel: str, text: str):
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(textwrap.dedent(text))


class CargoTestCheckTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        root = Path(cls.tmp.name)
        write(root, "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        write(root, "crates/plurxd/Cargo.toml", '[package]\nname = "plurxd"\n')
        write(root, "crates/plurxd/src/lib.rs", "mod transcode;\nmod http;\n")
        write(root, "crates/plurxd/src/transcode.rs", "mod source_actor;\nmod ladder;\n")
        write(
            root,
            "crates/plurxd/src/transcode/source_actor.rs",
            """
            #[cfg(test)]
            mod tests {
                #[tokio::test]
                async fn admin_stop_settles() {}
                #[test]
                fn factory_drain_refuses() {}
            }
            """,
        )
        write(root, "crates/plurxd/src/transcode/ladder.rs", "#[test]\nfn rungs() {}\n")
        write(root, "crates/plurxd/src/http.rs", "#[test]\nfn routes() {}\n")
        # After the split: transcode as its own crate, source_actor at its root.
        write(root, "crates/plurxd-transcode/Cargo.toml", '[package]\nname = "plurxd-transcode"\n')
        write(root, "crates/plurxd-transcode/src/lib.rs", "mod source_actor;\n")
        write(root, "crates/plurxd-transcode/src/source_actor.rs", "#[test]\nfn settles() {}\n")
        cls.libs = lib_test_names(root)

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def hits(self, command):
        return [(pkg, sorted(names)) for _, pkg, names in native_source_hits(command, self.libs)]

    def test_a_single_process_filter_that_selects_native_source_tests_warns(self):
        self.assertEqual(
            self.hits("cargo test -p plurxd --lib transcode::"),
            [("plurxd", ["transcode::source_actor::tests::admin_stop_settles", "transcode::source_actor::tests::factory_drain_refuses"])],
        )
        self.assertEqual(len(self.hits("cargo test -p plurxd --lib")[0][1]), 2)
        self.assertEqual(len(self.hits("cd w && cargo +1.88 test -p plurxd drain -- --test-threads 1 | tail")[0][1]), 1)

    def test_nextest_and_filters_that_miss_native_source_pass(self):
        for command in (
            "cargo nextest run -p plurxd source_actor",
            "cargo test -p plurxd --lib http::",
            "cargo test -p plurxd --lib transcode::ladder",
            "cargo test -p plurxd --lib -- --skip source_actor",
            "cargo test -p plurxd --test smoke",
            "cargo build -p plurxd && cargo check",
            "cargo test -p plurxd --lib transcode::source_actor::tests::admin_stop -- --exact",
        ):
            with self.subTest(command=command):
                self.assertEqual(self.hits(command), [])

    def test_native_source_is_found_after_the_split_moves_it_to_a_crate_root(self):
        self.assertEqual(self.hits("cargo test -p plurxd-transcode settles"), [("plurxd-transcode", ["source_actor::settles"])])
        self.assertEqual({pkg for pkg, _ in self.hits("cargo test --workspace")}, {"plurxd", "plurxd-transcode"})

    def test_parse_reads_packages_filters_and_libtest_options(self):
        (inv,) = parse("cargo test --package=plurxd -pplurxd-base --features x transcode -- --exact a --skip=b")
        self.assertEqual(inv.packages, ["plurxd", "plurxd-base"])
        self.assertEqual(inv.filters, ["transcode", "a"])
        self.assertEqual(inv.skips, ["b"])
        self.assertTrue(inv.exact)
        self.assertTrue(inv.lib)
        self.assertEqual(parse("cargo nextest run -p plurxd"), [])


if __name__ == "__main__":
    unittest.main()
