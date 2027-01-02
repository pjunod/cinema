"""Reusing a pass of the fast Rust gate: the key, the receipt and the lane."""

from __future__ import annotations

import contextlib
import http.client
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import zipfile
import zlib

from tests.validation.test_rust_units import main_promotion_gate, workspace_repo
from validation import rust_gate as gate
from validation import rust_units as units


ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text(encoding="utf-8")


def gate_repo(directory):
    repo = workspace_repo(directory)
    for path, text in {
        "Makefile": "fast-rust-gate:\n",
        "scripts/check-standalone-graph": "#!/bin/sh\n",
        "scripts/check-macos-cross": "#!/bin/sh\n",
        "scripts/run-together": "#!/usr/bin/env python3\n",
        "docker/Dockerfile.rust-gate": "FROM scratch\n",
        "tests/workspaces/spike/Cargo.lock": "# lock\n",
        "tests/support/inventory.rs": "mod nested;\n",
        "vendor/fork/src/lib.rs": '#![doc = include_str!("lib.md")]\n',
        "vendor/fork/src/lib.md": "docs\n",
        "validation/rust_gate.py": "# module\n",
        "clippy.toml": "disallowed-methods = []\n",
        "rust-toolchain.toml": "[toolchain]\n",
        ".cargo/config.toml": "[env]\n",
        "tests/data/unread.json": "[]\n",
        "clients/web.js": "1\n",
    }.items():
        repo.write(path, text)
    config = (repo.root / "validation/rust-unit-inputs.toml").read_text()
    repo.write("validation/rust-unit-inputs.toml", config.replace(
        'exempt = [', 'exempt = ["Makefile", "scripts/**", "docker/**", "clients/**", ".forgejo/**", '))
    return repo


