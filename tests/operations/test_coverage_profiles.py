from pathlib import Path
import re
import unittest

from validation import coverage_profiles


class IgnoreRegexCase(unittest.TestCase):
    """The dependency exclusions follow the build's real Cargo and rustup homes."""

    root = Path("/work/plurx")

    def ignored(self, environ, path):
        return re.search(coverage_profiles.ignore_regex(self.root, environ), path) is not None

    def test_cached_cargo_home_registry_and_git_sources_are_ignored(self):
        # Run 17940's schema-lineage export: the cargo-cache action puts
        # CARGO_HOME at <cache root>/cargo-home, outside any `.cargo` spelling.
        home = "/opt/forgejo-plurx-heavy/tool-cache/plurx-ci/cargo/lab1-uid1000/rust-1.97.1/cargo-home"
        environ = {"HOME": "/home/runner", "CARGO_HOME": home, "RUSTUP_HOME": "/home/runner/.rustup"}
        self.assertTrue(self.ignored(environ, f"{home}/registry/src/index.crates.io-1949cf8c6b5b557f/aead-0.5.2/src/lib.rs"))
        self.assertTrue(self.ignored(environ, f"{home}/git/checkouts/hiqlite-abc/src/lib.rs"))
        self.assertTrue(self.ignored(environ, "/home/runner/.rustup/toolchains/1.97.1/lib/rustlib/src/rust/library/core/src/lib.rs"))

    def test_defaults_follow_cargo_when_the_homes_are_unset(self):
        environ = {"HOME": "/home/runner"}
        self.assertTrue(self.ignored(environ, "/home/runner/.cargo/registry/src/x/serde-1.0.0/src/lib.rs"))
        self.assertTrue(self.ignored(environ, "/home/runner/.rustup/toolchains/1.97.1/lib/rustlib/src/lib.rs"))

    def test_an_external_target_directory_is_ignored(self):
        environ = {"HOME": "/home/runner", "CARGO_TARGET_DIR": "/cache/target/lineage"}
        self.assertTrue(self.ignored(environ, "/cache/target/lineage/debug/build/x-1/out/generated.rs"))

    def test_workspace_sources_and_unrelated_paths_stay_visible(self):
        # Anything not excluded reaches export's outside-the-source refusal,
        # so an unrelated `cargo/registry` spelling must no longer be hidden.
        environ = {"HOME": "/home/runner", "CARGO_HOME": "/cache/cargo-home"}
        self.assertFalse(self.ignored(environ, "/work/plurx/crates/plurx-core/src/lib.rs"))
        self.assertFalse(self.ignored(environ, "/elsewhere/cargo/registry/src/x/lib.rs"))
        self.assertFalse(self.ignored(environ, "/cache/cargo-home/bin/cargo"))
        self.assertTrue(self.ignored(environ, "/work/plurx/crates/plurx-core/tests/store.rs"))

    def test_an_empty_target_directory_adds_no_exclusion(self):
        # The Store shard export clears CARGO_TARGET_DIR: an empty value must
        # not become an anchor that hides every path.
        environ = {"HOME": "/home/runner", "CARGO_TARGET_DIR": ""}
        self.assertNotIn("|^($|/)", coverage_profiles.ignore_regex(self.root, environ))
        self.assertFalse(self.ignored(environ, "/elsewhere/generated.rs"))


class StoreShardExportHomesCase(unittest.TestCase):
    """The shard export names the homes of the image that compiled its binary."""

    def test_store_child_processes_share_a_profile_per_binary(self):
        root = Path(__file__).resolve().parents[2]
        workflow = (root / ".forgejo/workflows/store-shards.yml").read_text(encoding="utf-8")
        setup = workflow.split("- name: Prepare a fresh Store profile directory", 1)[1].split("- name:", 1)[0]
        self.assertIn("LLVM_PROFILE_FILE=%s/%%m.profraw", setup)

    def test_pinned_homes_follow_the_store_shard_build_image(self):
        root = Path(__file__).resolve().parents[2]
        dockerfile = (root / "docker" / "Dockerfile.store-shard").read_text(encoding="utf-8")
        workflow = (root / ".forgejo/workflows/store-shards.yml").read_text(encoding="utf-8")
        # rust:<version> images set CARGO_HOME=/usr/local/cargo and
        # RUSTUP_HOME=/usr/local/rustup; a different build base must update
        # the export step's pins with it.
        self.assertRegex(dockerfile, r"(?m)^FROM rust:[0-9.]+-bookworm AS store-contract-build$")
        self.assertIn("target=/usr/local/cargo/registry", dockerfile)
        step = workflow.split("- name: Export the Store shard's exact line data", 1)[1].split("- name:", 1)[0]
        self.assertIn("CARGO_HOME: /usr/local/cargo\n", step)
        self.assertIn("RUSTUP_HOME: /usr/local/rustup\n", step)


if __name__ == "__main__":
    unittest.main()
