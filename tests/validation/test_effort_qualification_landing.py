"""`scripts/land` lands an effort promotion only on its exact-tree qualification receipt.

AGENTS.md's effort rules merge `effort/<project>` into `main` only after the
fast lane's gate passes *and* `ci.yml` wrote `effort-qualification-<pr>` for
the current `main`. Until 2026-12-09 `scripts/land` checked the gate alone, so
a green effort PR with no receipt (#2136) read as ready to land. These tests pin
what `--qualification-run` must prove and that a promotion head cannot land
without it. Since 2026-12-20 a `main` that moved past the qualified base keeps
the receipt (#2734); the base must still be in both `main` and the head.
"""

from __future__ import annotations

import hashlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile

from validation import effort_qualification_landing as gate
from validation import landing
from validation import python_unit_receipts as receipts
from validation import qualification
from validation import source_gate_landing


def git(root: Path, *args: str) -> str:
    return subprocess.run(("git", *args), cwd=root, check=True, text=True, capture_output=True).stdout.strip()


class Promotion:
    """A real repository whose effort head contains main, and a forge that ran its qualification."""

    def __init__(self, case: unittest.TestCase):
        directory = tempfile.TemporaryDirectory()
        case.addCleanup(directory.cleanup)
        self.root = root = Path(directory.name)
        git(root, "init", "-q", "-b", "main")
        for key, value in (("user.name", "Land Test"), ("user.email", "land@example.invalid"),
                           ("commit.gpgsign", "false")):
            git(root, "config", key, value)
        (root / ".forgejo" / "workflows").mkdir(parents=True)
        (root / ".forgejo" / "workflows" / "ci.yml").write_text("name: ci\n")
        git(root, "add", "-A")
        git(root, "commit", "-q", "-m", "chore: base")
        self.main = git(root, "rev-parse", "HEAD")
        git(root, "checkout", "-q", "-b", "effort/queue")
        (root / "queue.txt").write_text("queue\n")
        git(root, "add", "-A")
        git(root, "commit", "-q", "-m", "feat: queue")
        git(root, "merge", "-q", "--no-ff", "-m", "Merge main into effort/queue", "main")
        self.head = git(root, "rev-parse", "HEAD")
        self.tree = git(root, "rev-parse", "HEAD^{tree}")
        git(root, "checkout", "-q", "main")

        self.slug, self.branch, self.number, self.run_id = "example/cinema", "effort/queue", 19, 32
        self.pull = {"number": self.number, "state": "open", "merged": False,
                     "base": {"ref": "main", "repo": {"id": 8}},
                     "head": {"ref": self.branch, "sha": self.head, "repo": {"id": 8}}}
        self.main_tip = self.main
        self.run = {"id": self.run_id, "status": "success", "workflow_id": "ci.yml",
                    "trigger_event": "workflow_dispatch", "repository": {"id": 8},
                    "commit_sha": self.head, "prettyref": self.branch}
        self.inputs = {"promotion_pr": str(self.number), "promotion_head_sha": self.head,
                       "promotion_base_sha": self.main}
        job = {"status": "success", "attempt": 1, "repo_id": 8, "owner_id": 3, "run_id": self.run_id}
        self.gate = dict(job, name="Main promotion gate", id=77)
        self.jobs = [self.gate] + [dict(job, name=name, id=100 + index) for index, name in
                                   enumerate(source_gate_landing.JOB_NAMES.values())] + [
            dict(job, name="Rust unit verdict", id=190)] + [
            dict(job, name=f"package and smoke ({arch})", id=200 + index)
            for index, arch in enumerate(("amd64", "arm64"))]
        self.task = "pr_gate"
        self.record = {
            "schema": 1, "kind": "effort-qualification", "repository": self.slug,
            "pull_request": self.number, "head_ref": self.branch, "base_ref": "main",
            "head_sha": self.head, "base_sha": self.main, "tested_sha": self.head,
            "tested_tree": self.tree,
            "workflow_ref": f"{self.slug}/.forgejo/workflows/ci.yml@refs/heads/{self.branch}",
            "run_id": str(self.run_id), "run_attempt": "1",
            "jobs": dict.fromkeys(qualification.REQUIRED_JOBS, "success"),
            "retained_unit_evidence": None, "binding_mode": "authenticated-manual-promotion",
        }
        self.artifact_name = f"effort-qualification-{self.number}"
        self.api = Mock(root="https://forge.lan/api/v1/repos/" + self.slug)
        self.api.get.side_effect = self._get
        self.api.pages.side_effect = self._pages
        self.api.bytes.side_effect = self._bytes

    def _get(self, path):
        run = dict(self.run, event_payload=json.dumps({"ref": "refs/heads/" + self.branch, "inputs": self.inputs}))
        return {"": {"id": 8, "full_name": self.slug, "owner": {"id": 3}}, "/branches/main": {"commit": {"id": self.main_tip}},
                f"/pulls/{self.number}": self.pull, f"/actions/runs/{self.run_id}": run}[path]

    def _archive(self) -> bytes:
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr("qualification-receipt.json", json.dumps(self.record))
        return data.getvalue()

    def _pages(self, path):
        content = self._archive()
        artifact = {"name": self.artifact_name, "id": 45, "run_id": self.run_id, "expired": False,
                    "archive_download_url": self.api.root + "/actions/artifacts/45/zip",
                    "size_in_bytes": len(content)}
        return {f"/actions/runs/{self.run_id}/jobs": self.jobs,
                f"/actions/runs/{self.run_id}/artifacts": [artifact]}[path]

    def _bytes(self, path):
        content = self._archive()
        if path == "/actions/jobs/77/logs":
            return (f"2026-12-09T00:00:00.0Z received task 9 of job {self.task}, triggered by event: "
                    f"workflow_dispatch\n"
                    f"2026-12-09T00:10:00.0Z SHA256 hash of uploaded artifact zip is "
                    f"{hashlib.sha256(content).hexdigest()}\n"
                    f"2026-12-09T00:10:01.0Z Artifact effort-qualification-19 has been successfully uploaded! "
                    f"Final size is {len(content)} bytes. Artifact ID is 45\n").encode()
        assert path == "/actions/artifacts/45/zip"
        return content

    def verify(self, main: str | None = None):
        return gate.verify(self.api, self.number, self.head, main or self.main, self.root, self.run_id)


