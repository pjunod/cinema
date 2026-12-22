import copy
import os
from pathlib import Path
import re
import unittest
from unittest import mock

from validation import native_restart
from validation.python_unit_receipts import ReceiptError


ROOT = Path(__file__).resolve().parents[2]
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
        self.assertEqual(native_restart.successful_run(FakeAPI(), 1, HEAD), 7)

    def test_any_other_run_is_refused(self):
        for change in ({"commit_sha": "b" * 40}, {"status": "failure"}, {"prettyref": "topic"},
                       {"trigger_event": "push"}, {"workflow_id": "ci.yml"}, {"repository": {"id": 2}}):
            with self.subTest(run=change):
                self.assertIsNone(native_restart.successful_run(FakeAPI({**RUN, **change}), 1, HEAD))
        for jobs in ([], [{**JOB, "status": "skipped"}], [{**JOB, "name": "other"}], [JOB, copy.copy(JOB)]):
            with self.subTest(jobs=jobs):
                self.assertIsNone(native_restart.successful_run(FakeAPI(jobs=jobs), 1, HEAD))

    def test_a_missing_run_fails_the_report_and_says_what_to_dispatch(self):
        env = {"GITHUB_SHA": HEAD, "GITHUB_API_URL": "http://forge.invalid/api/v1",
               "GITHUB_REPOSITORY": "noirr/plurx", "GITHUB_TOKEN": "fixture"}
        with mock.patch.object(native_restart.receipts, "API", return_value=FakeAPI(jobs=[])):
            with self.assertRaisesRegex(ReceiptError, "Dispatch it at this commit"):
                native_restart.require(env)

    def test_the_report_requires_the_run_before_it_merges(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")
        report = workflow.split("\n  rust_coverage_report:\n", 1)[1].split("\n  badge:\n", 1)[0]
        self.assertLess(report.index("python3 -m validation.native_restart"),
                        report.index("python3 -m validation.coverage_report"))

    def test_the_vm_job_runs_the_one_test_outside_a_container(self):
        workflow = (ROOT / ".forgejo/workflows/sharing-restart-native.yml").read_text(encoding="utf-8")
        self.assertIn("    name: " + native_restart.JOB + "\n", workflow)
        self.assertNotIn("container:", workflow)
        self.assertNotIn("continue-on-error", workflow)
        self.assertIn("scripts/require-test-count cargo test", workflow)
        self.assertIn("PLURX_EXPECT_TEST_COUNT=1", workflow)
        self.assertIn('_RUNNER="$PWD/scripts/sharing-restart-native"', workflow)
        self.assertTrue(os.access(ROOT / "scripts/sharing-restart-native", os.X_OK))
        name = re.search(r"sharing_separate_daemons\w+", workflow)[0]
        test = (ROOT / "crates/plurxd/tests/sharing_daemon_restart.rs").read_text(encoding="utf-8")
        self.assertIn(f"async fn {name}()", test)


if __name__ == "__main__":
    unittest.main()
