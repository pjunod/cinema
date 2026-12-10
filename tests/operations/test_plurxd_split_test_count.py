"""scripts/plurxd-split test-count: every target, every mount, nothing quoted."""

from __future__ import annotations

import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.test_count import compare, workspace_counts  # noqa: E402


def write(root: Path, rel: str, text: str):
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(textwrap.dedent(text))


class TestCountTest(unittest.TestCase):
    def workspace(self, lib_tests: str):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        write(root, "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        write(
            root,
            "crates/a/Cargo.toml",
            '[package]\nname = "a"\n\n[[test]]\nname = "gated"\nrequired-features = ["slow"]\n',
        )
        write(root, "crates/a/src/lib.rs", "#[cfg(test)]\nmod tests;\n" + lib_tests)
        write(
            root,
            "crates/a/src/tests.rs",
            """
            #[test]
            fn one() {}
            #[tokio::test(flavor = "multi_thread")]
            async fn two() {}
            #[test]
            #[ignore]
            fn three() {}
            const FIXTURE: &str = "#[test] fn quoted() {}";
            // #[test] fn commented() {}
            include!("more.rs");
            """,
        )
        write(root, "crates/a/src/more.rs", "#[test]\nfn four() {}\n")
        write(root, "crates/a/src/main.rs", "#[cfg(test)]\n#[path = \"../shared/t.rs\"]\nmod shared;\n")
        write(root, "crates/a/shared/t.rs", "#[test]\nfn five() {}\n")
        write(root, "crates/a/tests/integration.rs", "#[test]\nfn six() {}\n")
        write(root, "crates/a/tests/gated.rs", "#[test]\nfn seven() {}\n")
        write(root, "crates/b/Cargo.toml", '[package]\nname = "b"\n')
        write(
            root,
            "crates/b/src/lib.rs",
            """
            macro_rules! case { ($n:ident) => { #[test] fn $n() {} }; }
            case!(x);
            """,
        )
        return workspace_counts(root)

    def test_counts_every_target_and_mount(self):
        data = self.workspace("")
        a = {(r["kind"], r["name"]): r for r in data["crates"]["a"]["targets"]}
        self.assertEqual(a[("lib", "lib")]["tests"], 4)
        self.assertEqual(a[("lib", "lib")]["tokio"], 1)
        self.assertEqual(a[("lib", "lib")]["ignored"], 1)
        self.assertEqual(a[("bin", "a")]["tests"], 1)
        self.assertEqual(a[("test", "integration")]["tests"], 1)
        self.assertEqual(a[("test", "gated")]["required_features"], ["slow"])
        self.assertEqual(data["crates"]["a"]["tests"], 7)
        b = data["crates"]["b"]["targets"][0]
        self.assertEqual((b["tests"], b["in_macro"]), (1, 1))
        self.assertEqual(data["total"], 8)

    def test_compare_fails_only_on_a_workspace_drop(self):
        before = self.workspace("")
        after = self.workspace("")
        after["crates"]["a"]["tests"] -= 2
        after["crates"]["b"]["tests"] += 2
        text, dropped = compare(before, after)
        self.assertFalse(dropped, text)
        after["total"] -= 1
        _, dropped = compare(before, after)
        self.assertTrue(dropped)


if __name__ == "__main__":
    unittest.main()
