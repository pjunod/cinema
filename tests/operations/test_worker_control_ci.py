"""Contracts for production worker controller proof selection and promotion."""

import io
import json
import hashlib
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
import zipfile
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ".forgejo/workflows/main-fast-lane.yml"


def job_block(source: str, name: str) -> str:
    start = source.index(f"\n  {name}:\n") + 1
    following = re.search(r"\n  [a-zA-Z0-9_-]+:\n", source[start:])
    end = start + following.start() if following else len(source)
    return source[start:end]


def step_block(source: str, name: str) -> str:
    start = source.index(f"      - name: {name}\n")
    following = re.search(r"\n      - name:", source[start + 1 :])
    end = start + 1 + following.start() if following else len(source)
    return source[start:end]


class WorkerControlCiTests(unittest.TestCase):
    def setUp(self) -> None:
        self.workflow = (ROOT / WORKFLOW).read_text(encoding="utf-8")
        self.proof = job_block(self.workflow, "worker_control_proof")
        self.gate = job_block(self.workflow, "promotion_gate")

    def test_proof_job_selects_only_relevant_source_changes(self) -> None:
        self.assertIn("needs: scope", self.proof)
        condition = " ".join(self.proof.split("    runs-on:")[0].split("    if: >-")[1].split())
        # A ready PR's requested lane only (docs/ci/REQUESTED-LANE.md).
        self.assertIn("github.event.pull_request.draft == false", condition)
        self.assertIn("needs.scope.outputs.lane_requested == 'true'", condition)
        self.assertIn("needs.scope.outputs.worker_control == 'true'", condition)
        # Scope decides selection (validation/worker_control_scope.py); the job
        # carries no second, divergent path list and runs every step it has.
        self.assertNotIn("Select affected worker controller proof inputs", self.proof)
        self.assertNotIn("worker-control-inputs", self.workflow)
        self.assertNotIn("git diff", self.proof)

    def test_scope_owns_the_one_list_of_proof_inputs(self) -> None:
        from validation import source_gate_landing, worker_control_scope as selection

        for path in (
            "crates/plurx-worker-control/src/lib.rs",
            "crates/plurxd-app/src/library_work.rs",
            "crates/plurxd-app/src/library_work/env.rs",
            "crates/plurxd/Cargo.toml",
            "crates/plurxd-app/Cargo.toml",
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            "scripts/check-worker-control",
            "validation/worker_control_resume.py",
            "formal/worker-control/toolchain.json",
            WORKFLOW,
        ):
            with self.subTest(path=path):
                self.assertTrue(selection.is_input(path))
        for path in ("crates/plurxd-app/src/library_work/other.rs", "crates/plurx-worker-controller/x",
                     "docs/ci/REQUESTED-LANE.md", "crates/plurxd/src/main.rs", "Cargo.toml.orig"):
            with self.subTest(path=path):
                self.assertFalse(selection.is_input(path))
        # Every file input exists, and the landing verifier governs the same files.
        for path in selection.INPUT_FILES:
            self.assertTrue((ROOT / path).is_file(), path)
        self.assertEqual(set(source_gate_landing.WORKER_REQUIRED_PATHS) - set(selection.INPUT_FILES), set())
        self.assertEqual(set(selection.INPUT_FILES) - set(source_gate_landing.WORKER_REQUIRED_PATHS),
                         {WORKFLOW})

    def test_selected_inputs_run_pinned_full_proof_and_preserve_attempt(self) -> None:
        # Kani's goto-cc needs gcc; the pinned CI image carries it, Python
        # 3.12.15 and rustc 1.97.1, so no host-specific installs remain.
        header = self.proof.split("    steps:\n", 1)[0]
        self.assertIn("    container:\n", header)
        self.assertIn("/noirr/plurx-ci@sha256:"
                      "6a989b4d92f55b29befa9eae08f9cd59940b3067d771629549ebf5ab1f4d433d", header)
        self.assertIn("        password: ${{ secrets.CI_REGISTRY_PULL_TOKEN }}\n", header)
        self.assertIn("        shell: bash\n", header)
        self.assertNotIn("dtolnay/rust-toolchain", self.proof)
        self.assertNotIn("python-build-standalone", self.proof)
        prerequisites = step_block(self.proof, "Require the pinned image's proof prerequisites")
        self.assertIn("sys.version_info[:3] == (3, 12, 15)", prerequisites)
        self.assertIn("rustc +1.97.1 --version | grep -F 'rustc 1.97.1 '", prerequisites)
        self.assertIn("gcc -dumpfullversion", prerequisites)
        self.assertLess(self.proof.index("Require the pinned image's proof prerequisites"),
                        self.proof.index("Run the pinned production worker controller proof"))
        ownership = step_block(self.proof, "Restore persistent runner workspace ownership")
        self.assertIn("if: always()", ownership)
        self.assertIn('chown -R "$owner" "$GITHUB_WORKSPACE"', ownership)

        resume = step_block(self.proof, "Prepare same-PR worker proof resumption")
        self.assertIn("GITHUB_TOKEN: ${{ github.token }}", resume)
        self.assertIn("python3 -m validation.worker_control_resume", resume)

        run = step_block(self.proof, "Run the pinned production worker controller proof")
        self.assertNotIn("        if:", run)
        self.assertIn("scripts/check-worker-control full", run)
        self.assertIn("--cache-dir target/worker-control-tools", run)
        self.assertIn("target/verification/worker-control-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT", run)
        self.assertIn("--provision", run)
        self.assertIn("--resume-from", run)
        self.assertIn("steps.worker-control-resume.outputs.resume_dir", run)
        self.assertNotIn("continue-on-error", run)

        artifact = step_block(self.proof, "Preserve worker controller proof receipts and logs")
        self.assertIn("if: always()\n", artifact)
        self.assertIn("target/verification/worker-control-${{ github.run_id }}-${{ github.run_attempt }}/", artifact)
        self.assertIn("if-no-files-found: error", artifact)
        self.assertRegex(artifact, r"retention-days:\s*90\b")

        provenance = step_block(self.proof, "Attach worker proof resume provenance")
        self.assertIn("always()", provenance)
        self.assertIn('test -s "$output_dir/receipt.json"', provenance)
        self.assertIn('cp -- "$origin" "$output_dir/resume-origin.json"', provenance)

    def test_worker_cache_uses_its_manifest_and_drops_auth_before_proof(self) -> None:
        cache = step_block(self.proof, "Cache the pinned worker controller toolchain")
        self.assertIn(
            "PLURX_WORKER_CACHE_BASE: ${{ github.server_url }}/api/packages/noirr/generic/plurx-worker-control-toolchain",
            cache,
        )
        self.assertIn("PLURX_WORKER_CACHE_TOKEN: ${{ secrets.CI_REGISTRY_PULL_TOKEN }}", cache)
        self.assertLess(self.proof.index(cache), self.proof.index(
            "      - name: Run the pinned production worker controller proof\n"
        ))
        run = cache.split("        run: |\n", 1)[1]
        run = "\n".join(line.removeprefix("          ") for line in run.splitlines())
        manifest_path = ROOT / "formal/worker-control/toolchain.json"
        manifest = json.loads(manifest_path.read_text())
        archive = manifest["platforms"]["Linux-x86_64"]["archive"]
        version = hashlib.sha256(manifest_path.read_bytes()).hexdigest()
        base = "http://forge.invalid/api/packages/noirr/generic/plurx-worker-control-toolchain"
        destination = f"target/worker-control-tools/archives/{archive}"
        token = "offline-contract-token"
        variants = {
            "valid": run,
            "wrong-manifest": run.replace("formal/worker-control/toolchain.json",
                                          "formal/durable-jobs/toolchain.json"),
            "wrong-tool": run.replace(archive, "tla2tools-1.7.4.jar"),
            "redirect": run.replace("curl -q ", "curl -q --location "),
            "auth-retained": run.replace("unset PLURX_WORKER_CACHE_TOKEN", ":"),
            "wrong-cache": run.replace("target/worker-control-tools/archives",
                                       "target/formal-toolchain-seed"),
        }
        scratch = ROOT / "target/worker-cache-contract"
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=scratch) as temporary:
            fixture = Path(temporary)
            binary = fixture / "bin"
            binary.mkdir()
            curl = binary / "curl"
            curl.write_text("""#!/usr/bin/env python3
import os, sys
from pathlib import Path
args = sys.argv[1:]
assert args[0] == '-q'
assert not set(args) & {'-L', '--location', '--location-trusted', '-k', '--insecure'}
def option(name):
    return args[args.index(name) + 1]
assert option('--proto') == '=http,https'
assert option('--max-filesize') == '268435456'
assert 0 < int(option('--connect-timeout')) <= 15
assert 0 < int(option('--max-time')) <= 240
assert option('--user') == 'noirr:' + os.environ['CACHE_CONTRACT_TOKEN']
urls = [arg for arg in args if arg.startswith(('http://', 'https://'))]
assert urls == [os.environ['CACHE_CONTRACT_URL']]
assert option('--output') == os.environ['CACHE_CONTRACT_OUTPUT']
Path(option('--output')).write_bytes(b'offline pinned archive fixture')
""")
            curl.chmod(0o755)
            for name, commands in variants.items():
                with self.subTest(variant=name):
                    case = fixture / name
                    case.mkdir()
                    for relative in ("formal/worker-control/toolchain.json",
                                     "formal/durable-jobs/toolchain.json"):
                        target = case / relative
                        target.parent.mkdir(parents=True, exist_ok=True)
                        target.write_bytes((ROOT / relative).read_bytes())
                    env = dict(os.environ, PATH=str(binary) + os.pathsep + os.environ["PATH"],
                               PLURX_WORKER_CACHE_BASE=base, PLURX_WORKER_CACHE_TOKEN=token,
                               CACHE_CONTRACT_TOKEN=token,
                               CACHE_CONTRACT_URL=f"{base}/{version}/{archive}",
                               CACHE_CONTRACT_OUTPUT=destination)
                    env.pop("BASH_ENV", None)
                    proof = '\ntest -z "${PLURX_WORKER_CACHE_TOKEN+x}"\n'
                    proof += f'test -s "{destination}"\nprintf "proof-ready\\n"\n'
                    result = subprocess.run(["bash", "--noprofile", "--norc", "-c", commands + proof],
                                            cwd=case, env=env, capture_output=True, text=True)
                    if name == "valid":
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual(result.stdout, "proof-ready\n")
                        self.assertNotIn(token, result.stdout + result.stderr)
                        files = [str(item.relative_to(case)) for item in (case / "target").rglob("*")
                                 if item.is_file()]
                        self.assertEqual(files, [destination])
                    else:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertNotIn("proof-ready", result.stdout)

    def test_promotion_gate_requires_worker_proof_success(self) -> None:
        self.assertIn("- worker_control_proof", self.gate)
        self.assertIn("WORKER_CONTROL_RESULT: ${{ needs.worker_control_proof.result }}", self.gate)
        self.assertIn("WORKER_CONTROL_REQUIRED: ${{ needs.scope.outputs.worker_control }}", self.gate)
        self.assertIn('echo "The required production worker controller proof ended with:', self.gate)

    def run_gate(self, **outputs) -> subprocess.CompletedProcess:
        """Run the gate's actual prerequisite shell block."""
        run = self.gate.split("        run: |\n", 1)[1]
        lines = []
        for line in run.splitlines():
            if line.strip() and not line.startswith("          "):
                break
            lines.append(line.removeprefix("          "))
        values = dict(PAPERWORK_RESULT="success", SCOPE_RESULT="success", STRUCTURE_RESULT="success",
                      PREFLIGHT_RESULT="success", RUST_UNITS_REQUIRED="true", RUST_UNITS_RESULT="success",
                      RUST_REQUIRED="false", RUST_REUSE_RESULT="skipped", RUST_REUSED="",
                      RUST_RESULT="skipped", WEB_RESULT="skipped", APPLE_RESULT="skipped",
                      APPLE_REQUIRED="false", DESKTOP_MACOS_REQUIRED="false",
                      ANDROID_RESULT="skipped", **outputs)
        environment = {key: value for key, value in os.environ.items()
                       if key not in {"WORKER_CONTROL_REQUIRED", "WORKER_CONTROL_RESULT"}}
        environment.update({key: value for key, value in values.items() if value is not None})
        return subprocess.run(["bash", "-e", "-o", "pipefail", "-c", "\n".join(lines)],
                              env=environment, capture_output=True, text=True)

    def test_gate_accepts_a_skipped_proof_only_when_scope_left_it_unselected(self) -> None:
        unaffected = self.run_gate(WORKER_CONTROL_REQUIRED="false", WORKER_CONTROL_RESULT="skipped")
        self.assertEqual(unaffected.returncode, 0, unaffected.stdout + unaffected.stderr)
        for result in ("success", "failure", "cancelled", ""):
            with self.subTest(unselected=result):
                self.assertNotEqual(self.run_gate(WORKER_CONTROL_REQUIRED="false",
                                                  WORKER_CONTROL_RESULT=result).returncode, 0)

    def test_gate_requires_a_selected_proof_to_succeed(self) -> None:
        affected = self.run_gate(WORKER_CONTROL_REQUIRED="true", WORKER_CONTROL_RESULT="success")
        self.assertEqual(affected.returncode, 0, affected.stdout + affected.stderr)
        for result in ("skipped", "failure", "cancelled", ""):
            with self.subTest(selected=result):
                refused = self.run_gate(WORKER_CONTROL_REQUIRED="true", WORKER_CONTROL_RESULT=result)
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn("required production worker controller proof", refused.stdout)

    def test_gate_refuses_a_missing_or_invalid_proof_scope(self) -> None:
        for required in (None, "", "TRUE", "maybe"):
            with self.subTest(required=required):
                for result in ("success", "skipped"):
                    self.assertNotEqual(self.run_gate(WORKER_CONTROL_REQUIRED=required,
                                                      WORKER_CONTROL_RESULT=result).returncode, 0)