class VerifyCase(unittest.TestCase):
    def setUp(self):
        self.p = Promotion(self)

    def refused(self, pattern: str):
        with self.assertRaisesRegex(receipts.ReceiptError, pattern):
            self.p.verify()

    def test_a_receipt_bound_to_this_head_and_current_main_is_accepted(self):
        proof = self.p.verify()
        self.assertEqual((proof["run"], proof["job"], proof["head"], proof["base"], proof["tree"]),
                         (32, 77, self.p.head, self.p.main, self.p.tree))

    def later_main(self) -> str:
        git(self.p.root, "checkout", "-q", "main")
        (self.p.root / "later.txt").write_text("later\n")
        git(self.p.root, "add", "-A")
        git(self.p.root, "commit", "-q", "-m", "chore: later")
        return git(self.p.root, "rev-parse", "HEAD")

    def test_main_moving_past_the_qualified_base_keeps_the_receipt(self):
        # #2734, 2026-12-20: three landings in one afternoon each voided a
        # 2.5-hour qualification. A clean merge into a later main lands on it.
        later = self.later_main()
        self.p.main_tip = later
        proof = self.p.verify(later)
        self.assertEqual((proof["base"], proof["main"], proof["head"], proof["tree"]),
                         (self.p.main, later, self.p.head, self.p.tree))

    def test_the_landing_main_must_be_live_and_contain_the_qualified_base(self):
        self.p.main_tip = "e" * 40
        self.refused("no longer")
        self.p.main_tip = self.p.main
        self.p.inputs["promotion_base_sha"] = "e" * 40
        self.refused("is not in the history of main")
        self.p.inputs["promotion_base_sha"] = "main"
        self.refused("names no immutable promotion_base_sha")

    def test_a_run_of_another_head_does_not_qualify_this_one(self):
        self.p.run["commit_sha"] = "f" * 40
        self.refused("needs its own qualification")
        self.p.run["commit_sha"] = self.p.head
        self.p.inputs["promotion_head_sha"] = "f" * 40
        self.refused("was not dispatched for #19")

    def test_a_run_dispatched_for_another_pull_request_does_not_qualify(self):
        self.p.inputs["promotion_pr"] = "20"
        self.refused("was not dispatched for #19")

    def test_a_failed_run_or_gate_or_another_workflow_is_refused(self):
        for row, key, value, pattern in (
            (self.p.run, "status", "failure", "concluded 'failure'"),
            (self.p.run, "workflow_id", "main-fast-lane.yml", "not a ci.yml promotion dispatch"),
            (self.p.run, "trigger_event", "pull_request", "not a ci.yml promotion dispatch"),
            (self.p.gate, "status", "failure", "first-attempt 'Main promotion gate'"),
            (self.p.gate, "attempt", 2, "first-attempt 'Main promotion gate'"),
        ):
            with self.subTest(key=key, value=value):
                old = row[key]
                row[key] = value
                self.refused(pattern)
                row[key] = old

    def test_a_missing_or_foreign_artifact_is_refused(self):
        self.p.artifact_name = "effort-qualification-20"
        self.refused("Missing or ambiguous source-gate artifact: effort-qualification-19")

    def test_an_archive_the_gate_job_did_not_upload_is_refused(self):
        self.p.task = "check"
        self.refused("no original creator job")

    def test_recorded_job_results_must_be_the_forges_own(self):
        self.p.jobs[3]["status"] = "failure"
        self.refused("Recorded source-gate surface status differs")

    def test_the_workflow_ref_is_computed_not_read_from_the_receipt(self):
        self.p.record["workflow_ref"] = "example/cinema/.forgejo/workflows/other.yml@refs/heads/effort/queue"
        self.refused("does not describe")

    def test_a_receipt_that_does_not_describe_this_tree_is_refused(self):
        self.p.record["tested_tree"] = "0" * 40
        self.refused("does not describe")

    def test_a_receipt_with_a_failed_job_is_refused(self):
        self.p.record["jobs"]["cluster_daemon"] = "failure"
        self.refused("Recorded source-gate surface status differs")
        next(job for job in self.p.jobs if job["name"] == "cluster daemon contracts")["status"] = "failure"
        self.refused("lacks applicable successful evidence")

    def test_a_source_gate_receipt_is_not_an_effort_qualification(self):
        self.p.record["kind"] = "selected-pr-source-gate"
        self.refused("not an authenticated effort qualification")

    def test_a_head_that_does_not_contain_its_qualified_base_is_refused(self):
        later = self.later_main()
        self.p.main_tip = later
        self.p.inputs["promotion_base_sha"] = later
        with self.assertRaisesRegex(receipts.ReceiptError, "not an ancestor"):
            self.p.verify(later)

    def partition_rust(self, partitions=("core", "store", "daemon-0", "daemon-1", "daemon-2")):
        whole = next(job for job in self.p.jobs if job["name"] == "Rust unit and SQLite contracts")
        self.p.jobs.remove(whole)
        self.p.jobs[:] = [job for job in self.p.jobs if job["name"] != "Rust unit verdict"]
        legs = [dict(whole, name=f"Rust unit and SQLite contracts ({partition})", id=300 + index)
                for index, partition in enumerate(partitions)]
        self.p.jobs.extend(legs)
        return whole, legs

    def test_a_fanned_out_promotion_needs_the_verdict_of_its_unit_stage(self):
        verdict = next(job for job in self.p.jobs if job["name"] == "Rust unit verdict")
        self.assertEqual(self.p.verify()["run"], 32)
        verdict["status"] = "failure"
        self.refused("Recorded source-gate surface status differs")
        verdict.update(status="success", attempt=2)
        self.refused("execution identity differs")
        self.p.jobs.remove(verdict)
        self.refused("Missing or ambiguous required source-gate surface: Rust unit verdict")
        # These two kinds of run execute the unit tests inside the Rust job.
        self.p.inputs["workspace_rust_evidence"] = "{}"
        self.assertEqual(self.p.verify()["run"], 32)
        del self.p.inputs["workspace_rust_evidence"]
        self.p.jobs.append(dict(verdict, name=gate.COVERAGE_JOB, attempt=1, id=191))
        self.assertEqual(self.p.verify()["run"], 32)
        self.p.jobs[-1]["status"] = "skipped"
        self.refused("Missing or ambiguous required source-gate surface: Rust unit verdict")

    def test_the_coverage_job_is_one_that_ci_runs_for_a_measured_promotion(self):
        workflow = (Path(__file__).resolve().parents[2] / ".forgejo/workflows/ci.yml").read_text()
        job = workflow.split(f"    name: {gate.COVERAGE_JOB}\n")
        self.assertEqual(len(job), 2)
        self.assertIn("measure_coverage == 'true'", job[1].split("    steps:", 1)[0])

    def test_a_promotion_run_on_the_retired_rust_partitions_still_qualifies(self):
        # A head from before 2026-12-26 ran Rust as five matrix legs; its gate
        # job verified their receipts before recording.
        _, legs = self.partition_rust()
        self.assertEqual(self.p.verify()["run"], 32)
        legs[2]["status"] = "failure"
        self.refused("Recorded source-gate surface status differs")
        legs[2]["status"] = "success"
        legs[2]["attempt"] = 2
        self.refused("execution identity differs")

    def test_partitioned_rust_must_be_exactly_the_official_set(self):
        whole, legs = self.partition_rust()
        self.p.jobs.remove(legs[-1])
        self.refused("Missing or ambiguous required source-gate surface: Rust unit")
        self.p.jobs.append(legs[-1])
        self.p.jobs.append(whole)
        self.refused("Missing or ambiguous required source-gate surface: Rust unit")
        self.p.jobs.remove(whole)
        self.p.jobs.append(dict(legs[0], name="Rust unit and SQLite contracts (daemon-3)", id=399))
        self.refused("Missing or ambiguous required source-gate surface: Rust unit")
        self.p.jobs.pop()
        self.p.jobs.append(dict(legs[0], id=398))
        self.refused("Missing or ambiguous required source-gate surface: Rust unit")

    def test_skipped_partition_legs_need_retained_rust_units(self):
        _, legs = self.partition_rust()
        for leg in legs:
            leg["status"] = "skipped"
        self.p.record["jobs"]["rust"] = "skipped"
        self.refused("lacks applicable successful evidence")
        self.p.record["retained_unit_evidence"] = {
            "version": 1, "candidate_sha": self.p.head, "base_sha": self.p.main, "pull_request": 19,
            "sha256": "a" * 64, "attestation_comments": [1], "attachment_id": 5, "attachment_uuid": "u",
            "lanes": {"rust": {"mode": "retained-unit-evidence"}}}
        self.assertEqual(self.p.verify()["run"], 32)

    def test_retained_rust_units_qualify_a_promotion_whose_rust_job_was_skipped(self):
        self.p.record["jobs"]["rust"] = "skipped"
        self.p.record["retained_unit_evidence"] = {
            "version": 1, "candidate_sha": self.p.head, "base_sha": self.p.main, "pull_request": 19,
            "sha256": "a" * 64, "attestation_comments": [1], "attachment_id": 5, "attachment_uuid": "u",
            "lanes": {"rust": {"mode": "retained-unit-evidence"}}}
        next(job for job in self.p.jobs if job["name"] == "Rust unit and SQLite contracts")["status"] = "skipped"
        self.assertEqual(self.p.verify()["run"], 32)
        self.p.record["retained_unit_evidence"] = None
        self.refused("lacks applicable successful evidence")

    def test_an_ordinary_branch_is_not_a_promotion(self):
        self.p.pull["head"]["ref"] = "fix/queue"
        self.refused("not an effort/")


