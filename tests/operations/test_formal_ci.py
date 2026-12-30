"""Static contracts for bounded formal-toolchain wiring in existing gates."""

from __future__ import annotations

import ast
import importlib.machinery
import importlib.util
import json
import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = (
    ".forgejo/workflows/ci.yml",
    ".forgejo/workflows/effort-ci.yml",
    ".forgejo/workflows/main-fast-lane.yml",
)


def step_block(source: str, name: str) -> tuple[int, str]:
    """Return the named YAML step and its position, without parsing expressions."""
    lines = source.splitlines()
    for start, line in enumerate(lines):
        match = re.match(r"^(\s*)-\s+name:\s*(.*?)\s*$", line)
        if not match or match.group(2) != name:
            continue
        indent = len(match.group(1))
        end = len(lines)
        for index in range(start + 1, len(lines)):
            if len(lines[index]) - len(lines[index].lstrip()) == indent and re.match(r"^\s*-\s+", lines[index]):
                end = index
                break
        return start, "\n".join(lines[start:end])
    raise AssertionError(f"workflow has no step named {name!r}")


def gate_block(source: str, gate_name: str) -> str:
    """Find the top-level required gate job by its human-readable name."""
    lines = source.splitlines()
    jobs_at = next((i for i, line in enumerate(lines) if line == "jobs:"), None)
    if jobs_at is None:
        raise AssertionError("workflow has no jobs section")
    starts = [
        i for i in range(jobs_at + 1, len(lines))
        if re.match(r"^  [a-zA-Z0-9_-]+:\s*$", lines[i])
    ]
    starts.append(len(lines))
    for left, right in zip(starts, starts[1:]):
        block = "\n".join(lines[left:right])
        if re.search(r"^    name:\s*" + re.escape(gate_name) + r"\s*$", block, re.MULTILINE):
            return block
    raise AssertionError(f"workflow has no top-level {gate_name!r} job")


