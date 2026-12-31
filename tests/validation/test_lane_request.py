"""The requested lane (docs/ci/REQUESTED-LANE.md, validation/lane_request.py)."""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from validation.lane_request import LABEL_ACTIONS, family, requested, scope  # noqa: E402

WORKFLOW = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
SCOPE_LINES = ["rust=true", "apple=false", "web_layout=true", "docs_only=false"]
HEAVY = ("preflight", "worker_control_proof", "rust_units", "apple_compile", "apple_receipts")
CHEAP = ("rust_compile", "web_compile", "android_compile")


def AFFECTED(payload):
    return True


def UNAFFECTED(payload):
    return False


def event(action="label_updated", labels=("lane",), draft=False, body=""):
    return {"action": action, "number": 7,
            "pull_request": {"number": 7, "draft": draft, "body": body,
                             "labels": [{"id": index, "name": name} for index, name in enumerate(labels)]}}


def job_block(name: str) -> str:
    match = re.search(rf"(?ms)^  {re.escape(name)}:\n.*?(?=^  [a-z_]+:\n|\Z)", WORKFLOW)
    assert match, name
    return match.group(0)


def condition(job: str) -> str:
    block = job_block(job)
    match = re.search(r"(?m)^    if: >-\n((?:      .*\n)+)", block) or re.search(r"(?m)^    if: (.+)\n", block)
    return " ".join(match.group(1).split())


