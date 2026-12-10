"""scripts/plurxd-split test-support: which cfg(test) helpers cross subsystems."""

from __future__ import annotations

import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

from plurxd_split.test_support import inventory  # noqa: E402

FILES = {
    "main.rs": "mod state;\nmod http;\nmod transcode;\n",
    "state.rs": """
        pub struct AppState;
        impl AppState {
            pub fn live() -> Self { AppState }
            #[cfg(test)]
            pub fn for_test() -> Self { AppState }
        }
        #[cfg(test)]
        impl AppState {
            pub(crate) fn seed_fixture(&self) {}
        }
        #[cfg(test)]
        pub(crate) fn test_dirs() {}
        #[cfg(not(test))]
        pub(crate) fn twin() {}
        #[cfg(test)]
        pub(crate) fn twin() {}
        #[cfg(test)]
        macro_rules! assert_state { () => {}; }
        """,
    "http.rs": """
        #[cfg(test)]
        mod tests {
            use crate::state::{test_dirs, AppState};
            #[test]
            fn t() {
                let s = AppState::for_test();
                s.seed_fixture();
                test_dirs();
                crate::state::twin();
                let r: Result<u8, ()> = Ok(1);
                r.expect("std, not ours");
            }
        }
        pub fn serve() { let _ = crate::state::AppState::live(); }
        """,
    "transcode.rs": """
        #[cfg(test)]
        fn helper() { crate::state::test_dirs(); }
        pub fn run() { let r: Option<u8> = None; r.expect("prod call"); }
        """,
}


class TestSupportTest(unittest.TestCase):
    def test_cross_subsystem_helpers(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "src"
            for rel, body in FILES.items():
                (src / rel).parent.mkdir(parents=True, exist_ok=True)
                (src / rel).write_text(textwrap.dedent(body))
            data = inventory(src)
        helpers = {r["helper"]: r for r in data["helpers"]}
        self.assertEqual(helpers["state" "::test_dirs"]["used_by"], {"http": 2, "transcode": 1})
        self.assertIn("state::AppState::for_test", helpers)
        self.assertIn("state::AppState::seed_fixture", helpers)  # a method call, found by name
        self.assertNotIn("state" "::twin", helpers)  # has a cfg(not(test)) twin
        self.assertNotIn("state::AppState::live", helpers)  # production code
        self.assertEqual(
            {(p["defined_in"], p["used_by"]) for p in data["pairs"]}, {("state", "http"), ("state", "transcode")}
        )


if __name__ == "__main__":
    unittest.main()
