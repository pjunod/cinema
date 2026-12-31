import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from validation import coverage_report
from validation.python_unit_receipts import ReceiptError


class CoverageReportCase(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="coverage-report-test-")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.repository = self.root / "src"
        subprocess.run(["git", "init", "-q", self.repository], check=True)
        source = self.repository / "main.rs"
        source.write_text("fn main() {}\nfn other() {}\n", encoding="utf-8")
        self.git("add", "main.rs")
        self.git("-c", "user.name=Coverage", "-c", "user.email=test@example.invalid",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")
        self.head = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", "HEAD^{tree}")
        self.parts = self.root / "parts"
        self.output = self.root / "out"
        self.store = self.root / "store.json"
        self.store.write_text(json.dumps({
            "kind": "store-shard-aggregate", "result": "success",
            "tested_sha": self.head, "tested_tree": self.tree, "shard_count": 2,
        }), encoding="utf-8")
        for name in coverage_report.PART_CORPUS:
            hits = [0, 3] if name == "core" else [0, 0]
            profile = self.profile(f"workspace-{name}", "/workspace/noirr/plurx/main.rs", hits)
            (profile.parent / "receipt.json").write_text(json.dumps({
                "status": "passed", "source_commit": self.head, "source_sha256": "f" * 64,
                "source_epoch": 1700000000, "part": name, "corpus": coverage_report.PART_CORPUS[name],
                "profile_sha256": hashlib.sha256(profile.read_bytes()).hexdigest(),
                "default_outcomes": self.outcomes(name),
            }), encoding="utf-8")
        self.profile("store-0", "/src/main.rs", [5, 0])
        self.profile("store-1", "/src/main.rs", [0, 0])
        self.profile("lineage", "/workspace/noirr/plurx/main.rs", [0, 1])
        self.profile("daemon", "/workspace/noirr/plurx/main.rs", [0, 0])

    @staticmethod
    def outcomes(name):
        official = coverage_report.partitions
        if name not in official.PARTITIONS:
            return None
        inventory = sorted([official.DAEMON_TARGET, official.MEDIA_CORE_TARGET,
                            "store_contract@tests/store_contract.rs", "plurx_core@src/lib.rs"])
        result = {"partition": name, "inventory": inventory,
                  "passed": [target for target in inventory if official.target_belongs_to(target, name)]}
        if name in official.DAEMON_PARTITIONS:
            cases = sorted(f"tests::case_{index}" for index in range(30))
            result["daemon_cases"] = {"inventory": cases, "ignored": [], "outcomes":
                                      official.daemon_outcomes(official.daemon_assignment(cases, name), set())}
        return result

    def change_receipt(self, name, change):
        path = self.parts / f"rust-coverage-workspace-{name}" / "receipt.json"
        receipt = json.loads(path.read_text(encoding="utf-8"))
        change(receipt)
        path.write_text(json.dumps(receipt), encoding="utf-8")

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-C", self.repository, *args], text=True,
        ).strip()

    def profile(self, part, file, hits):
        directory = self.parts / ("rust-coverage-" + part)
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / "coverage.lcov"
        counters = "".join(f"DA:{index},{count}\n" for index, count in enumerate(hits, 1))
        path.write_text(f"SF:{file}\n{counters}LF:{len(hits)}\nLH:{sum(count > 0 for count in hits)}\nend_of_record\n",
                        encoding="utf-8")
        coverage_report.stamp(path, part, self.head, 32, 1)
        return path

    def merge(self):
        coverage_report.merge(self.parts, self.output, self.store, self.repository, self.head, 32, 2)

    def test_union_counts_source_lines_once_even_across_feature_builds(self):
        self.merge()
        raw = (self.output / "cov.json").read_bytes()
        receipt = json.loads((self.output / "receipt.json").read_bytes())
        self.assertEqual(receipt["line_coverage"], {"count": 2, "covered": 2, "percent": 100})
        self.assertEqual(receipt["report_sha256"], hashlib.sha256(raw).hexdigest())
        self.assertEqual(receipt["source_commit"], self.head)
        self.assertEqual({entry["attempt"] for entry in receipt["profile_inputs"]}, {1})

    def test_does_not_publish_unless_the_parts_ran_every_default_test(self):
        def drop_case(receipt):
            receipt["default_outcomes"]["daemon_cases"]["outcomes"].popitem()

        def fail_case(receipt):
            outcomes = receipt["default_outcomes"]["daemon_cases"]["outcomes"]
            outcomes[next(iter(outcomes))] = "FAILED"
        changes = {
            "a dropped daemon case": ("daemon-1", drop_case),
            "a failed daemon case": ("daemon-1", fail_case),
            "an unrun target": ("core", lambda receipt: receipt["default_outcomes"].update(passed=[])),
            "a different inventory": ("store", lambda receipt: receipt["default_outcomes"]["inventory"].pop()),
            "no outcomes": ("core", lambda receipt: receipt.update(default_outcomes=None)),
            "another part's receipt": ("core", lambda receipt: receipt.update(part="store")),
            "another commit": ("core", lambda receipt: receipt.update(source_commit="e" * 40)),
            "another epoch": ("core", lambda receipt: receipt.update(source_epoch=1)),
            "a shorter corpus": ("store", lambda receipt: receipt["corpus"].pop()),
        }
        for label, (name, change) in changes.items():
            with self.subTest(label):
                path = self.parts / f"rust-coverage-workspace-{name}" / "receipt.json"
                original = path.read_bytes()
                self.change_receipt(name, change)
                with self.assertRaises(ReceiptError):
                    self.merge()
                self.assertFalse(self.output.exists())
                path.write_bytes(original)
        # Another host may compress the same commit into different bytes.
        self.change_receipt("core", lambda receipt: receipt.update(source_sha256="e" * 64))
        self.merge()

    def test_does_not_publish_with_a_part_missing(self):
        (self.parts / "rust-coverage-workspace-daemon-2").rename(self.root / "elsewhere")
        with self.assertRaisesRegex(ReceiptError, "Missing or unexpected coverage jobs"):
            self.merge()

    def test_the_workflow_runs_exactly_the_parts_the_report_requires(self):
        workflow = (Path(__file__).resolve().parents[2] / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")
        job = workflow.split("\n  rust_coverage:\n", 1)[1].split("\n  rust_coverage_report:\n", 1)[0]
        matrix = job.split("        part: [", 1)[1].split("]", 1)[0].split(", ")
        self.assertCountEqual(matrix, coverage_report.PART_CORPUS)
        # The campaign must end, and clean up, before the job limit.
        limit = int(job.split("timeout-minutes: ", 1)[1].split("\n", 1)[0])
        self.assertLessEqual(limit, 180)
        self.assertIn("--signal=TERM --kill-after=5m 165m", job)

    def test_does_not_publish_with_missing_or_untracked_contributor(self):
        missing = self.parts / "rust-coverage-store-1" / "coverage.lcov"
        missing.unlink()
        with self.assertRaisesRegex(ReceiptError, "Missing or oversized profile"):
            self.merge()
        self.assertFalse(self.output.exists())
        self.profile("store-1", "/src/untracked.rs", [1])
        with self.assertRaisesRegex(ReceiptError, "absent from the Git tree"):
            self.merge()
        self.assertFalse(self.output.exists())

    def test_does_not_publish_with_incomplete_line_records(self):
        path = self.parts / "rust-coverage-daemon" / "coverage.lcov"
        path.write_text("SF:/workspace/noirr/plurx/main.rs\nDA:1,1\nLF:1\nLH:1\n", encoding="utf-8")
        coverage_report.stamp(path, "daemon", self.head, 32, 1)
        with self.assertRaisesRegex(ReceiptError, "truncated line profile"):
            self.merge()
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()


class ProfileBoundCase(unittest.TestCase):
    def test_a_split_workspace_profile_above_the_single_crate_bound_is_stamped(self):
        with tempfile.TemporaryDirectory(prefix="coverage-bound-test-") as scratch:
            profile = Path(scratch) / "coverage.lcov"
            with profile.open("wb") as stream:
                stream.truncate(65 * 1024 * 1024)
            coverage_report.stamp(profile, "daemon", "0" * 40, 1, 1)
            receipt = json.loads((Path(scratch) / "profile.json").read_text(encoding="utf-8"))
            self.assertEqual(receipt["part"], "daemon")
            oversized = Path(scratch) / "oversized.lcov"
            with oversized.open("wb") as stream:
                stream.truncate(coverage_report.MAX_PROFILE_SIZE + 1)
            with self.assertRaisesRegex(ReceiptError, r"oversized profile \(\d+ bytes"):
                coverage_report.profile_digest(oversized)

    def test_both_lcov_writers_skip_function_records(self):
        root = Path(__file__).resolve().parents[2]
        for path in ("validation/coverage_profiles.py", "scripts/unit_coverage/exact_coverage.py"):
            self.assertIn("-skip-functions", (root / path).read_text(encoding="utf-8"), path)
