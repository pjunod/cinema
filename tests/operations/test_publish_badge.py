from __future__ import annotations

import base64
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile

from validation import coverage_publication


ROOT = Path(__file__).resolve().parents[2]


class PublishBadgeCase(unittest.TestCase):
    def test_coverage_landing_must_be_on_the_first_parent(self):
        with tempfile.TemporaryDirectory() as temporary:
            repository = Path(temporary)
            subprocess.run(["git", "init", "-q", repository], check=True)

            def git(*args, data=None):
                return subprocess.check_output(
                    ["git", "-c", "user.name=fixture", "-c", "user.email=fixture@example.test",
                     "-C", repository, *args], input=data, text=True,
                ).strip()

            tree = git("mktree", data="")
            base = git("commit-tree", tree, "-m", "base")
            landing = git("commit-tree", tree, "-p", base, "-m", "landing")
            unrelated = git("commit-tree", tree, "-p", base, "-m", "unrelated")
            main = git("commit-tree", tree, "-p", landing, "-p", unrelated, "-m", "main")
            self.assertTrue(coverage_publication.on_first_parent(repository, landing, main))
            self.assertFalse(coverage_publication.on_first_parent(repository, unrelated, main))

    def test_coverage_publication_refreshes_value_and_date_and_preserves_on_invalid_input(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            remote = directory / "remote.git"
            source = directory / "source"
            subprocess.run(["git", "init", "--bare", "-q", remote], check=True)
            subprocess.run(["git", "init", "-q", source], check=True)
            subprocess.run(["git", "-C", source, "remote", "add", "origin", remote], check=True)
            (source / "scripts").symlink_to(ROOT / "scripts", target_is_directory=True)

            landing, head, base, tree = [value * 40 for value in "abcd"]
            branch = "effort/coverage-fixture"
            repo = "example/cinema"
            env = {**os.environ, "GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/main",
                   "GITHUB_SHA": landing, "GITHUB_REPOSITORY": repo, "GITHUB_TOKEN": "fixture",
                   "GITHUB_API_URL": "https://forge.example/api/v1", "GIT_ALLOW_PROTOCOL": "file"}
            pull = {"number": 19, "state": "closed", "merged": True, "merge_commit_sha": landing,
                    "base": {"ref": "main", "repo": {"id": 8}},
                    "head": {"ref": "refs/pull/19/head", "label": "example:" + branch,
                             "sha": head, "repo": {"id": 8}}}
            run = {"id": 32, "status": "success", "workflow_id": "ci.yml",
                   "trigger_event": "workflow_dispatch", "repository": {"id": 8}, "commit_sha": head,
                   "prettyref": branch,
                   "event_payload": json.dumps({"ref": "refs/heads/" + branch, "inputs": {
                       "measure_coverage": "true", "promotion_pr": "19",
                       "promotion_head_sha": head, "promotion_base_sha": base,
                   }})}
            common = {"run_id": 32, "repo_id": 8, "status": "success", "attempt": 1}
            measure = {**common, "name": "Rust coverage report", "id": 2}
            gate = {**common, "name": "Main promotion gate", "id": 3}
            tips = {"commit": {"id": landing}}
            api = Mock(root=env["GITHUB_API_URL"] + "/repos/" + repo)
            artifact_name = "rust-qualification-coverage-32-1"
            report_name = "rust-qualification-coverage-report-32-1"
            current = "f" * 40
            history = {(landing, landing)}

            def git(*args):
                return subprocess.check_output(
                    ["git", f"--git-dir={remote}", *args], text=True
                ).strip()

            previous_override = None

            def get(path, query=None):
                if path == "/contents/coverage-receipt.json":
                    self.assertEqual(query, {"ref": "badges"})
                    try:
                        receipt = git("show", "badges:coverage-receipt.json")
                    except subprocess.CalledProcessError:
                        raise coverage_publication.receipts.ReceiptHTTPError(404, path) from None
                    if previous_override:
                        status = {**json.loads(receipt), "landing_commit": previous_override}
                        receipt = json.dumps(status)
                    return {"encoding": "base64", "content": base64.b64encode(receipt.encode()).decode()}
                return {
                    "": {"id": 8, "full_name": repo}, "/branches/main": tips,
                    "/pulls/19": pull, "/actions/runs/32": run,
                }[path]

            api.get.side_effect = get

            def publish(covered=8500, *, source_tree=tree, corpus=None, corrupt=False,
                        log_job="rust_coverage_report", corrupt_report=False, wrong_report_digest=False,
                        report_count=10000, expose_report=True):
                report = {
                    "data": [{"totals": {"lines": {"count": report_count, "covered": covered}}}],
                }
                report_payload = json.dumps(report).encode()
                record = {
                    "schema": 1, "status": "passed", "source_commit": head,
                    "source_sha256": "e" * 64,
                    "report_sha256": "f" * 64 if wrong_report_digest else hashlib.sha256(report_payload).hexdigest(),
                    "measured_at_utc": "2026-10-29T00:30:00+02:00",
                    "line_coverage": {"count": 10000, "covered": covered, "percent": 100},
                    "corpus": coverage_publication.COVERAGE_CORPUS if corpus is None else corpus,
                }
                artifacts = []
                downloads = {}
                log = f"received task 86 of job {log_job}, triggered by event: workflow_dispatch\n"
                for ident, name, member, payload, corrupt_archive in (
                    (45, artifact_name, "receipt.json", json.dumps(record).encode(), corrupt),
                    (46, report_name, "cov.json", report_payload, corrupt_report),
                ):
                    if ident == 46 and not expose_report:
                        continue
                    buffer = io.BytesIO()
                    with zipfile.ZipFile(buffer, "w") as archive:
                        archive.writestr(member, payload)
                    raw = buffer.getvalue()
                    path = f"/actions/artifacts/{ident}/zip"
                    artifacts.append({"id": ident, "name": name, "run_id": 32, "expired": False,
                                      "archive_download_url": api.root + path, "size_in_bytes": len(raw)})
                    downloads[path] = bytes(len(raw)) if corrupt_archive else raw
                    log += (f"SHA256 hash of uploaded artifact zip is {hashlib.sha256(raw).hexdigest()}\n"
                            f"Artifact {name} has been successfully uploaded! "
                            f"Final size is {len(raw)} bytes. Artifact ID is {ident}\n")
                downloads["/actions/jobs/2/logs"] = log.encode()
                api.pages.side_effect = lambda route, *args, **kwargs: {
                    "/actions/runs": [run], "/actions/runs/32/jobs": [measure, gate],
                    "/actions/runs/32/artifacts": artifacts,
                }[route]
                api.bytes.side_effect = downloads.__getitem__
                with patch.object(coverage_publication.receipts, "API", return_value=api), \
                     patch.object(coverage_publication.qualification, "_ensure_task_history_tips"), \
                     patch.object(coverage_publication, "on_first_parent",
                                  side_effect=lambda _, ancestor, tip: (ancestor, tip) in history), \
                     patch.object(coverage_publication, "commit_fields",
                                  return_value=("Merge pull request 'fixture' (#19) from effort/coverage-fixture into main",
                                                [base, head], tree)), \
                     patch.object(coverage_publication.qualification, "git_object",
                                  side_effect=lambda _, ref: landing if ref == "HEAD" else source_tree):
                    coverage_publication.publish(env, source)

            for covered, color in ((4214, "yellow"), (9126, "brightgreen"), (0, "red"), (8500, "green")):
                with self.subTest(covered=covered):
                    publish(covered)
                    endpoint = json.loads(git("show", "badges:coverage.json"))
                    self.assertEqual(endpoint["message"], f"{covered / 100:.1f}% · 2026-10-28 UTC")
                    self.assertEqual(endpoint["color"], color)
                    provenance = json.loads(git("show", "badges:coverage-receipt.json"))
                    self.assertEqual(provenance["source_commit"], head)
                    self.assertEqual(provenance["landing_commit"], landing)
                    self.assertEqual(provenance["line_coverage"]["covered"], covered)
                    self.assertIn(endpoint["message"], git("show", "badges:coverage.svg"))
                    self.assertEqual(git("rev-parse", "badges"), git("rev-parse", "codex/badges"))

            last_good = git("rev-parse", "badges")
            for invalid in ({"covered": -1}, {"covered": 10001}, {"corpus": ["default-workspace"]},
                            {"source_tree": "f" * 40}, {"corrupt": True}, {"log_job": "badge"},
                            {"corrupt_report": True}, {"wrong_report_digest": True},
                            {"report_count": 10001}, {"report_count": 10000.0}, {"expose_report": False}):
                with self.subTest(invalid=invalid):
                    publish(**invalid)
                    self.assertEqual(git("rev-parse", "badges"), last_good)
            gate["attempt"] = 2
            publish()
            self.assertEqual(git("rev-parse", "badges"), last_good)
            gate["attempt"] = 1
            tips["commit"]["id"] = current
            publish()
            self.assertEqual(git("rev-parse", "badges"), last_good)
            history.add((landing, current))
            publish(6200)
            latest = git("rev-parse", "badges")
            self.assertNotEqual(latest, last_good)
            previous_override = current
            publish(6300)
            self.assertEqual(git("rev-parse", "badges"), latest)
            previous_override = None
            tips["commit"]["id"] = landing

            subprocess.run(
                ["git", "-C", source, "remote", "set-url", "origin", directory / "missing.git"],
                check=True,
            )
            with self.assertRaises(subprocess.CalledProcessError):
                publish()

            subprocess.run(
                ["git", "-C", source, "remote", "set-url", "origin", remote], check=True,
            )
            env.update(GITHUB_EVENT_NAME="workflow_dispatch", COVERAGE_MAIN_RUN_ID="32")
            main_event = {"ref": "refs/heads/main", "inputs": {
                "measure_coverage": "true", "coverage_main_sha": head,
            }}
            run.update(prettyref="main", event_payload=json.dumps(main_event))
            gate["name"] = coverage_publication.MAIN_GATE_JOB
            history.add((head, current))
            history.add((landing, head))
            tips["commit"]["id"] = current

            main_event["inputs"]["coverage_main_sha"] = base
            run["event_payload"] = json.dumps(main_event)
            with self.assertRaisesRegex(coverage_publication.receipts.ReceiptError, "dispatch does not match"):
                publish()
            self.assertEqual(git("rev-parse", "badges"), latest)
            main_event["inputs"]["coverage_main_sha"] = head
            run["event_payload"] = json.dumps(main_event)

            gate["status"] = "failure"
            with self.assertRaises(coverage_publication.receipts.ReceiptError):
                publish()
            self.assertEqual(git("rev-parse", "badges"), latest)
            gate["status"] = "success"
            publish(7123)
            post_merge = git("rev-parse", "badges")
            saved = json.loads(git("show", "badges:coverage-receipt.json"))
            self.assertEqual((saved["source_kind"], saved["run_id"]), ("post-merge", 32))
            self.assertEqual(saved["landing_commit"], head)
            self.assertEqual(saved["source_commit"], head)
            self.assertIn("71.2% · 2026-10-28 UTC · main bbbbbbbb", git("show", "badges:coverage.svg"))
            publish(6912)
            self.assertEqual(git("rev-parse", "badges"), post_merge)

    def test_publishes_renderable_svg_json_and_preview_alias(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary_path = Path(temporary)
            remote = temporary_path / "remote.git"
            source = temporary_path / "source"
            subprocess.run(["git", "init", "--bare", "-q", remote], check=True)
            subprocess.run(["git", "init", "-q", source], check=True)
            subprocess.run(
                ["git", "-C", source, "remote", "add", "origin", remote],
                check=True,
            )

            subprocess.run(
                [
                    ROOT / "scripts/publish-badge",
                    "--branch",
                    "badges-ci",
                    "--alias",
                    "codex/badges-ci",
                    "--filename",
                    "ci",
                    "--label",
                    "ci & gate",
                    "--message",
                    "passing",
                    "--fill",
                    "#4c1",
                    "--json-color",
                    "brightgreen",
                    "--label-width",
                    "50",
                    "--message-width",
                    "48",
                ],
                cwd=source,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )

            svg = subprocess.run(
                ["git", f"--git-dir={remote}", "show", "badges-ci:ci.svg"],
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            ).stdout
            endpoint = subprocess.run(
                ["git", f"--git-dir={remote}", "show", "badges-ci:ci.json"],
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            ).stdout
            canonical = subprocess.run(
                ["git", f"--git-dir={remote}", "rev-parse", "badges-ci"],
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            ).stdout
            alias = subprocess.run(
                ["git", f"--git-dir={remote}", "rev-parse", "codex/badges-ci"],
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            ).stdout

        self.assertIn('aria-label="ci &amp; gate: passing"', svg)
        self.assertEqual(
            json.loads(endpoint),
            {
                "schemaVersion": 1,
                "label": "ci & gate",
                "message": "passing",
                "color": "brightgreen",
            },
        )
        self.assertEqual(canonical, alias)


if __name__ == "__main__":
    unittest.main()