class RequestedCase(unittest.TestCase):
    def test_a_lane_label_event_on_a_ready_pr_is_the_request(self):
        # Forgejo's payload action is label_updated; labeled is the GitHub spelling.
        for action in ("label_updated", "labeled"):
            self.assertTrue(requested(event(action)), action)
            self.assertTrue(requested(event(action, labels=("hold", "lane"))), action)

    def test_pushes_drafts_and_other_labels_request_nothing(self):
        for case in (event("synchronized"), event("synchronize"), event("opened"),
                     event("ready_for_review"), event("reopened"),
                     event(labels=()), event(labels=("hold",)), event(labels=("Lane",)),
                     event(draft=True), event("label_cleared", labels=()), event("unlabeled"),
                     {"action": "label_updated", "pull_request": None}, {}, None):
            self.assertFalse(requested(case), case)

    def test_a_payload_without_draft_is_not_ready(self):
        case = event()
        del case["pull_request"]["draft"]
        self.assertFalse(requested(case))

    def test_scope_passes_surfaces_through_and_adds_the_request(self):
        out = dict(line.split("=", 1) for line in scope(SCOPE_LINES, event(), AFFECTED))
        self.assertEqual(out["lane_requested"], "true")
        self.assertEqual((out["rust"], out["apple"], out["web_layout"]), ("true", "false", "true"))
        for output in ("preflight", "worker_control", "rust_units"):
            self.assertEqual(out[output], "true")
        cheap = dict(line.split("=", 1) for line in scope(SCOPE_LINES, event("synchronized"), AFFECTED))
        self.assertEqual(cheap["lane_requested"], "false")
        self.assertEqual({k: v for k, v in cheap.items() if k != "lane_requested"},
                         {k: v for k, v in out.items() if k != "lane_requested"})

    def test_a_requested_run_always_selects_preflight(self):
        # The gate accepts skipped jobs; a scope that switched preflight off would
        # otherwise skip every job behind it and still go green.
        lines = SCOPE_LINES + ["preflight=false", "worker_control=true", "rust_units=false"]
        out = dict(line.split("=", 1) for line in scope(lines, event(), UNAFFECTED))
        self.assertEqual((out["preflight"], out["rust_units"]), ("true", "true"))

    def test_the_worker_proof_follows_its_inputs_not_the_upstream_line(self):
        # The gate requires the proof exactly when this says `true`
        # (validation/worker_control_scope.py; every uncertainty is `true`).
        for upstream in ([], ["worker_control=true"], ["worker_control=false"]):
            with self.subTest(upstream=upstream):
                for selected, expected in ((AFFECTED, "true"), (UNAFFECTED, "false")):
                    out = dict(line.split("=", 1) for line in scope(SCOPE_LINES + upstream, event(), selected))
                    self.assertEqual(out["worker_control"], expected)
        seen = []
        scope(SCOPE_LINES, event(), lambda payload: seen.append(payload) or True)
        self.assertEqual(seen, [event()])

    def test_by_default_a_payload_without_shas_selects_the_worker_proof(self):
        out = dict(line.split("=", 1) for line in scope(SCOPE_LINES, event()))
        self.assertEqual(out["worker_control"], "true")

    def test_the_gate_requires_the_requested_preflight_and_structure_to_pass(self):
        self.assertIn('if [ "$PREFLIGHT_RESULT" != success ]', job_block("promotion_gate"))
        self.assertIn('if [ "$STRUCTURE_RESULT" != success ]', job_block("promotion_gate"))

    def test_the_command_writes_github_output_lines(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "event.json"
            path.write_text(json.dumps(event()))
            result = subprocess.run([sys.executable, "-m", "validation.lane_request", "scope"], cwd=ROOT,
                                    input="\n".join(SCOPE_LINES), text=True, capture_output=True, check=True,
                                    env={**os.environ, "GITHUB_EVENT_PATH": str(path)})
        self.assertIn("lane_requested=true", result.stdout.splitlines())
        self.assertIn("rust=true", result.stdout.splitlines())


def batch_event(labels=("lane-apple",), ref="lane-batch/b-7", **options):
    payload = event(labels=labels, **options)
    payload["pull_request"]["head"] = {"ref": ref}
    return payload


class FamilyCase(unittest.TestCase):
    """A combined run of the Apple job alone (docs/ci/REQUESTED-LANE.md, "Job families")."""

    COMPILE = ["rust=true", "web_layout=true", "android_jvm=true", "apple=true", "desktop_macos=false"]

    def test_only_a_ready_batch_pull_request_with_the_family_label_alone_asks_for_it(self):
        self.assertEqual(family(batch_event()), "apple")
        self.assertEqual(family(batch_event(labels=("infra", "lane-apple"))), "apple")
        for payload in (batch_event(ref="claude/x"), batch_event(labels=("lane-apple", "lane")),
                        batch_event(labels=()), batch_event(draft=True), batch_event(action="synchronized"),
                        event(labels=("lane-apple",)), {}, None,
                        {"action": "label_updated", "pull_request": None}):
            with self.subTest(payload=payload):
                self.assertEqual(family(payload), "")

    def test_two_family_labels_ask_for_none(self):
        from validation import lane_request
        with mock.patch.dict(lane_request.FAMILY_LABELS, {"lane-other": "other"}):
            self.assertEqual(family(batch_event(labels=("lane-other",))), "other")
            for labels in (("lane-apple", "lane-other"), ("lane-other", "lane-apple"), ("lane-apple", "lane-apple")):
                self.assertEqual(family(batch_event(labels=labels)), "")

    def test_the_gate_reads_the_results_of_the_jobs_it_names(self):
        block = job_block("family_gate")
        self.assertEqual(dict(re.findall(r"^          ([A-Z_]+): \$\{\{ (.*) \}\}$", block, re.M)), {
            "PAPERWORK_RESULT": "needs.paperwork.result", "SCOPE_RESULT": "needs.scope.result",
            "STRUCTURE_RESULT": "needs.structure.result", "APPLE_RESULT": "needs.apple_compile.result",
            "APPLE_RECEIPTS_RESULT": "needs.apple_receipts.result",
            "APPLE_ALL_ADOPTED": "needs.apple_receipts.outputs.all_adopted"})
        self.assertIn("\n    needs: [paperwork, scope, structure, apple_compile, apple_receipts]\n", block)
        self.assertIn("always()", condition("family_gate"))
        self.assertNotIn("continue-on-error", block)
        self.assertIn("\n    name: Apple compile and native TV navigation\n", job_block("apple_compile"))

    def test_a_family_run_keeps_the_apple_surfaces_and_switches_every_other_off(self):
        values = dict(line.split("=", 1) for line in scope(["a line of prose", *self.COMPILE], batch_event(), AFFECTED))
        self.assertEqual((values.pop("lane_family"), values.pop("lane_requested"), values.pop("apple")),
                         ("apple", "true", "true"))
        self.assertEqual(set(values.values()), {"false"}, values)
        self.assertIn("rust_units", values)
        self.assertIn("preflight", values)

    def test_the_label_on_an_ordinary_branch_changes_nothing(self):
        plain = scope(self.COMPILE, batch_event(ref="claude/x", labels=()), AFFECTED)
        self.assertEqual(scope(self.COMPILE, batch_event(ref="claude/x"), AFFECTED), plain)

    def test_a_requested_run_is_never_a_family_run_and_the_reverse(self):
        for payload in (batch_event(), batch_event(labels=("lane", "lane-apple"))):
            values = dict(line.split("=", 1) for line in scope(self.COMPILE, payload, AFFECTED))
            self.assertEqual(values["lane_family"] == "", requested(payload))

    def test_a_family_run_can_never_open_the_promotion_gate(self):
        self.assertIn("needs.scope.outputs.lane_family == ''", condition("promotion_gate"))
        self.assertIn("needs.scope.outputs.lane_family == 'apple'", condition("family_gate"))
        self.assertIn("lane_family: ${{ steps.scope.outputs.lane_family }}", job_block("scope"))

    def test_the_label_starts_the_workflow_only_on_a_batch_branch(self):
        self.assertRegex(" ".join(condition("paperwork").split()),
                         r"contains\(github\.event\.pull_request\.labels\.\*\.name, 'lane-apple'\) && "
                         r"startsWith\(github\.event\.pull_request\.head\.ref, 'lane-batch/'\)")

    def gate(self, **change) -> int:
        block = job_block("family_gate")
        script = textwrap.dedent(block.split("        run: |\n", 1)[1].split("      - name:", 1)[0])
        env = {"PAPERWORK_RESULT": "success", "SCOPE_RESULT": "success", "STRUCTURE_RESULT": "success",
               "APPLE_RESULT": "success", "APPLE_RECEIPTS_RESULT": "success", "APPLE_ALL_ADOPTED": "false", **change}
        self.assertEqual(set(re.findall(r"^          ([A-Z_]+):", block, re.M)), set(env))
        return subprocess.run(["bash", "-e", "-c", script], env={**os.environ, **env}, capture_output=True).returncode

    def test_the_family_gate_passes_only_on_apple_work_that_ran_or_was_adopted(self):
        self.assertEqual(self.gate(), 0)
        self.assertEqual(self.gate(APPLE_RESULT="skipped", APPLE_ALL_ADOPTED="true"), 0)
        for change in ({"APPLE_RESULT": "failure"}, {"APPLE_RESULT": "cancelled"}, {"APPLE_RESULT": "skipped"},
                       {"APPLE_RESULT": "skipped", "APPLE_RECEIPTS_RESULT": "failure", "APPLE_ALL_ADOPTED": "true"},
                       {"APPLE_RESULT": "skipped", "APPLE_RECEIPTS_RESULT": "skipped", "APPLE_ALL_ADOPTED": ""},
                       {"APPLE_RESULT": ""}, {"PAPERWORK_RESULT": "failure"}, {"SCOPE_RESULT": "skipped"},
                       {"STRUCTURE_RESULT": "failure"}):
            with self.subTest(change=change):
                self.assertNotEqual(self.gate(**change), 0)


class WorkflowCase(unittest.TestCase):
    def test_label_events_start_the_workflow(self):
        types = re.search(r"(?m)^    types: \[(.*)\]$", WORKFLOW).group(1).split(", ")
        self.assertIn("labeled", types)
        for kept in ("opened", "synchronize", "reopened", "ready_for_review"):
            self.assertIn(kept, types)
        self.assertTrue(LABEL_ACTIONS >= {"labeled", "label_updated"})

    def test_the_scope_step_decides_the_request(self):
        block = job_block("scope")
        self.assertIn("python3 -m validation.lane_request scope", block)
        self.assertIn("set -euo pipefail", block)
        self.assertIn("lane_requested: ${{ steps.scope.outputs.lane_requested }}", block)

    def test_a_label_event_without_lane_costs_nothing(self):
        guard = condition("paperwork")
        self.assertIn("github.event.action != 'labeled' && github.event.action != 'label_updated'", guard)
        self.assertIn("contains(github.event.pull_request.labels.*.name, 'lane')", guard)
        # Every other job sits behind paperwork and scope.
        self.assertIn("needs: paperwork", job_block("scope"))

    def test_heavy_jobs_run_only_on_the_request(self):
        for job in HEAVY:
            with self.subTest(job=job):
                self.assertIn("needs.scope.outputs.lane_requested == 'true'", condition(job))
        self.assertIn("needs.scope.outputs.preflight == 'true'", condition("preflight"))
        self.assertIn("needs.scope.outputs.worker_control == 'true'", condition("worker_control_proof"))
        self.assertIn("needs.scope.outputs.apple == 'true'", condition("apple_compile"))
        for job in ("rust_units", "apple_compile", "apple_receipts"):
            self.assertIn("needs.structure.result == 'success'", condition(job))
            self.assertNotIn("needs.preflight", condition(job))
        suite = re.search(r"(?ms)- name: Run every Node web and playback test\n(.*?)\n      - ", job_block("web_compile"))
        self.assertIn("if: needs.scope.outputs.lane_requested == 'true'", suite.group(1))

    def test_cheap_jobs_run_on_every_ready_push_and_wait_only_for_the_structural_gate(self):
        for job, output in zip(CHEAP, ("rust", "web_layout", "android_jvm")):
            with self.subTest(job=job):
                text = condition(job)
                self.assertIn("!cancelled()", text)
                self.assertIn("needs.scope.result == 'success'", text)
                self.assertIn(f"needs.scope.outputs.{output} == 'true'", text)
                self.assertIn("needs.structure.result == 'success'", text)
                self.assertNotIn("needs.preflight", text)

    def test_the_promotion_gate_is_the_requested_run_alone(self):
        self.assertIn("needs.scope.outputs.lane_requested == 'true'", condition("promotion_gate"))
        self.assertIn("always()", condition("promotion_gate"))

    def test_the_merge_train_is_gone(self):
        for text in ("MERGE_TRAIN", "merge_train", "train_selected", "run_lane", "train_tests"):
            self.assertNotIn(text, WORKFLOW)
        self.assertNotIn("inputs.tests", (ROOT / ".forgejo/workflows/rust-units.yml").read_text())

    def test_one_run_per_pr_and_a_push_cancels_it(self):
        self.assertIn("group: main-fast-lane-${{ github.event.pull_request.number }}", WORKFLOW)
        self.assertIn("cancel-in-progress: true", WORKFLOW)

    def test_a_pr_head_is_never_fixed_in_place(self):
        paperwork = job_block("paperwork")
        # PR heads stay immutable in Actions; publication is external.
        self.assertNotIn("scripts/paperwork-fix", paperwork)
        self.assertNotRegex(paperwork, r"(?m)^\s*git[^\n]*\b(?:push|commit)\b")
        self.assertNotIn("secrets.PAPERWORK_PUSH_TOKEN", paperwork)
        self.assertIn("publication is external", paperwork)


if __name__ == "__main__":
    unittest.main()
