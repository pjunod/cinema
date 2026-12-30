import os
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[2]
# What CI Fleet reads as a repository file (LOCAL_SCRIPT in its cifleet/vm_content.py). It refuses a
# run that names one its policy does not pin, and takes a shell path such as "$bin/cargo" for one.
FLEET_LOCAL_REFERENCE = re.compile(
    r"(?<![\w/.-])(?:\./)?((?:scripts|tools|bin|ci|deploy|\.github|\.forgejo)/[\w./-]+)")


class NativeRestartCase(unittest.TestCase):
    def test_coverage_does_not_wait_for_the_vm_job(self):
        # The test adds no coverage data, and its one-job VM may have no machine for days.
        for name in ("ci.yml", "coverage.yml"):
            workflow = (ROOT / ".forgejo/workflows" / name).read_text(encoding="utf-8")
            self.assertNotRegex(workflow, r"native_restart|sharing-restart-native")

    def test_the_vm_job_runs_the_one_test_outside_a_container(self):
        workflow = (ROOT / ".forgejo/workflows/sharing-restart-native.yml").read_text(encoding="utf-8")
        self.assertIn("    name: native sharing daemon restart\n", workflow)
        self.assertNotIn("container:", workflow)
        self.assertNotIn("continue-on-error", workflow)
        self.assertIn("scripts/require-test-count cargo test", workflow)
        self.assertIn("PLURX_EXPECT_TEST_COUNT=1", workflow)
        # The fleet policy pins exactly these files, so the job may use no others.
        self.assertNotRegex(workflow, r"uses: \./|\bmake\b")
        self.assertEqual(set(FLEET_LOCAL_REFERENCE.findall(workflow)),
                         {"scripts/require-test-count", "scripts/sharing-restart-native"})
        self.assertLess(workflow.index("Prove the guest can run"), workflow.index("cargo test"))
        self.assertIn('_RUNNER="$PWD/scripts/sharing-restart-native"', workflow)
        self.assertTrue(os.access(ROOT / "scripts/sharing-restart-native", os.X_OK))
        name = re.search(r"sharing_separate_daemons\w+", workflow)[0]
        test = (ROOT / "crates/plurxd/tests/sharing_daemon_restart.rs").read_text(encoding="utf-8")
        self.assertIn(f"async fn {name}()", test)

    def test_the_vm_job_installs_rust_only_from_the_allowed_host(self):
        workflow = (ROOT / ".forgejo/workflows/sharing-restart-native.yml").read_text(encoding="utf-8")
        steps = "\n".join(line for line in workflow.splitlines() if not line.lstrip().startswith("#"))
        # The fleet's proxy answers 403 for sh.rustup.rs, which this action needs in a guest without rustup.
        self.assertNotIn("sh.rustup.rs", steps)
        self.assertNotIn("rust-toolchain@", steps)
        self.assertRegex(steps, r"https://static\.rust-lang\.org/rustup/archive/[\d.]+/x86_64-unknown-linux-gnu/rustup-init\n")
        self.assertRegex(steps, r"RUSTUP_SHA256: [0-9a-f]{64}\n")
        self.assertLess(steps.index("sha256sum -c -"), steps.index('"$installer" -y'))
        self.assertLess(steps.index("toolchain install"), steps.index("cargo test"))


if __name__ == "__main__":
    unittest.main()