class WorkerControlSelectionTests(unittest.TestCase):
    """validation/worker_control_scope.py against a real Git history."""

    def setUp(self) -> None:
        from validation import worker_control_scope as selection

        self.selection = selection
        scratch = ROOT / "target/worker-control-scope-fixtures"
        scratch.mkdir(parents=True, exist_ok=True)
        temporary = tempfile.TemporaryDirectory(dir=scratch)
        self.addCleanup(temporary.cleanup)
        self.repo = Path(temporary.name)
        self.git("init", "--quiet")
        self.write("README.md", "base\n")
        self.write("crates/plurx-worker-control/src/lib.rs", "pub fn proof() {}\n")
        self.base = self.commit()

    def git(self, *arguments: str) -> str:
        return subprocess.check_output(["git", *arguments], cwd=self.repo,
                                       stderr=subprocess.DEVNULL).decode().strip()

    def write(self, path: str, text: str) -> None:
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def commit(self) -> str:
        self.git("add", "-A")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "--quiet", "--allow-empty", "-m", "fixture")
        return self.git("rev-parse", "HEAD")

    def event(self, base, head):
        return {"pull_request": {"base": {"sha": base}, "head": {"sha": head}}}

    def test_an_unaffected_pr_does_not_select_the_proof(self) -> None:
        self.write("README.md", "changed\n")
        self.write("crates/plurxd/src/main.rs", "fn main() {}\n")
        head = self.commit()
        self.assertFalse(self.selection.affected(self.base, head, self.repo))
        self.assertFalse(self.selection.affected_by_event(self.event(self.base, head), self.repo))

    def test_an_input_change_selects_the_proof(self) -> None:
        for path in ("crates/plurx-worker-control/src/lib.rs", "Cargo.lock",
                     ".forgejo/workflows/main-fast-lane.yml", "formal/worker-control/new.json"):
            with self.subTest(path=path):
                self.write(path, f"changed {path}\n")
                head = self.commit()
                self.assertTrue(self.selection.affected_by_event(self.event(self.base, head), self.repo))
                self.base = head

    def test_a_deleted_input_selects_the_proof(self) -> None:
        (self.repo / "crates/plurx-worker-control/src/lib.rs").unlink()
        head = self.commit()
        self.assertTrue(self.selection.affected(self.base, head, self.repo))

    def test_renaming_an_input_out_of_the_proof_paths_selects_the_proof(self) -> None:
        # Git's default rename detection would list only docs/moved.rs.
        (self.repo / "docs").mkdir(exist_ok=True)
        (self.repo / "crates/plurx-worker-control/src/lib.rs").rename(self.repo / "docs/moved.rs")
        head = self.commit()
        self.assertTrue(self.selection.affected(self.base, head, self.repo))

    def test_the_runner_tests_landing_governs_select_the_proof(self) -> None:
        self.write("tests/operations/test_worker_control_runner.py", "# changed\n")
        head = self.commit()
        self.assertTrue(self.selection.affected(self.base, head, self.repo))

    def test_missing_shas_or_an_unreadable_diff_select_the_proof(self) -> None:
        head = self.commit()
        for event in ({}, None, {"pull_request": None}, {"pull_request": {}},
                      self.event(None, head), self.event(self.base, None), self.event("", head),
                      self.event(self.base, ""), {"pull_request": {"base": self.base, "head": head}}):
            with self.subTest(event=event):
                self.assertTrue(self.selection.affected_by_event(event, self.repo))
        self.assertTrue(self.selection.affected(self.base, "f" * 40, self.repo))
        self.assertTrue(self.selection.affected(self.base, head, self.repo / "absent"))

    def test_lane_scope_publishes_the_selection(self) -> None:
        from validation.lane_request import scope

        self.write("README.md", "changed\n")
        unaffected = self.commit()
        # An upstream `worker_control` line never survives: scope replaces it.
        lines = ["rust=true", "worker_control=true"]
        def selected(event):
            return self.selection.affected_by_event(event, self.repo)
        out = dict(line.split("=", 1) for line in scope(lines, self.event(self.base, unaffected), selected))
        self.assertEqual(out["worker_control"], "false")
        out = dict(line.split("=", 1) for line in scope(["worker_control=false"], {}, selected))
        self.assertEqual(out["worker_control"], "true")


