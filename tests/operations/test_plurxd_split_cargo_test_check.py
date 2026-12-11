"""scripts/plurxd-split cargo-test-check: native Source tests stay out of single-process cargo test."""

from __future__ import annotations

import shlex
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.cargo_test_check import NativeLibTests, Unjudged, native_source_hits, parse  # noqa: E402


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
        write(
            root,
            "crates/plurxd/src/lib.rs",
            "mod transcode;\nmod http;\nmod resource_runtime;\n#[cfg(test)]\nmod test_runtime;\n#[cfg(test)]\nmod fixtures;\n",
        )
        write(
            root,
            "crates/plurxd/src/resource_runtime.rs",
            """
            pub(crate) async fn open_before_cleanup() {}
            pub(crate) async fn boot() { open_before_cleanup().await }
            """,
        )
        # A test-only file: its helpers carry the native root to the tests that call them.
        write(
            root,
            "crates/plurxd/src/test_runtime.rs",
            """
            pub(crate) struct RealRuntime;
            impl RealRuntime {
                pub(crate) async fn open() -> Self {
                    crate::resource_runtime::open_before_cleanup().await;
                    RealRuntime
                }
            }
            pub(crate) async fn for_finite_serving() -> RealRuntime { RealRuntime::open().await }
            """,
        )
        write(
            root,
            "crates/plurxd/src/fixtures.rs",
            """
            mod a { pub(crate) fn fixture() { configure_finite_native_root() } }
            mod b { pub(crate) fn fixture() {} }
            """,
        )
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
        write(
            root,
            "crates/plurxd/src/http.rs",
            """
            #[test]
            fn routes() {}
            #[tokio::test]
            async fn serves_finite() { crate::test_runtime::for_finite_serving().await; }
            #[tokio::test]
            async fn opens_directly() { let _rt = crate::test_runtime::RealRuntime::open().await; }
            #[tokio::test]
            async fn boots_production() { crate::resource_runtime::boot().await }
            #[test]
            fn ambiguous_fixture() { fixture() }
            """,
        )
        # After the split: transcode as its own crate, source_actor at its root.
        write(root, "crates/plurxd-transcode/Cargo.toml", '[package]\nname = "plurxd-transcode"\n')
        write(root, "crates/plurxd-transcode/src/lib.rs", "mod source_actor;\n")
        write(root, "crates/plurxd-transcode/src/source_actor.rs", "#[test]\nfn settles() {}\n")
        write(root, "crates/plurxd-cli/Cargo.toml", '[package]\nname = "plurxd-cli"\n')
        write(root, "crates/plurxd-cli/src/main.rs", "fn main() {}\n")
        cls.libs = NativeLibTests(root)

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
        self.assertEqual(len(self.hits("cargo test -p plurxd --lib")[0][1]), 4)
        self.assertEqual(len(self.hits("cd w && cargo +1.88 test -p plurxd drain -- --test-threads 1 | tail")[0][1]), 1)

    def test_nextest_and_filters_that_miss_native_source_pass(self):
        for command in (
            "cargo nextest run -p plurxd source_actor",
            "cargo test -p plurxd --lib http::routes",
            "cargo test -p plurxd --lib transcode::ladder",
            "cargo test -p plurxd --lib -- --skip source_actor --skip http::",
            "cargo test -p plurxd --test smoke",
            "cargo test -p plurxd --doc",
            "cargo test -p plurxd --bins",
            "cargo test -p plurxd --example demo",
            "cargo test -p plurxd-cli",
            "cargo build -p plurxd && cargo check",
            "cargo test -p plurxd --lib transcode::source_actor::tests::admin_stop -- --exact",
        ):
            with self.subTest(command=command):
                self.assertEqual(self.hits(command), [])

    def test_native_source_is_found_after_the_split_moves_it_to_a_crate_root(self):
        self.assertEqual(self.hits("cargo test -p plurxd-transcode settles"), [("plurxd-transcode", ["source_actor::settles"])])
        self.assertEqual({pkg for pkg, _ in self.hits("cargo test --workspace")}, {"plurxd", "plurxd-transcode"})

    def test_target_selections_that_keep_the_lib_still_warn(self):
        # Fable on #2424 (1): --tests and --benches build the lib's unit tests.
        for command in (
            "cargo test -p plurxd --tests source_actor",
            "cargo test -p plurxd --benches source_actor",
            "cargo test -p plurxd --all-targets source_actor",
            "cargo test -p plurxd --test smoke --lib source_actor",
            "cargo test -p plurxd --test smoke --tests source_actor",
            "cargo test -p plurxd --bin x --all-targets source_actor",
        ):
            with self.subTest(command=command):
                self.assertEqual(len(self.hits(command)), 1)

    def test_every_shape_of_shell_command_is_read(self):
        # Fable on #2424 (2): each of these ran source_actor tests and passed.
        for command in (
            "cargo build -p plurxd\ncargo test -p plurxd source_actor",
            "CARGO=/x/bin/cargo cargo test -p plurxd source_actor",
            "CARGO_HOME=/h/cargo cargo test -p plurxd source_actor",
            "env RUST_LOG=1 timeout 600 /usr/bin/cargo test -p plurxd source_actor",
            'bash -c "cargo test -p plurxd source_actor"',
            "sh -lc 'cd w && cargo test -p plurxd source_actor'",
            "out=$(cargo test -p plurxd source_actor)",
            "echo `cargo test -p plurxd source_actor`",
            # Fable on #2424 (ee563b2f3): a continuation line ended the command.
            "cargo test -p plurxd-cli \\\n  -p plurxd source_actor",
            "cargo \\\n test -p plurxd source_actor",
            "$CARGO test -p plurxd source_actor",
            "${CARGO:-cargo} test -p plurxd source_actor",
            "cargo -C crates test -p plurxd source_actor",
        ):
            with self.subTest(command=command):
                self.assertEqual([pkg for pkg, _ in self.hits(command)], ["plurxd"])

    def test_what_it_cannot_judge_is_a_warning_not_an_ok(self):
        # Fable on #2424 (3): an unknown package gave ok, an open quote a traceback.
        for command in (
            "cargo test -p plurxd-typo source_actor",
            "cargo test -p 'nothing-*' source_actor",
            "cargo test -p plurxd 'source_actor",
        ):
            with self.subTest(command=command), self.assertRaises(Unjudged):
                native_source_hits(command, self.libs)
        nested = "cargo test -p plurxd source_actor"
        for _ in range(6):
            nested = "sh -c " + shlex.quote(nested)
        with self.assertRaises(Unjudged):
            native_source_hits(nested, self.libs)
        self.assertEqual(len(self.hits("cargo test -p plurxd@0.1.0 source_actor")), 1)
        self.assertEqual({pkg for pkg, _ in self.hits("cargo test -p 'plurxd*' source_actor")}, {"plurxd", "plurxd-transcode"})

    def test_tests_that_configure_a_native_root_through_test_helpers_warn(self):
        # Fable on #2424 (4): the slot is contended wherever a test configures a
        # native root, not only under source_actor.
        self.assertEqual(
            self.hits("cargo test -p plurxd --lib http::"),
            [("plurxd", ["http::opens_directly", "http::serves_finite"])],
        )

    def test_production_paths_and_ambiguous_helpers_are_not_followed(self):
        # A production function configures the root only when its caller's
        # config says so; a helper name defined twice cannot be resolved.
        native = set(self.libs["plurxd"])
        self.assertNotIn("http::boots_production", native)
        self.assertNotIn("http::ambiguous_fixture", native)
        self.assertNotIn("http::routes", native)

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
