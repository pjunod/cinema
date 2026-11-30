from __future__ import annotations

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
            pull = {"number": 19, "merged": True, "merge_commit_sha": landing,
                    "base": {"ref": "main", "repo": {"id": 8}},
                    "head": {"ref": "refs/pull/19/head", "label": "example:" + branch,
                             "sha": head, "repo": {"id": 8}}}
            run = {"id": 32, "status": "success", "workflow_id": "ci.yml",
                   "trigger_event": "workflow_dispatch", "repository": {"id": 8}, "commit_sha": head,
                   "event_payload": json.dumps({"ref": "refs/heads/" + branch, "inputs": {
                       "measure_coverage": "true", "promotion_pr": "19",
                       "promotion_head_sha": head, "promotion_base_sha": base,
                   }})}
            common = {"run_id": 32, "repo_id": 8, "status": "success", "attempt": 1}
            measure = {**common, "name": "Rust coverage evidence", "id": 2}
            gate = {**common, "name": "Main promotion gate", "id": 3}
            tips = {"commit": {"id": landing}}
            api = Mock(root=env["GITHUB_API_URL"] + "/repos/" + repo)
            api.get.side_effect = lambda path: {
                "": {"id": 8, "full_name": repo}, "/branches/main": tips,
                "/pulls/19": pull, "/actions/runs/32": run,
            }[path]
            artifact_name = "rust-qualification-coverage-32-1"

            def git(*args):
                return subprocess.check_output(
                    ["git", f"--git-dir={remote}", *args], text=True
                ).strip()

            def publish(covered=8500, *, source_tree=tree, corpus=None, corrupt=False, log_job="rust_coverage"):
                record = {
                    "schema": 1, "status": "passed", "source_commit": head,
                    "source_sha256": "e" * 64, "report_sha256": "f" * 64,
                    "measured_at_utc": "2026-10-29T00:30:00+02:00",
                    "line_coverage": {"count": 10000, "covered": covered, "percent": 100},
                    "corpus": coverage_publication.COVERAGE_CORPUS if corpus is None else corpus,
                }
                buffer = io.BytesIO()
                with zipfile.ZipFile(buffer, "w") as archive:
                    archive.writestr("receipt.json", json.dumps(record))
                raw = buffer.getvalue()
                path = "/actions/artifacts/45/zip"
                artifact = {"id": 45, "name": artifact_name, "run_id": 32, "expired": False,
                            "archive_download_url": api.root + path, "size_in_bytes": len(raw)}
                log = (f"received task 86 of job {log_job}, triggered by event: workflow_dispatch\n"
                       f"SHA256 hash of uploaded artifact zip is {hashlib.sha256(raw).hexdigest()}\n"
                       f"Artifact {artifact_name} has been successfully uploaded! "
                       f"Final size is {len(raw)} bytes. Artifact ID is 45\n")
                api.pages.side_effect = lambda route, *args, **kwargs: {
                    "/actions/runs": [run], "/actions/runs/32/jobs": [measure, gate],
                    "/actions/runs/32/artifacts": [artifact],
                }[route]
                api.bytes.side_effect = lambda route: {
                    path: (bytes(len(raw)) if corrupt else raw),
                    "/actions/jobs/2/logs": log.encode(),
                }[route]
                with patch.object(coverage_publication.receipts, "API", return_value=api), \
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
                    self.assertEqual(provenance["line_coverage"]["covered"], covered)
                    self.assertIn(endpoint["message"], git("show", "badges:coverage.svg"))
                    self.assertEqual(git("rev-parse", "badges"), git("rev-parse", "codex/badges"))

            last_good = git("rev-parse", "badges")
            for invalid in ({"covered": -1}, {"covered": 10001}, {"corpus": ["default-workspace"]},
                            {"source_tree": "f" * 40}, {"corrupt": True}, {"log_job": "badge"}):
                with self.subTest(invalid=invalid):
                    publish(**invalid)
                    self.assertEqual(git("rev-parse", "badges"), last_good)
            gate["attempt"] = 2
            publish()
            self.assertEqual(git("rev-parse", "badges"), last_good)
            gate["attempt"] = 1
            tips["commit"]["id"] = "f" * 40
            publish()
            self.assertEqual(git("rev-parse", "badges"), last_good)
            tips["commit"]["id"] = landing

            subprocess.run(
                ["git", "-C", source, "remote", "set-url", "origin", directory / "missing.git"],
                check=True,
            )
            with self.assertRaises(subprocess.CalledProcessError):
                publish()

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