class SourceGateWorkerProofTests(unittest.TestCase):
    """The manual source-gate route accepts a proof its origin lane did not select."""

    def verify(self, status: str):
        from validation import source_gate_landing as source

        job = {"id": 9, "name": "production worker controller proof", "run_id": 5, "repo_id": 1,
               "owner_id": 2, "attempt": 1, "status": status}
        api = unittest.mock.Mock()
        api.pages.return_value = [job]
        api.bytes.return_value = b"task 77 worker_control_proof pull_request\n"
        with patch.object(source, "require_unchanged_worker_inputs", return_value="d" * 64) as unchanged:
            result = source.worker_proof(api, "a" * 40, "b" * 40, {"run": 5, "prior": "c" * 40},
                                         ROOT, 1, 2)
        unchanged.assert_called_once()
        return result, api

    def test_an_unselected_proof_is_accepted_on_identical_inputs(self) -> None:
        result, api = self.verify("skipped")
        self.assertEqual(result, "d" * 64)
        api.bytes.assert_not_called()

    def test_a_failed_or_cancelled_proof_is_refused(self) -> None:
        from validation import python_unit_receipts as receipts

        for status in ("failure", "cancelled", "waiting"):
            with self.subTest(status=status), self.assertRaises(receipts.ReceiptError):
                self.verify(status)

    def test_changed_inputs_refuse_before_any_status(self) -> None:
        from validation import python_unit_receipts as receipts
        from validation import source_gate_landing as source

        api = unittest.mock.Mock()
        with patch.object(source, "require_unchanged_worker_inputs",
                          side_effect=receipts.ReceiptError("changed")), self.assertRaises(receipts.ReceiptError):
            source.worker_proof(api, "a" * 40, "b" * 40, {"run": 5, "prior": "c" * 40}, ROOT, 1, 2)
        api.pages.assert_not_called()


