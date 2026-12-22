import datetime
import io
import pathlib
import unittest
from contextlib import redirect_stderr, redirect_stdout

from validation import rust_unit_archives as ra
from validation import rust_units as ru

ROOT = pathlib.Path(__file__).resolve().parents[2]
NOW = datetime.datetime(2026, 12, 20, 12, 0, tzinfo=datetime.timezone.utc)


def stamp(hours_old):
    return (NOW - datetime.timedelta(hours=hours_old)).strftime("%Y-%m-%dT%H:%M:%SZ")


def artifact(artifact_id, name, hours_old, expired=False):
    return {"id": artifact_id, "name": name, "created_at": stamp(hours_old), "expired": expired}


class FakeForge:
    """Newest-first pages, like Forgejo's /actions/artifacts."""

    def __init__(self, artifacts, refuse=False, runs=None):
        self.artifacts = sorted(artifacts, key=lambda a: a["created_at"], reverse=True)
        self.deleted = []
        self.pages = []
        self.refuse = refuse
        # Runs not named here finished long ago.
        self.runs = runs or {}

    def get(self, path, query=None):
        if path.startswith("/actions/runs/"):
            run = self.runs.get(int(path.rsplit("/", 1)[1]), "settled")
            if run == "error":
                raise ru.NotAdopted(f"HTTP 502 at {path}")
            if run == "settled":
                return {"status": "failure", "stopped": stamp(10)}
            return run
        assert path == "/actions/artifacts", path
        query = query or {}
        if "name" in query:
            return [a for a in self.artifacts if a["name"] == query["name"]]
        page, limit = query["page"], query["limit"]
        self.pages.append(page)
        return self.artifacts[(page - 1) * limit:page * limit]

    def delete_artifact(self, artifact_id):
        if self.refuse:
            raise ru.NotAdopted(f"HTTP 403 deleting artifact {artifact_id}")
        self.deleted.append(artifact_id)
        return 204


class SweepTests(unittest.TestCase):
    def test_drops_only_archives_past_two_hours(self):
        forge = FakeForge([
            artifact(1, "rust-units-archive-100", 1.5),
            artifact(2, "rust-units-archive-99", 2.5),
            artifact(3, "rust-units-archive-98", 11),
            artifact(4, "rust-units-plan-98", 20),
            artifact(5, "rust-units-shard-98-1", 20),
            artifact(6, "rust-units-archive-97", 30, expired=True),
            artifact(7, "rust-units-archive-97-extra", 30),
        ])
        self.assertEqual(sorted(ra.sweep(forge, NOW)), [2, 3])
        self.assertEqual(sorted(forge.deleted), [2, 3])

    def test_stops_paging_past_scan_back(self):
        old = [artifact(1000 + i, f"other-{i}", 25 + i) for i in range(3 * ra.PAGE)]
        forge = FakeForge([artifact(1, "rust-units-archive-5", 3)] + old)
        self.assertEqual(ra.sweep(forge, NOW), [1])
        self.assertEqual(forge.pages, [1])

    def test_pages_until_the_list_ends(self):
        recent = [artifact(1000 + i, f"other-{i}", 3) for i in range(ra.PAGE)]
        forge = FakeForge(recent + [artifact(1, "rust-units-archive-5", 4)])
        self.assertEqual(ra.sweep(forge, NOW), [1])
        self.assertEqual(forge.pages, [1, 2, 3])


    def test_stops_listing_in_time_to_drop_what_it_found(self):
        clock = iter(range(0, 10_000, 20))  # every look at the clock costs 20 s
        archives = [artifact(i, f"rust-units-archive-{i}", 3 + i / 1000) for i in range(1, 9 * ra.PAGE)]
        forge = FakeForge(archives)
        dropped = ra.sweep(forge, NOW, deadline=90, clock=lambda: next(clock))
        self.assertEqual(forge.pages, [1, 2])  # 20 s and 40 s are under 60 s
        # 80 s is under 90 s, 100 s is not: one drop, the oldest listed.
        self.assertEqual(dropped, [2 * ra.PAGE])

    def test_a_listing_error_still_drops_earlier_finds(self):
        class Breaking(FakeForge):
            def get(self, path, query=None):
                if (query or {}).get("page") == 2:
                    raise ru.NotAdopted("TimeoutError")
                return super().get(path, query)
        archives = [artifact(i, f"rust-units-archive-{i}", 3) for i in range(1, ra.PAGE + 1)]
        self.assertEqual(len(ra.sweep(Breaking(archives), NOW)), ra.PAGE)

    def test_keeps_the_archive_of_a_run_still_in_progress(self):
        forge = FakeForge([
            artifact(1, "rust-units-archive-10", 6),
            artifact(2, "rust-units-archive-11", 6),
            artifact(3, "rust-units-archive-12", 6),
            artifact(4, "rust-units-archive-13", 6),
        ], runs={
            10: {"status": "waiting", "stopped": None},   # shards queued for hours
            11: {"status": "running", "stopped": stamp(5)},  # a failed shard rerunning
            12: {"status": "failure", "stopped": stamp(0.2)},  # the lane may still rerun
            13: "error",
        })
        self.assertEqual(ra.sweep(forge, NOW), [])

    def test_drops_once_the_run_settled(self):
        forge = FakeForge([artifact(1, "rust-units-archive-10", 6)],
                          runs={10: {"status": "cancelled", "stopped": stamp(1)}})
        self.assertEqual(ra.sweep(forge, NOW), [1])

    def test_lists_everything_before_deleting(self):
        class Shifting(FakeForge):
            def delete_artifact(self, artifact_id):
                self.artifacts = [a for a in self.artifacts if a["id"] != artifact_id]
                return super().delete_artifact(artifact_id)
        archives = [artifact(i, f"rust-units-archive-{i}", 3 + i / 100) for i in range(1, 2 * ra.PAGE + 1)]
        forge = Shifting(archives)
        self.assertEqual(len(ra.sweep(forge, NOW)), 2 * ra.PAGE)