class LandingCase(unittest.TestCase):
    """`landing.prepare` asks for the receipt exactly when the head is a promotion branch."""

    def setUp(self):
        self.p = Promotion(self)
        self.said: list[str] = []
        self.forge = Mock()
        self.forge.statuses.return_value = [{"context": landing.GATE_CONTEXT, "status": "success", "creator": None,
                                             "updated_at": "2026-12-09T00:00:00Z", "id": 1}]
        self.forge.lane_runs.side_effect = lambda head: [{
            "id": 9, "workflow_id": "main-fast-lane.yml", "event": "pull_request", "commit_sha": head,
            "event_payload": json.dumps({"number": self.p.number, "action": "label_updated", "pull_request": {
                "number": self.p.number, "draft": False, "labels": [{"name": "lane"}]}})}]
        self.forge.run_jobs.return_value = [{"id": 90, "run_id": 9, "name": "Main promotion gate", "status": "success"}]
        self.forge.effort_qualification.side_effect = (
            lambda number, head, main, root, run_id: landing_proof(self.p, number, head, main, root, run_id))
        self.pull = dict(self.p.pull, title="feat(queue): promote the queue effort", body="",
                         html_url="https://forge.lan/example/cinema/pulls/19")
        # The corrective-history audit needs a real catalog; tests/operations/test_land.py covers it.
        audit = patch.object(landing, "bookkeeping", return_value=((), ()))
        audit.start()
        self.addCleanup(audit.stop)

    def prepare(self, **kwargs):
        return landing.prepare(self.forge, self.pull, self.p.number, self.p.head, self.p.root,
                               lambda _number: (self.p.main, self.p.head), say=self.said.append, **kwargs)

    def test_a_green_promotion_head_without_a_named_qualification_run_is_refused(self):
        with self.assertRaisesRegex(landing.LandRefused, r"--qualification-run <run>"):
            self.prepare()
        self.forge.effort_qualification.assert_not_called()

    def test_an_integration_branch_is_a_promotion_too(self):
        self.pull["head"] = dict(self.pull["head"], ref="integration/queue-into-main")
        with self.assertRaisesRegex(landing.LandRefused, "qualification receipt"):
            self.prepare()

    def test_a_promotion_branch_with_unusual_characters_is_still_a_promotion(self):
        for branch in ("effort/a+b", "effort/café", "integration/a@b-into-main"):
            with self.subTest(branch=branch):
                self.pull["head"] = dict(self.pull["head"], ref=branch)
                with self.assertRaisesRegex(landing.LandRefused, "names no qualification receipt"):
                    self.prepare()

    def test_an_unexpected_forge_answer_is_a_refusal_not_a_traceback(self):
        forge = landing.Forge("http://forge.lan", "example/cinema", "token")
        for error in (KeyError("event_payload"), qualification.QualificationError("no tree"), TypeError("x")):
            with self.subTest(error=error), patch.object(gate, "verify", side_effect=error):
                with self.assertRaisesRegex(landing.LandRefused, "Effort qualification receipt refused"):
                    forge.effort_qualification(19, self.p.head, self.p.main, self.p.root, 32)

    def test_a_named_run_whose_receipt_verifies_lands_with_no_untested_trailer(self):
        _subject, message, _lines, main = self.prepare(qualification_run=self.p.run_id)
        self.assertEqual(main, self.p.main)
        self.assertNotIn(landing.UNTESTED_TRAILER, message)
        self.forge.effort_qualification.assert_called_once_with(
            self.p.number, self.p.head, self.p.main, self.p.root, self.p.run_id)
        self.assertTrue(any("Verified ci / effort qualification" in line for line in self.said))

    def test_a_named_run_whose_receipt_fails_is_refused_naming_why(self):
        self.p.inputs["promotion_base_sha"] = "e" * 40
        with self.assertRaisesRegex(landing.LandRefused, "is not in the history of main"):
            self.prepare(qualification_run=self.p.run_id)

    def test_an_ordinary_head_may_not_name_a_qualification_run(self):
        self.pull["head"] = dict(self.pull["head"], ref="feat/queue")
        with self.assertRaisesRegex(landing.LandRefused, "only an effort/"):
            self.prepare(qualification_run=self.p.run_id)

    def test_the_fast_lane_gate_is_still_required_for_a_promotion(self):
        self.forge.statuses.return_value = []
        with self.assertRaisesRegex(landing.LandRefused, "has not passed"):
            self.prepare(qualification_run=self.p.run_id)

    def test_an_owner_ordered_waiver_is_warned_and_recorded_even_over_a_green_gate(self):
        _subject, message, _lines, _main = self.prepare(untested="Paul ordered it")
        self.assertIn(f"{landing.UNTESTED_TRAILER}: Paul ordered it", message)
        self.assertTrue(any("UNQUALIFIED EFFORT PROMOTION" in line for line in self.said))
        self.forge.effort_qualification.assert_not_called()

    def test_an_ordinary_head_is_untouched_by_the_receipt_rule(self):
        self.pull["head"] = dict(self.pull["head"], ref="feat/queue")
        _subject, message, _lines, _main = self.prepare(untested="Paul ordered it")
        self.assertNotIn(landing.UNTESTED_TRAILER, message)
        self.forge.effort_qualification.assert_not_called()

    def test_both_exact_tree_proofs_at_once_are_refused(self):
        with self.assertRaisesRegex(landing.LandRefused, "two different exact-tree proofs"):
            self.prepare(qualification_run=self.p.run_id, source_gate_run=4)

    def test_the_command_line_refuses_two_exact_tree_proofs_or_a_non_positive_run(self):
        for argv in (["19", "--head", "a" * 40, "--qualification-run", "0"],
                     ["19", "--head", "a" * 40, "--qualification-run", "3", "--source-gate-run", "4"],
                     ["19", "--head", "a" * 40, "--qualification-run", "3", "--accept-untested", "why"]):
            with self.subTest(argv=argv):
                self.assertEqual(landing.main_land(argv), 2)


def landing_proof(p, number, head, main, root, run_id):
    try:
        return gate.verify(p.api, number, head, main, root, run_id)
    except receipts.ReceiptError as error:
        raise landing.LandRefused("Effort qualification receipt refused: " + str(error)) from error


if __name__ == "__main__":
    unittest.main()