class WorkerControlResumeFixtures(unittest.TestCase):
    """Exercise the Forgejo run/job shape and selective proof evidence hydration."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture_scratch = ROOT / "target/worker-control-resume-fixtures"
        cls.fixture_scratch.mkdir(parents=True, exist_ok=True)

    def setUp(self) -> None:
        from validation import worker_control_resume as resume
        trust = patch.object(resume, "invocation_trust", return_value={"decision": "fixture_only"})
        trust.start()
        self.addCleanup(trust.stop)
        self.scope = {
            "repository": 1,
            "pr": 1260,
            "branch": "codex/admission-rust-refinement",
            "base": "main",
            "workflow": "main-fast-lane.yml",
        }
        self.run = {
            "id": 5811,
            "workflow_id": "main-fast-lane.yml",
            "status": "running",
            "event": "pull_request",
            "prettyref": "#1260",
            "commit_sha": "6fb7996f2b44c98ed0c33a2eb0695a42c023d766",
            "repository": {"id": 1},
            "event_payload": json.dumps({
                "number": 1260,
                "repository": {"id": 1},
                "pull_request": {
                    "number": 1260,
                    "head": {"ref": "codex/admission-rust-refinement",
                             "sha": "6fb7996f2b44c98ed0c33a2eb0695a42c023d766",
                             "repo": {"id": 1}},
                    "base": {"ref": "main", "repo": {"id": 1}},
                },
            }),
        }
        self.job = {
            "id": 56598,
            "name": "production worker controller proof",
            "status": "failure",
            "attempt": 1,
            "task_id": 22458,
            "repo_id": 1,
            "run_id": 5811,
        }
        self.artifact = {
            "id": 7811,
            "name": "worker-control-proof-5811-1",
            "run_id": 5811,
            "size_in_bytes": 15_143_261,
            "expired": False,
        }

    def api(self, run=None, job=None, artifact=None, upload_sha=None):
        run = self.run if run is None else run
        job = self.job if job is None else job
        artifact = self.artifact if artifact is None else artifact
        commit = run["commit_sha"]
        upload_sha = "a" * 64 if upload_sha is None else upload_sha
        return _WorkerProofApi(run, job, artifact,
                               f"{commit}:refs/remotes/pull/1260/head\n"
                               f"SHA256 hash of uploaded artifact zip is {upload_sha}\n"
                               f"Artifact {artifact['name']} has been successfully uploaded! "
                               f"Final size is {artifact['size_in_bytes']} bytes. "
                               f"Artifact ID is {artifact['id']}\n")

    def test_failed_and_successful_forgejo_jobs_are_eligible(self) -> None:
        from validation import worker_control_resume as resume

        for status in ("failure", "success"):
            with self.subTest(status=status):
                job = dict(self.job, status=status)
                candidate = resume.artifact_for_run(self.api(job=job), self.scope, self.run, 5900, self.run["commit_sha"], ROOT)
                self.assertIsNotNone(candidate)
                self.assertEqual(candidate[1]["status"], status)

    def test_run_selection_records_forgejo_job_status(self) -> None:
        from validation import worker_control_resume as resume

        archive = b"archive bytes"
        artifact = dict(self.artifact, size_in_bytes=len(archive))
        api = self.api(artifact=artifact, upload_sha=hashlib.sha256(archive).hexdigest())
        with patch.object(resume, "archive_bytes", return_value=archive):
            candidate = resume.find_prior(api, self.scope, 5900, self.run["commit_sha"], ROOT)
        self.assertEqual(candidate["job_result"], "failure")
        self.assertEqual(candidate["attempt"], 1)
        self.assertEqual(candidate["run_id"], 5811)

    def test_minimal_main_context_resolves_canonical_pr_before_selection(self) -> None:
        from validation import worker_control_resume as resume

        archive = b"context fixture archive"
        artifact = dict(self.artifact, size_in_bytes=len(archive))
        api = self.api(artifact=artifact, upload_sha=hashlib.sha256(archive).hexdigest())
        api.repository = {"id": 1}
        api.pull_number = 1260
        api.pull = {
            "state": "open",
            "head": {"ref": self.scope["branch"], "sha": self.run["commit_sha"],
                     "repo": {"id": 1}},
            "base": {"ref": "main", "repo": {"id": 1}},
        }
        minimal_scope = {"repository": 1, "pr": 1260}
        with patch.object(resume.adoption, "api_context",
                          return_value=(api, minimal_scope, self.run["commit_sha"], 5900)):
            resolved_api, scope, commit, current_run = resume.current_context()
        self.assertEqual(scope, {
            "repository": 1, "pr": 1260, "branch": "codex/admission-rust-refinement",
            "base": "main", "workflow": "main-fast-lane.yml",
        })
        self.assertEqual((commit, current_run), (self.run["commit_sha"], 5900))
        with patch.object(resume, "archive_bytes", return_value=archive):
            candidate = resume.find_prior(resolved_api, scope, current_run, commit, ROOT)
        self.assertEqual(candidate["artifact_id"], 7811)
        self.assertEqual(candidate["job_result"], "failure")

    def test_current_run_wrong_pr_and_unassigned_jobs_are_rejected(self) -> None:
        from validation import python_unit_receipts as receipts
        from validation import worker_control_resume as resume

        api = self.api()
        self.assertIsNone(resume.artifact_for_run(api, self.scope, self.run, 5811, self.run["commit_sha"], ROOT))
        self.assertEqual(api.run_reads, 0)

        wrong_pr = dict(self.scope, pr=1261)
        with self.assertRaises(receipts.ReceiptError):
            resume.artifact_for_run(self.api(), wrong_pr, self.run, 5900, self.run["commit_sha"], ROOT)

        unassigned = dict(self.job, task_id=0)
        self.assertIsNone(resume.artifact_for_run(self.api(job=unassigned), self.scope, self.run, 5900, self.run["commit_sha"], ROOT))

    def test_list_prefilter_avoids_detail_reads_for_wrong_pr_or_event(self) -> None:
        from validation import worker_control_resume as resume

        for changed in ({"prettyref": "#999"}, {"event": "push"}):
            api = self.api(run=dict(self.run, **changed))
            with patch.object(resume, "archive_bytes") as download:
                self.assertIsNone(resume.find_prior(api, self.scope, 5900, self.run["commit_sha"], ROOT))
            self.assertEqual(api.run_reads, 0)
            download.assert_not_called()

    def test_unreviewed_invocation_rejects_before_artifact_download(self) -> None:
        from validation import python_unit_receipts as receipts
        from validation import worker_control_resume as resume

        api = self.api()
        with patch.object(resume, "invocation_trust", side_effect=receipts.ReceiptError("unreviewed")), \
                patch.object(resume, "archive_bytes") as download:
            self.assertIsNone(resume.find_prior(api, self.scope, 5900, self.run["commit_sha"], ROOT))
        download.assert_not_called()

    def test_safe_archive_extracts_only_receipts_logs_and_source(self) -> None:
        from validation import worker_control_resume as resume

        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("t1_example.json", b"{}")
            archive.writestr("t1_example.log", b"VERIFICATION: SUCCESSFUL\n")
            archive.writestr("source/Cargo.toml", b"[package]\n")
            archive.writestr("source/src/lib.rs", b"pub fn safe() {}\n")
            archive.writestr("source/src/library_driver.rs", b"pub fn driver() {}\n")
            archive.writestr("build/ignored.bin", b"not needed")
        with tempfile.TemporaryDirectory(dir=self.fixture_scratch) as scratch:
            destination = Path(scratch) / "prior"
            destination.mkdir()
            count, byte_count = resume.extract_evidence(buffer.getvalue(), destination)
            self.assertEqual(count, 5)
            self.assertEqual(byte_count, sum(len(value) for value in
                                             (b"{}", b"VERIFICATION: SUCCESSFUL\n",
                                              b"[package]\n", b"pub fn safe() {}\n",
                                              b"pub fn driver() {}\n")))
            self.assertTrue((destination / "source/src/lib.rs").is_file())
            self.assertTrue((destination / "source/src/library_driver.rs").is_file())
            self.assertFalse((destination / "build/ignored.bin").exists())

    def test_resume_source_allowlist_accepts_exact_driver_and_rejects_neighbor_paths(self) -> None:
        from validation import worker_control_resume as resume

        self.assertTrue(resume.selected_path(("source", "src", "library_driver.rs"), False))
        for path in (("source", "src", "nested", "library_driver.rs"),
                     ("source", "src", "library_driver.rs.bak"),
                     ("source", "src", "build.rs")):
            with self.subTest(path=path):
                self.assertFalse(resume.selected_path(path, False))

    def test_unsafe_archive_member_is_rejected(self) -> None:
        from validation import python_unit_receipts as receipts
        from validation import worker_control_resume as resume

        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("../escape.log", b"bad")
        with tempfile.TemporaryDirectory(dir=self.fixture_scratch) as scratch:
            with self.assertRaises(receipts.ReceiptError):
                resume.extract_evidence(buffer.getvalue(), Path(scratch))


class WorkerControlInvocationTrustTests(unittest.TestCase):
    """Real Git blob identities, independent of receipt self-reports."""

    def setUp(self) -> None:
        from validation import worker_control_resume as resume

        self.resume = resume
        scratch = ROOT / "target/worker-control-invocation-fixtures"
        scratch.mkdir(parents=True, exist_ok=True)
        temporary = tempfile.TemporaryDirectory(dir=scratch)
        self.addCleanup(temporary.cleanup)
        self.workspace = Path(temporary.name)
        self.git("init", "--quiet")
        for path in resume.INVOCATION_PATHS:
            target = self.workspace / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(("original " + path + "\n\n").encode())
        self.prior = self.commit()
        self.prior_digests = resume.invocation_digests(self.prior, self.workspace)
        (self.workspace / resume.INVOCATION_PATHS[0]).write_bytes(b"changed honest runner\n")
        self.current = self.commit()
        self.policy = {"schema_version": 1, "entries": []}
        self.write_policy()

    def git(self, *arguments):
        return subprocess.check_output(["git", *arguments], cwd=self.workspace,
                                       stderr=subprocess.DEVNULL).decode().strip()

    def commit(self):
        self.git("add", ".")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "--quiet", "-m", "fixture invocation")
        return self.git("rev-parse", "HEAD")

    def write_policy(self):
        (self.workspace / self.resume.REVIEWED_POLICY).write_text(json.dumps(self.policy) + "\n")

    def entry(self):
        return {"source_commit": self.prior, "digests": self.prior_digests,
                "review_basis": {"original_review": "fixture original review",
                                 "delta_review": "fixture delta review"},
                "coordinator_attestation": "fixture exact historical compatibility decision"}

    def test_changed_actual_runner_rejects_without_reviewed_exception(self):
        from validation.python_unit_receipts import ReceiptError

        with self.assertRaises(ReceiptError):
            self.resume.invocation_trust(self.prior, self.current, self.workspace)

    def test_identical_actual_tuple_is_strict_default(self):
        result = self.resume.invocation_trust(self.current, self.current, self.workspace)
        self.assertEqual(result["decision"], "identical_invocation")
        self.assertIsNone(result["reviewed_compatibility"])
        self.assertEqual(result["prior_digests"], result["current_digests"])

    def test_exact_reviewed_tuple_records_actual_git_bytes_and_basis(self):
        self.policy["entries"] = [self.entry()]
        self.write_policy()
        result = self.resume.invocation_trust(self.prior, self.current, self.workspace)
        self.assertEqual(result["decision"], "explicit_reviewed_compatibility")
        self.assertEqual(result["reviewed_compatibility"], self.entry())
        self.assertEqual(result["prior_digests"], self.prior_digests)
        self.assertEqual(result["current_digests"], self.resume.invocation_digests(self.current, self.workspace))
        self.assertEqual(result["policy_sha256"], hashlib.sha256(
            (self.workspace / self.resume.REVIEWED_POLICY).read_bytes()).hexdigest())
        path = self.resume.INVOCATION_PATHS[0]
        original = ("original " + path + "\n\n").encode()
        self.assertEqual(result["prior_digests"][path], hashlib.sha256(original).hexdigest())
        self.assertNotEqual(result["prior_digests"][path], hashlib.sha256(original.rstrip()).hexdigest())

    def test_reviewed_runner_does_not_authorize_changed_workflow_or_manifest(self):
        from validation.python_unit_receipts import ReceiptError

        for path in self.resume.INVOCATION_PATHS[1:]:
            for original in self.resume.INVOCATION_PATHS:
                (self.workspace / original).write_bytes(("original " + original + "\n\n").encode())
            (self.workspace / path).write_bytes(b"unreviewed historical invocation\n")
            changed = self.commit()
            self.policy["entries"] = [dict(self.entry(), source_commit=changed)]
            self.write_policy()
            with self.subTest(path=path), self.assertRaises(ReceiptError):
                self.resume.invocation_trust(changed, self.current, self.workspace)

    def test_policy_schema_duplicates_and_bad_digests_fail_closed(self):
        from validation.python_unit_receipts import ReceiptError

        entry = self.entry()
        bad_entry = dict(entry, digests=dict(entry["digests"], **{self.resume.INVOCATION_PATHS[0]: "bad"}))
        for policy in ({"schema_version": 2, "entries": []},
                       {"schema_version": True, "entries": []},
                       {"schema_version": 1, "entries": [], "unknown": 1},
                       {"schema_version": 1, "entries": [entry, entry]},
                       {"schema_version": 1, "entries": [bad_entry]},
                       {"schema_version": 1, "entries": [dict(entry, unknown=True)]}):
            self.policy = policy
            self.write_policy()
            with self.subTest(policy=policy), self.assertRaises(ReceiptError):
                self.resume.invocation_trust(self.current, self.current, self.workspace)
        (self.workspace / self.resume.REVIEWED_POLICY).write_text(
            '{"schema_version":1,"schema_version":1,"entries":[]}')
        with self.assertRaises(ReceiptError):
            self.resume.invocation_trust(self.current, self.current, self.workspace)

    def test_unavailable_or_invalid_commit_and_oversized_blob_fail_closed(self):
        from validation.python_unit_receipts import ReceiptError

        for commit in ("HEAD", "0" * 40, "a" * 39, "a" * 40 + ":path"):
            with self.subTest(commit=commit), self.assertRaises(ReceiptError):
                self.resume.invocation_digests(commit, self.workspace)
        (self.workspace / self.resume.INVOCATION_PATHS[0]).write_bytes(
            b"x" * (self.resume.MAX_INVOCATION_BYTES + 1))
        oversized = self.commit()
        with self.assertRaises(ReceiptError):
            self.resume.invocation_digests(oversized, self.workspace)


class _WorkerProofApi:
    def __init__(self, run, job, artifact, log):
        self.run = run
        self.job = job
        self.artifact = artifact
        self.log = log.encode()
        self.run_reads = 0

    def get(self, path):
        self.run_reads += 1
        if path == "":
            return getattr(self, "repository", self.run["repository"])
        if path == f"/pulls/{getattr(self, 'pull_number', 1260)}":
            return self.pull
        self.assert_path(path, f"/actions/runs/{self.run['id']}")
        return self.run

    def pages(self, path, query=None, field=None):
        if path == "/actions/runs":
            return [self.run]
        if path.endswith("/jobs"):
            return [self.job]
        if path == "/actions/artifacts":
            return [self.artifact] if self.artifact["name"] == query["name"] else []
        raise AssertionError(f"unexpected API path: {path}")

    def bytes(self, path):
        self.assert_path(path, f"/actions/jobs/{self.job['id']}/logs")
        return self.log

    @staticmethod
    def assert_path(actual, expected):
        if actual != expected:
            raise AssertionError(f"unexpected API path: {actual}")


if __name__ == "__main__":
    unittest.main()