class FormalWorkflowContracts(unittest.TestCase):
    def read(self, relative: str) -> str:
        return (ROOT / relative).read_text(encoding="utf-8")

    def test_mapping_precedes_pinned_fetch_and_affected_smoke(self) -> None:
        for path in WORKFLOWS:
            with self.subTest(workflow=path):
                source = self.read(path)
                map_at, mapping = step_block(source, "Check formal protocol source mapping")
                fetch_at, fetch = step_block(source, "Provision the pinned formal toolchain")
                smoke_at, smoke = step_block(source, "Complete the bounded formal smoke configuration")
                progress_at, progress_smoke = step_block(source, "Complete operation-progress formal smoke configurations")

                self.assertLess(map_at, fetch_at)
                self.assertLess(fetch_at, smoke_at)
                self.assertLess(fetch_at, progress_at)
                self.assertIn("id: formal-inputs", mapping)
                self.assertIn("check-formal check-mapping --package durable-jobs", mapping)
                self.assertIn("check-formal check-mapping --package operation-progress", mapping)
                self.assertIn("github.event.pull_request.base.sha", mapping)
                self.assertIn("--affected-base", mapping)
                self.assertIn("scripts/bootstrap-formal-toolchain fetch", fetch)
                self.assertIn("--cache-dir target/formal-toolchain", fetch)
                self.assertIn("steps.formal-inputs.outputs.affected", fetch)
                self.assertIn("scripts/check-formal smoke", smoke)
                self.assertIn("steps.formal-inputs.outputs.affected_durable", smoke)
                self.assertIn("scripts/check-formal smoke --package durable-jobs", smoke)
                self.assertIn("steps.formal-inputs.outputs.affected_progress", progress_smoke)
                self.assertIn("scripts/check-formal smoke --package operation-progress", progress_smoke)
                if path.endswith("effort-ci.yml"):
                    self.assertNotIn("compile_only", mapping)
                    self.assertIn("!inputs.compile_only", fetch)
                    self.assertIn("!inputs.compile_only", smoke)
                    self.assertIn("!inputs.compile_only", progress_smoke)

    def test_bounded_formal_preflights_require_capacity_without_widening_budget(self) -> None:
        # A generic worker can finish Python yet time out the unchanged TLC
        # state-space exploration. All entrypoints owe the same capacity class.
        for path in WORKFLOWS:
            with self.subTest(workflow=path):
                name = "Python unit receipts" if path.endswith("effort-ci.yml") else "fast policy and contract preflight"
                preflight = gate_block(self.read(path), name)
                selector = re.search(r"^    runs-on: \[(.*?)\]$", preflight, re.MULTILINE)
                self.assertIsNotNone(selector)
                # A VM entrypoint gets the CI Fleet light class's whole 3 vCPUs
                # (its container's `--cpus 3` sizes the VM), so none runs on a
                # smaller guest.
                self.assertEqual("ci-fleet-plurx-light-v1", selector.group(1))
                options = re.search(r"^      options: (.+)$", preflight, re.MULTILINE)
                self.assertIsNotNone(options)
                self.assertRegex(options.group(1), r"(?:^| )--cpus 3(?: |$)")
                if not path.endswith("main-fast-lane.yml"):
                    _, history = step_block(preflight, "Audit corrective-history evidence")
                    self.assertIn("run: make history-check", history)
                _, smoke = step_block(preflight, "Complete the bounded formal smoke configuration")
                self.assertRegex(smoke, r"(?m)^\s*run: python3 scripts/check-formal smoke --package durable-jobs --cache-dir target/formal-toolchain$")
        # The model's required completion bound is measured on these VMs
        # (docs/ci/CI-THROUGHPUT.md §2b) and stays fixed: a timed-out
        # exploration never counts as evidence.
        tree = ast.parse(self.read("scripts/check-formal"))
        budgets = next(node.value for node in tree.body if isinstance(node, ast.Assign)
                       and any(isinstance(target, ast.Name) and target.id == "SMOKE_CONFIG_TIMEOUTS" for target in node.targets))
        smoke_budget = next(value for key, value in zip(budgets.keys, budgets.values)
                            if isinstance(key, ast.Constant) and key.value == "smoke.cfg")
        self.assertEqual(ast.literal_eval(smoke_budget), 300)

    def test_the_smoke_budgets_fit_the_job_that_runs_them(self) -> None:
        # A smoke that uses its whole budget should end as its own named
        # failure, with a receipt, not as the job's timeout. So the three
        # packages may take at most half of the job; the rest is for its tests.
        loader = importlib.machinery.SourceFileLoader("check_formal_budgets", str(ROOT / "scripts/check-formal"))
        formal = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(formal)
        durable = formal.package_spec("durable-jobs")
        configured = json.loads(self.read("formal/durable-jobs/mapping.json"))["configs"]["smoke.cfg"]["timeout_seconds"]
        # config_timeout takes the smaller of the two, so a lower mapping value
        # would silently undo the profile's limit.
        self.assertEqual(configured, durable["smoke_config_timeouts"]["smoke.cfg"])
        limits = durable["smoke_config_timeouts"]
        others = max(limit for name, limit in limits.items() if name != "smoke.cfg")
        self.assertGreaterEqual(durable["smoke_wall_budget_seconds"], configured + 2 * others)
        budgets = sum(spec["smoke_wall_budget_seconds"] for spec in formal.PACKAGES.values())
        for path in WORKFLOWS:
            with self.subTest(workflow=path):
                name = "Python unit receipts" if path.endswith("effort-ci.yml") else "fast policy and contract preflight"
                minutes = re.search(r"^    timeout-minutes: (\d+)$", gate_block(self.read(path), name), re.MULTILINE)
                self.assertIsNotNone(minutes)
                self.assertLessEqual(budgets, int(minutes.group(1)) * 60 / 2)

    def test_the_smoke_heap_fits_the_container_of_every_preflight(self) -> None:
        # The VMs have no swap: a heap that may fill its container turns a
        # larger model into a silent kill instead of an error in TLC's log.
        tree = ast.parse(self.read("scripts/check-formal"))
        heap = next(node.value for node in tree.body if isinstance(node, ast.Assign)
                    and any(isinstance(target, ast.Name) and target.id == "SMOKE_HEAP_BYTES" for target in node.targets))
        heap_mib = eval(compile(ast.Expression(heap), "check-formal", "eval"), {"__builtins__": {}}) // 2**20
        for path in WORKFLOWS:
            with self.subTest(workflow=path):
                name = "Python unit receipts" if path.endswith("effort-ci.yml") else "fast policy and contract preflight"
                memory = re.search(r"^      options: .*--memory (\d+)g ", gate_block(self.read(path), name), re.MULTILINE)
                self.assertIsNotNone(memory)
                self.assertGreaterEqual(int(memory.group(1)) * 1024 - heap_mib, 1024)

    def test_artifact_upload_runs_after_failure_and_retains_receipts(self) -> None:
        for path in WORKFLOWS:
            with self.subTest(workflow=path):
                _, artifact = step_block(self.read(path), "Preserve formal model receipts and counterexamples")
                condition = re.search(r"^\s*if:\s*(.*)$", artifact, re.MULTILINE)
                self.assertIsNotNone(condition)
                self.assertIn("always()", condition.group(1))
                self.assertIn("steps.formal-inputs.outcome != 'skipped'", condition.group(1))
                self.assertIn("upload-artifact@", artifact)
                self.assertIn("target/verification/durable-jobs/", artifact)
                self.assertIn("target/verification/operation-progress/", artifact)
                self.assertIn("if-no-files-found: error", artifact)
                self.assertRegex(artifact, r"retention-days:\s*90\b")

    def test_final_gate_still_requires_preflight(self) -> None:
        expected = {
            ".forgejo/workflows/ci.yml": "Main promotion gate",
            ".forgejo/workflows/effort-ci.yml": "Effort development gate",
            ".forgejo/workflows/main-fast-lane.yml": "Main promotion gate",
        }
        for path, name in expected.items():
            with self.subTest(workflow=path):
                gate = gate_block(self.read(path), name)
                needs = re.search(r"^    needs:\s*\n((?:^      .*\n|^    [^ ]|^$)*)", gate, re.MULTILINE)
                self.assertIsNotNone(needs)
                self.assertRegex(needs.group(1), r"(?m)^      - preflight\s*$")


if __name__ == "__main__":
    unittest.main()
