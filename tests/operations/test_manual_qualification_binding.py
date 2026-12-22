"""Manual promotion qualification proves API identity, not invented PR context."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from validation import qualification as q

ROOT = Path(__file__).resolve().parents[2]


class ManualQualificationBindingCase(unittest.TestCase):
    def test_authenticated_manual_promotion_binding_refuses_stale_or_partial_evidence(self):
        head, base = "a" * 40, "b" * 40
        environment = dict(
            GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REPOSITORY="noirr/plurx",
            GITHUB_SHA=head, GITHUB_REF="refs/heads/integration/project-into-main",
            GITHUB_RUN_ID="900", GITHUB_RUN_ATTEMPT="1",
            GITHUB_WORKFLOW_REF="noirr/plurx/.forgejo/workflows/ci.yml@refs/heads/integration/project-into-main",
            PLURX_PROMOTION_PR="42", PLURX_PROMOTION_HEAD_SHA=head,
            PLURX_PROMOTION_BASE_SHA=base,
        )
        pr = dict(number=42, state="open", merged=False,
                  head=dict(ref="integration/project-into-main", sha=head, repo=dict(full_name="noirr/plurx")),
                  base=dict(ref="main", sha=base, repo=dict(full_name="noirr/plurx")))
        binding = q.manual_binding(environment, pr, head, base, head, True)
        environment["PLURX_PROMOTION_BINDING"] = json.dumps(binding)
        results = {name: "success" for name in q.REQUIRED_JOBS}
        receipt = q.build_receipt(environment, results, head, "c" * 40)
        self.assertEqual(receipt["binding_mode"], "authenticated-manual-promotion")
        self.assertEqual(receipt["pull_request"], 42)
        self.assertEqual(receipt["head_ref"], "integration/project-into-main")
        self.assertNotIn("windows_compile", receipt["jobs"])
        # Production resolver reads authenticated PR and BOTH branch tips each time.
        def fetch(_environment, path):
            if path == "/pulls/42":
                return deepcopy(pr)
            if path.startswith("/branches/integration%2F"):
                return dict(commit=dict(id=head))
            if path == "/branches/main":
                return dict(commit=dict(id=base))
            self.fail("unexpected API route: " + path)
        with patch.object(q, "api_document", side_effect=fetch) as api, \
             patch.object(q, "git_object", return_value=head), \
             patch.object(q.subprocess, "run", return_value=subprocess.CompletedProcess([], 0)):
            self.assertEqual(q.resolve_manual_binding(environment, ROOT), binding)
            self.assertEqual(api.call_count, 3)
        changes = [("state", "closed"), ("merged", True)]
        for field, value in changes:
            altered = deepcopy(pr); altered[field] = value
            with self.subTest(field=field), self.assertRaises(q.QualificationError):
                q.manual_binding(environment, altered, head, base, head, True)
        for side, field, value in [
            ("head", "repo", dict(full_name="outsider/plurx")),
            ("base", "repo", dict(full_name="outsider/plurx")),
            ("head", "ref", "codex/task"), ("head", "ref", "integration/-into-main"),
            ("base", "ref", "effort/project"), ("head", "sha", "d" * 40),
            ("base", "sha", "d" * 40),
        ]:
            altered = deepcopy(pr); altered[side][field] = value
            with self.subTest(side=side, field=field), self.assertRaises(q.QualificationError):
                q.manual_binding(environment, altered, head, base, head, True)
        for actual_head, actual_base, checkout, ancestry in [
            ("d" * 40, base, head, True), (head, "d" * 40, head, True),
            (head, base, "d" * 40, True), (head, base, head, False),
        ]:
            with self.subTest(checkout=checkout, ancestry=ancestry), self.assertRaises(q.QualificationError):
                q.manual_binding(environment, pr, actual_head, actual_base, checkout, ancestry)
        for field, value in [("GITHUB_REF", "refs/heads/main"), ("PLURX_PROMOTION_PR", "0"),
                             ("PLURX_PROMOTION_HEAD_SHA", "branch-name"),
                             ("GITHUB_RUN_ATTEMPT", ""), ("GITHUB_RUN_ATTEMPT", "2")]:
            altered = dict(environment); altered[field] = value
            with self.subTest(field=field), self.assertRaises(q.QualificationError):
                q.manual_binding(altered, pr, head, base, head, True)
        for outcome in ("skipped", "failure", "cancelled"):
            altered = dict(results); altered["rust"] = outcome
            with self.subTest(outcome=outcome), self.assertRaises(q.QualificationError):
                q.build_receipt(environment, altered, head, "c" * 40)
        altered = dict(results); del altered["rust"]
        with self.assertRaises(q.QualificationError):
            q.build_receipt(environment, altered, head, "c" * 40)
        # Final CLI refuses API drift even when all supplied job results are green.
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "receipt.json"
            env = dict(environment, PLURX_QUALIFICATION_RESULTS=json.dumps(results))
            live = dict(binding, base_sha="d" * 40)
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(q, "_resolve_manual_binding_and_pull", return_value=(live, pr)), \
                 redirect_stderr(io.StringIO()):
                self.assertEqual(q.main(["--output", str(output)]), 1)
            self.assertFalse(output.exists())
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(q, "_resolve_manual_binding_and_pull", return_value=(binding, pr)), \
                 patch.object(q, "git_object", side_effect=[head, "c" * 40]), \
                 redirect_stdout(io.StringIO()):
                self.assertEqual(q.main(["--output", str(output)]), 0)
            self.assertEqual(json.loads(output.read_text())["base_sha"], base)
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        self.assertIn("--bind-manual", workflow)
        self.assertIn("scope_event=effort_qualification", workflow)
        # The mobile job used to compare stored build counters against the bound
        # base; build numbers are derived now (scripts/build-number), so no job
        # reads that base for them any more.
        self.assertNotIn("PLURX_VALIDATION_MERGE_TARGET", workflow)
        self.assertNotIn("needs.windows_compile", workflow)
        # A release tag publishes through release-tag.yml, never this sweep.
        self.assertNotIn("\n  publish:\n", workflow)
        self.assertNotIn("tags:", workflow.split("\njobs:", 1)[0])
        publish_main = workflow.split("  publish_main:\n", 1)[1].split("  pr_gate:\n", 1)[0]
        self.assertIn("inputs.promotion_pr == ''", publish_main)
        self.assertIn("needs.scope.outputs.qualification != 'true'", publish_main)
        self.assertNotIn("GITHUB_HEAD_REF:", workflow)

    def test_the_final_receipt_keeps_a_qualified_base_that_live_main_still_contains(self):
        # #2734, 2026-12-20: a landing during the 2.5-hour run used to void it
        # at this last step. An effort promotion now keeps the dispatched base
        # when live main contains it; an ordinary source gate stays exact.
        head, base, later = "a" * 40, "b" * 40, "e" * 40
        def environment(ref):
            return dict(GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REPOSITORY="noirr/plurx",
                        GITHUB_SHA=head, GITHUB_REF="refs/heads/" + ref, GITHUB_RUN_ID="900",
                        GITHUB_RUN_ATTEMPT="1", PLURX_PROMOTION_PR="42",
                        GITHUB_WORKFLOW_REF="noirr/plurx/.forgejo/workflows/ci.yml@refs/heads/" + ref,
                        PLURX_PROMOTION_HEAD_SHA=head, PLURX_PROMOTION_BASE_SHA=base)
        def resolve(ref, pull_base, history, **options):
            pr = dict(number=42, state="open", merged=False,
                      head=dict(ref=ref, sha=head, repo=dict(full_name="noirr/plurx")),
                      base=dict(ref="main", sha=pull_base, repo=dict(full_name="noirr/plurx")))
            def fetch(_environment, path):
                if path == "/pulls/42":
                    return deepcopy(pr)
                if path == "/branches/main":
                    return dict(commit=dict(id=later))
                return dict(commit=dict(id=head))
            with patch.object(q, "api_document", side_effect=fetch), \
                 patch.object(q, "git_object", return_value=head), \
                 patch.object(q, "is_ancestor", side_effect=lambda _, older, newer: (older, newer) in history):
                return q._resolve_manual_binding_and_pull(environment(ref), ROOT, **options)[0]
        contained = {(base, later), (base, head)}
        for pull_base in (later, base):
            with self.subTest(pull_base=pull_base):
                binding = resolve("effort/queue", pull_base, contained, main_may_move=True)
                self.assertEqual((binding["schema"], binding["base_sha"], binding["head_sha"]), (1, base, head))
        refusals = [
            ("effort/queue", later, {(base, head)}, dict(main_may_move=True), "does not contain"),
            ("effort/queue", "d" * 40, contained, dict(main_may_move=True), "base differs"),
            ("effort/queue", later, contained, {}, "mismatch"),
            ("codex/task", later, contained, dict(main_may_move=True), "mismatch"),
        ]
        for ref, pull_base, history, options, pattern in refusals:
            with self.subTest(ref=ref, pull_base=pull_base, options=options), \
                 self.assertRaisesRegex(q.QualificationError, pattern):
                resolve(ref, pull_base, history, **options)
        # The final receipt step and preflight's history baseline ask with
        # main_may_move; the scope binding does not.
        results = {name: "success" for name in q.REQUIRED_JOBS}
        start = resolve("effort/queue", base, contained, main_may_move=True)
        env = dict(environment("effort/queue"), PLURX_PROMOTION_BINDING=json.dumps(start),
                   PLURX_QUALIFICATION_RESULTS=json.dumps(results))
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ, env, clear=True), \
             patch.object(q, "_resolve_manual_binding_and_pull", return_value=(start, {})) as live, \
             patch.object(q, "git_object", side_effect=[head, "c" * 40]), redirect_stdout(io.StringIO()):
            self.assertEqual(q.main(["--output", str(Path(temporary) / "receipt.json")]), 0)
        self.assertEqual(live.call_args.kwargs, {"main_may_move": True})
        from validation import history
        with patch.object(q, "_resolve_manual_binding_and_pull", return_value=(start, {})) as live:
            self.assertEqual(q.resolve_manual_binding(env, ROOT, main_may_move=True), start)
        self.assertEqual(live.call_args.kwargs, {"main_may_move": True})
        self.assertIn("resolve_manual_binding(environment, root, main_may_move=True)",
                      (ROOT / "validation/history.py").read_text())
        with patch.object(q, "_resolve_manual_binding_and_pull", return_value=(start, {})) as live:
            q.bind_manual_scope(env, ROOT)
        self.assertEqual(live.call_args.kwargs, {})
        del history


if __name__ == "__main__":
    unittest.main()
