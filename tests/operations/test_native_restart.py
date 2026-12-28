import copy
import json
import os
from pathlib import Path
import re
import tempfile
import unittest
from unittest import mock

from validation import native_restart
from validation.python_unit_receipts import ReceiptError


ROOT = Path(__file__).resolve().parents[2]
# What CI Fleet reads as a repository file (LOCAL_SCRIPT in its cifleet/vm_content.py). It refuses a
# run that names one its policy does not pin, and takes a shell path such as "$bin/cargo" for one.
FLEET_LOCAL_REFERENCE = re.compile(
    r"(?<![\w/.-])(?:\./)?((?:scripts|tools|bin|ci|deploy|\.github|\.forgejo)/[\w./-]+)")
HEAD = "a" * 40
RUN = {"id": 7, "commit_sha": HEAD, "workflow_id": "sharing-restart-native.yml", "status": "success",
       "trigger_event": "workflow_dispatch", "prettyref": "main", "repository": {"id": 1}}
JOB = {"id": 9, "name": "native sharing daemon restart", "status": "success", "run_id": 7, "repo_id": 1}


class FakeAPI:
    def __init__(self, run=RUN, jobs=(JOB,)):
        self.run, self.jobs = run, list(jobs)

    def get(self, path):
        return {"id": 1, "full_name": "noirr/plurx"} if path == "" else self.run

    def pages(self, path, query=None, field=None):
        if path == "/actions/runs":
            assert query == {"workflow_id": "sharing-restart-native.yml", "head_sha": HEAD}
            return [self.run]
        return self.jobs


class NativeRestartCase(unittest.TestCase):
    def test_a_passed_main_run_at_the_qualified_commit_is_accepted(self):
        self.assertEqual(native_restart.matching_run(FakeAPI(), 1, HEAD), 7)

    def test_any_other_run_is_refused(self):
        for change in ({"commit_sha": "b" * 40}, {"status": "failure"}, {"prettyref": "topic"},
                       {"trigger_event": "push"}, {"workflow_id": "ci.yml"}, {"repository": {"id": 2}}):
            with self.subTest(run=change):
                self.assertIsNone(native_restart.matching_run(FakeAPI({**RUN, **change}), 1, HEAD))
        for jobs in ([], [{**JOB, "status": "skipped"}], [{**JOB, "name": "other"}], [JOB, copy.copy(JOB)]):
            with self.subTest(jobs=jobs):
                self.assertIsNone(native_restart.matching_run(FakeAPI(jobs=jobs), 1, HEAD))

    def test_a_missing_run_fails_the_report_and_says_what_to_dispatch(self):
        env = {"GITHUB_SHA": HEAD, "GITHUB_REF": "refs/heads/main", "GITHUB_API_URL": "http://forge.invalid/api/v1",
               "GITHUB_REPOSITORY": "noirr/plurx", "GITHUB_TOKEN": "fixture"}
        with mock.patch.object(native_restart.receipts, "API", return_value=FakeAPI(jobs=[])):
            with self.assertRaisesRegex(ReceiptError, "Dispatch it on main"):
                native_restart.require(env)

    def test_enrollment_accepts_a_run_under_way_and_the_report_does_not(self):
        env = {"GITHUB_SHA": HEAD, "GITHUB_REF": "refs/heads/main", "GITHUB_API_URL": "http://forge.invalid/api/v1",
               "GITHUB_REPOSITORY": "noirr/plurx", "GITHUB_TOKEN": "fixture"}
        for status in ("waiting", "blocked", "running", "failure", "cancelled"):
            api = FakeAPI({**RUN, "status": status}, [{**JOB, "status": status}])
            with self.subTest(status=status), mock.patch.object(native_restart.receipts, "API", return_value=api):
                if status in native_restart.PENDING:
                    self.assertEqual(native_restart.require(env, enrolling=True), 7)
                else:
                    with self.assertRaisesRegex(ReceiptError, "passed or running"):
                        native_restart.require(env, enrolling=True)
                with self.assertRaisesRegex(ReceiptError, "No passed"):
                    native_restart.require(env)

    def test_an_unmerged_head_is_refused_without_asking_for_an_impossible_run(self):
        with self.assertRaisesRegex(ReceiptError, "only on main"):
            native_restart.require({"GITHUB_SHA": HEAD, "GITHUB_REF": "refs/heads/effort/topic"})

    def test_the_run_is_recorded_beside_the_measurement(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "receipt.json"
            path.write_text('{"schema": 1}')
            native_restart.record(7, path)
            self.assertEqual(json.loads(path.read_text()), {
                "schema": 1, "native_restart": {"workflow": "sharing-restart-native.yml", "run": 7}})

    def test_the_run_is_required_before_measuring_and_before_the_receipt_is_kept(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")
        report = workflow.split("\n  rust_coverage_report:\n", 1)[1].split("\n  badge:\n", 1)[0]
        self.assertLess(report.index("python3 -m validation.native_restart target/coverage-report/receipt.json"),
                        report.index("name: Keep the complete coverage receipt"))
        scope = workflow.split("\n  scope:\n", 1)[1].split("\n  mobile_version:\n", 1)[0]
        enrolled = scope.split("- name: Require the native sharing restart run before measuring\n", 1)[1]
        self.assertTrue(enrolled.startswith("        if: steps.coverage.outputs.measure == 'true'\n"))
        self.assertIn("run: python3 -m validation.native_restart\n", enrolled.split("- name:", 1)[0])

    def test_the_vm_job_runs_the_one_test_outside_a_container(self):
        workflow = (ROOT / ".forgejo/workflows/sharing-restart-native.yml").read_text(encoding="utf-8")
        self.assertIn("    name: " + native_restart.JOB + "\n", workflow)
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