class DropTests(unittest.TestCase):
    def test_drops_only_the_named_run(self):
        forge = FakeForge([
            artifact(1, "rust-units-archive-100", 0.2),
            artifact(2, "rust-units-archive-101", 0.1),
            artifact(3, "rust-units-plan-100", 0.2),
        ])
        self.assertEqual(ra.drop(forge, 100), [1])
        self.assertEqual(forge.deleted, [1])

    def test_rejects_a_bad_run_id(self):
        with self.assertRaises(ru.UnitsError):
            ra.drop(FakeForge([]), 0)


class CommandTests(unittest.TestCase):
    def run_main(self, argv, forge):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = ra.main(argv, now=NOW, forge=forge)
        return code, out.getvalue(), err.getvalue()

    def test_a_refused_delete_never_fails_the_job(self):
        forge = FakeForge([artifact(1, "rust-units-archive-1", 5)], refuse=True)
        code, _, err = self.run_main(["sweep"], forge)
        self.assertEqual(code, 0)
        self.assertIn("::warning::", err)

    def test_reports_what_it_dropped(self):
        forge = FakeForge([artifact(1, "rust-units-archive-7", 0.1)])
        code, out, _ = self.run_main(["drop", "--run-id", "7"], forge)
        self.assertEqual((code, forge.deleted), (0, [1]))
        self.assertIn("dropped 1", out)


class WorkflowContractTests(unittest.TestCase):
    def setUp(self):
        self.workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()

    def test_only_the_verdict_sweeps(self):
        # Never in the archive job: its VM and every shard would wait for the listing.
        command = "python3 -m validation.rust_unit_archives sweep"
        self.assertEqual(self.workflow.count(command), 1)
        verdict = self.workflow[self.workflow.index("\n  verdict:\n"):self.workflow.index("\n  rust_units_baseline:\n")]
        block = verdict[verdict.index("- name: Drop Rust unit archives older than two hours"):]
        block = block[:block.index("- name: Fail when")]
        for clause in ("if: always()", "continue-on-error: true", "timeout-minutes: 5", command):
            self.assertIn(clause, block)

    def test_verdict_drops_only_a_complete_passing_run(self):
        block = self.workflow[self.workflow.index("- name: Drop this run's archive"):]
        block = block[:block.index("- name: Fail when")]
        for clause in ("needs.shard.result == 'success'", "steps.verdict.outcome == 'success'", "steps.verdict.outputs.complete == 'true'",
                       "steps.verdict.outputs.failures != 'true'", "continue-on-error: true",
                       'drop --run-id "$GITHUB_RUN_ID"'):
            self.assertIn(clause, block)

    def test_the_archive_name_matches(self):
        self.assertTrue(ra.ARCHIVE.fullmatch(ru.ARTIFACT_ARCHIVE.format(run=17630)))


if __name__ == "__main__":
    unittest.main()