class Case(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.repo = gate_repo(temporary.name)
        self.commit = self.repo.commit("base")
        self.key = self.key_at(self.commit)

    def key_at(self, commit):
        return gate.key_of(commit, str(self.repo.root))[1]


class KeyTests(Case):
    def test_every_input_of_the_verdict_changes_the_key(self):
        for path in ("crates/leaf/src/lib.rs", "crates/harness/src/lib.rs", "crates/app/Cargo.toml",
                     "Cargo.toml", "Cargo.lock", "clippy.toml", "rust-toolchain.toml", ".cargo/config.toml",
                     "vendor/fork/src/lib.rs", "vendor/fork/src/lib.md", "tests/data/leaf.json",
                     "Makefile", "scripts/check-standalone-graph", "scripts/check-macos-cross",
                     "scripts/run-together", "docker/Dockerfile.rust-gate",
                     "tests/workspaces/spike/Cargo.lock", "tests/support/inventory.rs", "validation/rust_gate.py",
                     "validation/rust-unit-inputs.toml"):
            with self.subTest(path=path):
                before = (self.repo.root / path).read_text()
                self.repo.write(path, before + "\n# changed\n")
                self.assertNotEqual(self.key_at(self.repo.commit(path)), self.key)
                self.repo.write(path, before)
                self.assertEqual(self.key_at(self.repo.commit("restore")), self.key)

    def test_a_new_or_removed_rust_file_changes_the_key(self):
        self.repo.write("crates/leaf/src/extra.rs", "\n")
        self.assertNotEqual(self.key_at(self.repo.commit()), self.key)
        (self.repo.root / "crates/leaf/src/extra.rs").unlink()
        self.assertEqual(self.key_at(self.repo.commit()), self.key)

    def test_docs_web_test_data_and_an_unchanged_repush_keep_the_key(self):
        for path in ("manual/guide.md", "clients/web.js", "tests/data/unread.json"):
            with self.subTest(path=path):
                self.repo.write(path, "changed\n")
                self.assertEqual(self.key_at(self.repo.commit(path)), self.key)
        self.assertEqual(self.key_at(self.repo.commit("empty")), self.key)

    def test_a_missing_gate_input_has_no_key(self):
        (self.repo.root / "Makefile").unlink()
        with self.assertRaises(units.UnitsError):
            self.key_at(self.repo.commit())

    def test_the_real_tree_holds_every_gate_input_and_the_workflow_that_pins_the_image(self):
        tree = units.Tree("HEAD", ROOT)
        keys = units.Keys(tree, units.Config.load((ROOT / units.CONFIG).read_text()))
        covered = set(keys.shared)
        for path in ("Cargo.toml", "Cargo.lock", "clippy.toml", "rust-toolchain.toml", ".cargo/config.toml",
                     ".forgejo/workflows/main-fast-lane.yml", ".github/actions/cargo-cache/action.yml",
                     ".github/actions/ffmpeg/action.yml", "scripts/ci-cargo-jobs", "validation/rust_units.py"):
            self.assertIn(path, covered)
        # The committed exemption the hook's "a workflow only" skip rests on.
        self.assertNotIn(".forgejo/workflows/fold.yml", covered)


class ReceiptTests(Case):
    def forge(self, **change):
        name = gate.receipt_name(self.key)
        receipt = {"schema": 1, "producer": gate.PRODUCER, "result": "pass", "key": self.key,
                   "commit": self.commit, "run": 41, **change.get("receipt", {})}
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr("receipt.json", json.dumps(receipt))
        log = (f"2026-12-22T10:00:00.0Z Runner 1f (version:v13.2.0) received task 77 of job "
               f"{change.get('job_id', 'rust_compile')}, triggered by event: {change.get('event', 'pull_request')}\n"
               + change.get("log", f"Artifact {name} has been successfully uploaded! Final size is 300 bytes.\n"))
        responses = {
            "/actions/artifacts": [{"id": 7, "name": name, "run_id": 41, "expired": False,
                                    "size_in_bytes": len(data.getvalue()), **change.get("artifact", {})}],
            "/actions/runs/41": {"id": 41, "commit_sha": self.commit, "workflow_id": "main-fast-lane.yml",
                                 "html_url": "https://forge.invalid/runs/41", **change.get("run", {})},
            "/actions/runs/41/jobs": change.get("jobs", [
                {"id": 500, "name": "fast Rust gate: reuse", "status": "success"},
                {"id": 501, "name": "fast Rust gate", "status": change.get("status", "success")}]),
            "/actions/artifacts/7/zip": change.get("zip", data.getvalue()),
            "/actions/jobs/501/logs": log.encode(),
        }

        class Forge:
            def bytes(self, path, query=None, limit=0):
                if path == change.get("unreachable"):
                    raise units.NotAdopted("HTTP 500")
                if path == "/actions/artifacts" and query["name"] != name:
                    return b"[]"
                value = responses[path]
                return value if isinstance(value, bytes) else json.dumps(value).encode()

            def get(self, path, query=None):
                return json.loads(self.bytes(path, query))

        return Forge()

    def found(self, key=None, current_run=99, **change):
        forge = self.forge(**change)
        with contextlib.redirect_stdout(io.StringIO()):
            return gate.find_pass(forge, gate.Authenticator(forge, current_run, str(self.repo.root)),
                                  key or self.key)

    def test_an_authenticated_pass_is_reused_and_names_its_run(self):
        self.assertEqual(self.found(), {"run": 41, "commit": self.commit,
                                        "url": "https://forge.invalid/runs/41"})

    def test_anything_the_forge_does_not_confirm_is_not_a_pass(self):
        other = self.repo.commit("same inputs, another commit")
        for label, change in {
            "failed job": {"status": "failure"}, "cancelled job": {"status": "cancelled"},
            "running job": {"status": "running"}, "no job": {"jobs": []},
            "two jobs": {"jobs": [{"id": 501, "name": "fast Rust gate", "status": "success"}] * 2},
            "another job id": {"job_id": "probe"}, "dispatched": {"event": "workflow_dispatch"},
            "no upload": {"log": ""}, "another workflow": {"run": {"workflow_id": "ci.yml"}},
            "another commit": {"run": {"commit_sha": other}}, "expired": {"artifact": {"expired": True}},
            "oversized": {"artifact": {"size_in_bytes": units.MAX_RECEIPT_BYTES + 1}},
            "receipt key": {"receipt": {"key": "0" * 64}}, "receipt run": {"receipt": {"run": 40}},
            "receipt result": {"receipt": {"result": "fail"}}, "receipt schema": {"receipt": {"schema": 2}},
            "receipt producer": {"receipt": {"producer": "x"}}, "not a zip": {"zip": b"no"},
            "listing down": {"unreachable": "/actions/artifacts"},
            "log down": {"unreachable": "/actions/jobs/501/logs"},
        }.items():
            with self.subTest(label):
                self.assertIsNone(self.found(**change))

    def test_a_receipt_whose_commit_has_other_inputs_is_not_a_pass(self):
        self.repo.write("crates/leaf/src/lib.rs", "pub fn changed() {}\n")
        commit = self.repo.commit()
        self.assertIsNone(self.found(receipt={"commit": commit}, run={"commit_sha": commit}))

    def test_the_current_run_is_not_history(self):
        self.assertIsNone(self.found(current_run=41))

    def test_an_unknown_commit_is_not_a_pass(self):
        commit = "1" * 40
        self.assertIsNone(self.found(receipt={"commit": commit}, run={"commit_sha": commit}))


class CommandTests(Case):
    def run_command(self, *arguments, env=None):
        output = self.repo.root / "output"
        output.write_text("")
        environment = {"GITHUB_OUTPUT": str(output), "GITHUB_RUN_ID": "41", **(env or {})}
        before = os.getcwd()
        os.chdir(self.repo.root)
        try:
            with mock.patch.dict(os.environ, environment), contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(io.StringIO()):
                for name in ("GITHUB_TOKEN", "GITHUB_STEP_SUMMARY"):
                    if name not in environment:
                        os.environ.pop(name, None)
                code = gate.main(list(arguments))
        finally:
            os.chdir(before)
        return code, dict(line.split("=", 1) for line in output.read_text().splitlines())

    def test_lookup_without_a_token_or_a_key_runs_the_full_gate(self):
        self.assertEqual(self.run_command("lookup"), (0, {"key": self.key, "reused": "false"}))
        (self.repo.root / "Makefile").unlink()
        self.repo.commit()
        self.assertEqual(self.run_command("lookup"), (0, {"key": "", "reused": "false"}))

    def test_a_lookup_that_crashes_runs_the_full_gate(self):
        env = {"GITHUB_TOKEN": "fixture", "GITHUB_API_URL": "https://forge.invalid/api/v1",
               "GITHUB_REPOSITORY": "owner/repo"}
        for error in (http.client.IncompleteRead(b""), zlib.error("bad"), NotImplementedError("encrypted")):
            with self.subTest(error=error), mock.patch.object(gate, "find_pass", side_effect=error):
                self.assertEqual(self.run_command("lookup", env=env), (0, {"key": self.key, "reused": "false"}))
        self.assertEqual(self.run_command("lookup", env={"GITHUB_TOKEN": "fixture", "GITHUB_API_URL": "bad",
                                                         "GITHUB_REPOSITORY": "owner/repo"})[1]["reused"], "false")

    def test_a_reused_pass_is_named_in_the_summary(self):
        summary = self.repo.root / "summary"
        found = {"run": 41, "commit": self.commit, "url": "https://forge.invalid/runs/41"}
        with mock.patch.object(gate, "find_pass", return_value=found):
            code, outputs = self.run_command("lookup", env={
                "GITHUB_TOKEN": "fixture", "GITHUB_API_URL": "https://forge.invalid/api/v1",
                "GITHUB_REPOSITORY": "owner/repo", "GITHUB_STEP_SUMMARY": str(summary)})
        self.assertEqual((code, outputs["reused"]), (0, "true"))
        self.assertIn("[run 41](https://forge.invalid/runs/41)", summary.read_text())

    def test_record_writes_a_receipt_only_for_the_clean_checkout_of_the_looked_up_key(self):
        code, outputs = self.run_command("record", "--key", self.key)
        self.assertEqual((code, outputs), (0, {"name": f"rust-gate-{self.key}"}))
        receipt = json.loads((self.repo.root / gate.RECEIPT).read_text())
        self.assertEqual((receipt["key"], receipt["commit"], receipt["run"]), (self.key, self.commit, 41))
        self.assertEqual(self.run_command("record", "--key", "0" * 64)[0], 1)
        self.repo.write("crates/leaf/src/bin/extra.rs", "fn main() {}\n")
        self.assertEqual(self.run_command("record", "--key", self.key)[0], 1)
        (self.repo.root / "crates/leaf/src/bin/extra.rs").unlink()
        self.repo.write("Cargo.lock", "# written by the build\n")
        self.assertEqual(self.run_command("record", "--key", self.key)[0], 1)


class StagedTests(Case):
    """The pre-commit hook's skip: Cargo runs unless the staged key is HEAD's."""

    def setUp(self):
        super().setUp()
        self.repo.write(".forgejo/workflows/fold.yml", "name: fold\n")
        self.repo.write("crates/leaf/src/extra.rs", "\n")
        self.repo.commit("files to edit and delete")

    def skipped(self):
        before = os.getcwd()
        os.chdir(self.repo.root)
        try:
            with contextlib.redirect_stdout(io.StringIO()) as output:
                code = gate.main(["staged"])
        finally:
            os.chdir(before)
        self.assertEqual("skipping cargo" in output.getvalue(), code == 0)
        return code == 0

    def stage(self, path, text="# changed\n"):
        self.repo.git("reset", "-q", "--hard")
        if text is None:
            (self.repo.root / path).unlink()
        else:
            self.repo.write(path, text)
        self.repo.git("add", "-A", "--", path)

    def test_the_skip_decision(self):
        for label, path, text, skip in (
            ("docs only", "manual/guide.md", "new\n", True),
            ("a workflow only", ".forgejo/workflows/fold.yml", "name: other\n", True),
            ("a .rs file", "crates/leaf/src/extra.rs", "pub fn added() {}\n", False),
            ("Cargo.lock", "Cargo.lock", "# lock v2\n", False),
            ("a deleted .rs file", "crates/leaf/src/extra.rs", None, False),
        ):
            with self.subTest(label):
                self.stage(path, text)
                self.assertEqual(self.skipped(), skip)

    def test_only_what_is_staged_is_judged(self):
        self.stage("manual/guide.md", "new\n")
        self.repo.write("crates/leaf/src/extra.rs", "pub fn not_staged() {}\n")
        self.assertTrue(self.skipped())

    def test_the_index_git_hands_the_hook_is_the_one_judged(self):
        # `git commit -a` and `git commit <paths>` run the hook on a temporary index.
        self.stage("manual/guide.md", "new\n")
        other = str(self.repo.root / ".git/commit-index")
        with mock.patch.dict(os.environ, {"GIT_INDEX_FILE": other}):
            self.repo.git("read-tree", "HEAD")
            self.repo.write("crates/leaf/src/extra.rs", "pub fn committed_by_path() {}\n")
            self.repo.git("add", "--", "crates/leaf/src/extra.rs")
            self.assertFalse(self.skipped())
        self.assertTrue(self.skipped())

    def test_nothing_staged_or_no_key_runs_cargo(self):
        self.assertFalse(self.skipped())
        self.stage("Makefile", None)
        self.assertFalse(self.skipped())


def job(name):
    return WORKFLOW.split(f"\n  {name}:\n", 1)[1].split("\n  rust_units:\n" if name == "rust_gate_reuse"
                                                     else "\n  rust_gate_reuse:\n", 1)[0]


class LaneTests(unittest.TestCase):
    def test_only_a_proved_pass_keeps_the_compile_job_from_running(self):
        compile_job = job("rust_compile")
        self.assertIn("needs: [scope, structure, rust_gate_reuse]", compile_job)
        # `!=`: a lookup that failed, was cancelled or said nothing runs the gate.
        condition = " ".join(compile_job.split("    if: >-\n", 1)[1].split("    #", 1)[0].split())
        self.assertEqual(condition, "github.server_url != 'https://github.com' && ( !cancelled() && "
                         "needs.scope.result == 'success' && needs.structure.result == 'success' && "
                         "(needs.scope.outputs.rust == 'true') && needs.rust_gate_reuse.outputs.reused != 'true' )")

    def test_the_lookup_runs_without_a_compile_vm_and_a_hit_still_checks_formatting(self):
        lookup = job("rust_gate_reuse")
        self.assertIn("runs-on: [ci-fleet-plurx-light-v1]", lookup)
        self.assertIn("run: python3 -m validation.rust_gate lookup", lookup)
        formatting = lookup.split("- name: Check formatting", 1)[1].split("- name:", 1)[0]
        self.assertIn("if: steps.lookup.outputs.reused == 'true'", formatting)
        self.assertIn("run: make fmt-check", formatting)
        # A failed format check is not a hit: the compile job then gives the verdict.
        self.assertIn("continue-on-error: true", formatting)
        self.assertIn("reused: ${{ steps.lookup.outputs.reused == 'true' && "
                      "steps.formatting.outcome == 'success' && 'true' || 'false' }}", lookup)

    def test_the_receipt_follows_a_passed_gate_and_cannot_fail_it(self):
        after = job("rust_compile").split("run: make fast-rust-gate\n", 1)[1]
        record = after.split("- name: Record the pass for reuse", 1)[1].split("- name:", 1)[0]
        upload = after.split("- name: Publish the pass for reuse", 1)[1].split("- name:", 1)[0]
        for step in (record, upload):
            self.assertIn("continue-on-error: true", step)
            self.assertNotIn("always()", step)
        self.assertIn("if: steps.receipt.outcome == 'success'", upload)
        self.assertIn(f"path: {gate.RECEIPT}", upload)

    def test_the_promotion_gate_accepts_a_skipped_gate_only_with_proof(self):
        rows = {
            # required, compile, lookup, reused: accepted
            ("true", "success", "success", "false"): True,
            ("true", "success", "failure", ""): True,
            ("true", "skipped", "success", "true"): True,
            ("true", "skipped", "success", "false"): False,
            ("true", "skipped", "success", ""): False,
            ("true", "skipped", "failure", "true"): False,
            ("true", "skipped", "skipped", ""): False,
            ("true", "skipped", "cancelled", "true"): False,
            ("true", "failure", "success", "true"): False,
            ("true", "cancelled", "success", "true"): False,
            ("false", "skipped", "skipped", ""): True,
            ("false", "failure", "skipped", ""): False,
            ("", "skipped", "success", "true"): False,
        }
        for (required, compiled, lookup, reused), accepted in rows.items():
            with self.subTest(required=required, compiled=compiled, lookup=lookup, reused=reused):
                result = main_promotion_gate(RUST_REQUIRED=required, RUST_RESULT=compiled,
                                             RUST_REUSE_RESULT=lookup, RUST_REUSED=reused)
                self.assertEqual(result.returncode == 0, accepted, result.stdout)


if __name__ == "__main__":
    unittest.main()
