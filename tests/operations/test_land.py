"""`scripts/land` is the one way a pull request reaches main with the train off.

A corrective landing carries its pull request's `Regression-Test:` lines in
the landing commit's message, because that is where `make history-check`
reads them once the commit is on main. The raw merge API lands the title
alone, and thirteen such landings in two days (#1596, #1599, then eleven on
2026-11-15) each cost a permanent errata row. These tests pin what the script
refuses before merging, the exact message it merges with, what it checks
afterwards, and the push-to-main job that catches a landing made some other
way.
"""

from __future__ import annotations

import contextlib
import http.server
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
from unittest import mock

from validation import history, landing
from validation.python_unit_receipts import ReceiptError

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = Path(__file__).resolve().parent / "land-fixtures"
GATE = "main fast lane / Main promotion gate (pull_request)"
RAFT_CLIENT = "vendor/hiqlite/src/network/raft_client.rs"
RAFT_TESTS = (
    "read_confirm_cycle_reuses_one_socket_across_answered_rpcs",
    "dropped_healthy_client_is_leased_without_a_new_socket",
    "timed_out_rpc_closes_its_connection_instead_of_parking_it",
    "parked_supervisor_closes_its_socket_at_the_idle_deadline",
    "client_reset_during_lease_is_closed_not_reused",
    "parked_connection_whose_socket_ends_exits_and_is_not_leased",
)


REPO_CATALOG = """version = 1

[settings]
profiles = ["commit"]
always_checks = ["baseline"]

[[checks]]
id = "baseline"
title = "Baseline"
command = "true"
profiles = ["commit"]

[[points]]
id = "everything"
title = "Everything"
contract = "The fixture works."
paths = ["**"]
checks = ["baseline"]
"""


def later() -> landing.ForgeError:
    return landing.ForgeError(405, json.dumps({"message": "Please try again later"}))


class Repo:
    """A throwaway repository with a `main` and whatever branches a test adds."""

    def __init__(self, case: unittest.TestCase):
        directory = tempfile.TemporaryDirectory()
        case.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Land Test")
        self.git("config", "user.email", "land@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.write("README.md", "base\n")
        base = self.commit("chore: base")
        # The corrective-history audit scripts/land runs reads both, as main
        # has them: a catalog, and a merge ledger whose boundary has passed.
        self.write("validation/points.toml", REPO_CATALOG)
        self.write("validation/merge-errata.toml", f'version = 1\nenforce_after = "{base}"\nerrata = []\n')
        self.main = self.commit("chore: the catalog and the merge ledger")

    def git(self, *args: str) -> str:
        return subprocess.run(("git", *args), cwd=self.root, check=True, text=True,
                              capture_output=True).stdout.strip()

    def write(self, path: str, text: str) -> None:
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")

    def commit(self, subject: str) -> str:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", subject)
        return self.git("rev-parse", "HEAD")

    def branch(self, name: str, subject: str, files: dict[str, str]) -> str:
        self.git("checkout", "-q", "-b", name, self.main)
        for path, text in files.items():
            self.write(path, text)
        head = self.commit(subject)
        self.git("checkout", "-q", "main")
        return head

    def fetch(self, head: str):
        return lambda _number: (self.git("rev-parse", "main"), head)


def lane_run(number: int, head: str, run_id: int = 9, *, labels=("lane",), draft: bool = False, **change) -> dict:
    """A requested fast-lane run of #`number` on `head`, as the forge lists it."""

    return {"id": run_id, "workflow_id": "main-fast-lane.yml", "event": "pull_request", "status": "success",
            "commit_sha": head, "event_payload": json.dumps({
                "number": number, "action": "label_updated",
                "pull_request": {"number": number, "draft": draft, "labels": [{"name": name} for name in labels]}}),
            **change}


def gate_job(run_id: int = 9, status: str = "success") -> dict:
    return {"id": run_id * 10, "run_id": run_id, "name": "Main promotion gate", "status": status}


class FakeForge:
    """A forge holding one pull request over a real repository.

    `answers` are consumed one per merge attempt; a merge that is let through
    is a real `git merge --no-ff` on the repository's main.
    """

    def __init__(self, repo: Repo, pull: dict, answers: tuple = (), keep_message: bool = True,
                 gate: str | None = "success", on_pull=None, lose_file: str | None = None):
        self.repo = repo
        self.state = pull
        self.answers = list(answers)
        self.keep_message = keep_message
        self.gate = gate
        self.on_pull = on_pull
        self.lose_file = lose_file
        self.reads = 0
        self.asked: list[str] = []
        self.merges: list[tuple] = []

    def pull(self, number: int) -> dict:
        assert number == self.state["number"]
        self.reads += 1
        if self.on_pull:
            self.on_pull(self)
        return dict(self.state)

    def statuses(self, sha: str) -> list[dict]:
        self.asked.append(sha)
        paperwork = {"id": 1, "context": "main fast lane / paperwork (pull_request)", "status": "success"}
        if self.gate is None:
            return [paperwork]
        return [paperwork, {"id": 2, "context": GATE, "status": self.gate, "creator": None,
                            "target_url": "https://forge.example/owner/repo/actions/runs/9"}]

    def lane_runs(self, head: str) -> list[dict]:
        return [lane_run(self.state["number"], head)]

    def run_jobs(self, run_id: int) -> list[dict]:
        return [gate_job(run_id)]

    def merge(self, number: int, head: str, title: str, message: str) -> None:
        self.merges.append((number, head, title, message))
        answer = self.answers.pop(0) if self.answers else None
        if answer is not None:
            raise answer
        text = title + ("\n\n" + message if message and self.keep_message else "")
        self.repo.git("merge", "-q", "--no-ff", head, "-m", text)
        if self.lose_file:
            self.repo.git("rm", "-q", self.lose_file)
            self.repo.git("commit", "-q", "--amend", "--no-edit")
        self.state.update(merged=True, state="closed", merge_commit_sha=self.repo.git("rev-parse", "HEAD"))

    def commit_message(self, sha: str) -> str:
        return self.repo.git("show", "-s", "--format=%B", sha)

    @property
    def landed(self) -> str:
        return self.state["merge_commit_sha"]


def pull(number: int, title: str, head: str, body: str, branch: str = "claude/the-fix") -> dict:
    return {"number": number, "title": title, "state": "open", "merged": False, "body": body,
            "html_url": f"https://forge.example/owner/repo/pulls/{number}",
            "base": {"ref": "main"}, "head": {"ref": branch, "sha": head}}


class LandFixture(unittest.TestCase):
    """One corrective pull request #7 over a throwaway repository; no tests of its own."""

    TITLE = "fix(thing): stop the thing"

    def setUp(self):
        self.repo = Repo(self)
        self.head = self.repo.branch(
            "claude/the-fix", self.TITLE,
            {"tests/test_thing.py": "def test_the_thing_stops():\n    assert True\n\n"
                                    "def test_the_thing_stays_stopped():\n    assert True\n"},
        )
        self.body = (
            "## Why\n\nWhy and how.\n\n"
            "Regression-Test: tests/test_thing.py::test_the_thing_stops\n"
            "  Regression-Test: tests/test_thing.py::test_the_thing_stays_stopped  \n\n"
            "Generated elsewhere.\n"
        )
        self.lines = [
            "Regression-Test: tests/test_thing.py::test_the_thing_stops",
            "Regression-Test: tests/test_thing.py::test_the_thing_stays_stopped",
        ]
        self.said: list[str] = []
        self.slept: list[float] = []

    def forge(self, title: str | None = None, head: str | None = None, body: str | None = None,
              change: dict | None = None, **options) -> FakeForge:
        state = pull(7, self.TITLE if title is None else title, head or self.head,
                     self.body if body is None else body)
        return FakeForge(self.repo, {**state, **(change or {})}, **options)

    def land(self, forge: FakeForge, head: str | None = None, **options):
        return landing.land(forge, forge.state["number"], head or self.head, self.repo.root,
                            fetch=self.repo.fetch(forge.state["head"]["sha"]),
                            fetch_commit=lambda _sha: None,
                            sleep=self.slept.append, say=self.said.append, **options)

    def refused(self, forge: FakeForge, head: str | None = None, kind=landing.LandRefused, **options) -> str:
        with self.assertRaises(kind) as raised:
            self.land(forge, head, **options)
        self.assertIs(type(raised.exception), kind)
        self.assertEqual(forge.merges, [], "a refused pull request must never reach the merge API")
        return str(raised.exception)


class LandCase(LandFixture):
    # -- refusals ----------------------------------------------------------------

    def test_a_draft_title_is_refused(self):
        for title in ("WIP: fix(thing): stop the thing", "wip: fix(thing): stop", "[WIP] fix(thing): stop"):
            with self.subTest(title=title):
                self.assertIn("still a draft", self.refused(self.forge(title)))

    def test_a_head_other_than_the_reviewed_one_is_refused(self):
        moved = self.repo.branch("claude/pushed-since", "fix(thing): one more", {"x.txt": "x\n"})
        why = self.refused(self.forge(head=moved))
        self.assertIn(f"head is {moved}, not the --head {self.head}", why)

    def test_a_corrective_pull_request_with_no_line_is_refused(self):
        why = self.refused(self.forge(body="No field here.\n"))
        self.assertIn("carries no Regression-Test: <path>::<test> line", why)
        self.assertIn("perf(thing): stop sooner", self.refused(self.forge("perf(thing): stop sooner", body="")))

    def test_a_feature_title_over_a_corrective_commit_still_needs_a_line(self):
        self.assertIn(self.TITLE, self.refused(self.forge("feat(thing): a new thing", body="")))

    def test_a_line_that_does_not_resolve_in_the_merge_tree_is_refused(self):
        for line, expected in (
            ("tests/test_thing.py::test_renamed_away", "does not define"),
            ("tests/test_gone.py::test_the_thing_stops", "does not carry"),
            ("tests/test_thing.py", "is not <path>::<name>"),
        ):
            with self.subTest(line=line):
                why = self.refused(self.forge(body=self.body + f"Regression-Test: {line}\n"))
                self.assertIn("do not resolve in the tree the merge will produce", why)
                self.assertIn(expected, why)

    def test_a_line_is_judged_in_the_merge_tree_not_the_branch_head(self):
        self.repo.write("tests/test_main_only.py", "def test_only_main_has_this():\n    assert True\n")
        self.repo.commit("chore: main gains a test the branch never saw")
        body = self.body + "Regression-Test: tests/test_main_only.py::test_only_main_has_this\n"
        forge = self.forge(body=body)
        self.assertEqual(self.land(forge), forge.landed)

    def test_a_pull_request_that_conflicts_with_main_stops_as_a_conflict(self):
        head = self.repo.branch("claude/conflict", "fix(thing): edit the readme", {"README.md": "theirs\n"})
        self.repo.write("README.md", "ours\n")
        self.repo.commit("chore: main moved")
        forge = self.forge("fix(thing): edit the readme", head, change={"mergeable": False})
        self.assertIn("conflicts with main", self.refused(forge, head, kind=landing.LandConflict))

    def test_a_merge_tree_that_cannot_be_built_is_refused_never_judged_at_the_head(self):
        with mock.patch.object(landing, "merge_tree", return_value=(None, False)):
            why = self.refused(self.forge(change={"mergeable": True}))
            self.assertIn("cannot build the tree merging #7 into main", why)
            self.assertIn("nothing was merged", why)
            self.assertIn("Git 2.38 or newer", why)
            self.refused(self.forge(change={"mergeable": False}), kind=landing.LandConflict)
        with mock.patch.object(landing, "merge_tree", return_value=(None, True)):
            self.refused(self.forge(change={"mergeable": True}), kind=landing.LandConflict)

    def test_an_older_git_builds_the_same_merge_tree_or_none(self):
        self.repo.write("other.txt", "main moved\n")
        main = self.repo.commit("chore: main moved")
        tree = landing.classic_merge_tree(self.repo.root, main, self.head)
        self.assertEqual(self.repo.git("ls-tree", "-r", "--name-only", tree).splitlines(),
                         ["README.md", "other.txt", "tests/test_thing.py",
                          "validation/merge-errata.toml", "validation/points.toml"])
        if landing._git_version(self.repo.root) >= (2, 38):
            self.assertEqual(landing.merge_tree(self.repo.root, main, self.head), (tree, True))
        clash = self.repo.branch("claude/clash", "fix(thing): clash", {"README.md": "theirs\n"})
        self.repo.write("README.md", "ours\n")
        main = self.repo.commit("chore: main moved again")
        self.assertIsNone(landing.classic_merge_tree(self.repo.root, main, clash))
        self.assertIsNone(landing.merge_tree(self.repo.root, main, clash)[0])
        self.assertEqual(self.repo.git("status", "--porcelain"), "", "the checkout must not be touched")

    def test_more_than_one_merge_base_is_not_built_by_the_older_git_path(self):
        with mock.patch.object(landing, "_git", side_effect=lambda _root, *args: "a\nb\n"
                               if args[:2] == ("merge-base", "--all") else self.fail(args)):
            self.assertIsNone(landing.classic_merge_tree(self.repo.root, "x", "y"))

    def test_closed_merged_and_other_targets_are_refused(self):
        for change, expected in (
            ({"state": "closed"}, "is closed, not open"),
            ({"merged": True, "merge_commit_sha": "f" * 40}, f"already merged as {'f' * 40}"),
            ({"base": {"ref": "effort/x"}}, "only lands on main"),
        ):
            with self.subTest(change=change):
                self.assertIn(expected, self.refused(self.forge(change=change)))

    # -- the head has passed -----------------------------------------------------

    def test_a_head_whose_gate_is_not_green_is_refused(self):
        for gate, expected in (
            ("failure", "is failure"),
            ("error", "is error"),
            ("pending", "is still running"),
            ("skipped", "was skipped"),
            (None, "has reported no 'main fast lane / Main promotion gate' status"),
        ):
            with self.subTest(gate=gate):
                forge = self.forge(gate=gate)
                why = self.refused(forge)
                self.assertIn(f"#7 head {self.head} has not passed", why)
                self.assertIn(expected, why)
                self.assertIn("--accept-untested", why)
                self.assertEqual(forge.asked, [self.head])

    def test_the_gate_is_the_latest_status_of_its_own_context(self):
        old = {"id": 5, "context": GATE, "status": "failure", "creator": None, "updated_at": "2026-11-15T10:00:00Z"}
        new = {"id": 9, "context": GATE, "status": "success", "creator": None, "updated_at": "2026-11-15T11:00:00Z",
               "target_url": "u"}
        other = {"id": 99, "context": "main fast lane / paperwork (pull_request)", "status": "failure"}
        self.assertEqual(landing.reported_gate([old, other, new]), ("success", "u"))
        self.assertEqual(landing.reported_gate([new, old])[0], "success")
        self.assertEqual(landing.reported_gate([other]), ("missing", ""))
        self.assertEqual(landing.reported_gate([{"context": "main fast lane / Main promotion gate", "status": "pending", "creator": None}])[0],
                         "pending")

    def test_a_gate_status_that_actions_did_not_post_is_not_the_gate(self):
        # Forgejo shows `creator: null` for what its workflow engine posts, and the account otherwise.
        def gate(state, **creator):
            return {"id": 9, "context": GATE, "status": state, "updated_at": "2026-12-30T11:00:00Z", **creator}

        skipped = {**gate("skipped", creator=None), "id": 5, "updated_at": "2026-12-30T10:00:00Z"}
        self.assertEqual(landing.reported_gate([gate("success", creator=None)])[0], "success")
        self.assertEqual(landing.reported_gate([gate("success", creator={"id": -2, "login": "forgejo-actions"})])[0], "success")
        for creator in ({"id": 1, "login": "pjunod"}, {"id": 7, "login": landing.LANE_BOT},
                        {"id": 8, "login": "forgejo-actions"}, {}, "", False):
            for state in ("success", "failure"):
                with self.subTest(creator=creator, state=state):
                    self.assertEqual(landing.reported_gate([gate(state, creator=creator)]), ("missing", ""))
                    self.assertEqual(landing.reported_gate([gate(state, creator=creator), skipped])[0], "skipped")
        self.assertEqual(landing.reported_gate([gate("success")]), ("missing", ""))  # nothing said about who posted it
        forge = self.forge(gate="skipped")
        genuine = forge.statuses(self.head)
        forge.statuses = lambda _sha: [gate("success", creator={"id": 1, "login": "pjunod"}), *genuine]
        self.assertIn("was skipped", self.refused(forge))

    def spoiled(self, runs, jobs=None) -> str:
        """The refusal of a head whose statuses all read green while the forge shows these runs and jobs."""

        forge = self.forge()
        forge.lane_runs = lambda head: runs
        if jobs is not None:
            forge.run_jobs = lambda run_id: jobs
        why = self.refused(forge)
        self.assertIn("reads success, but no requested run of the lane shows it", why)
        return why

    def test_a_green_status_without_the_run_that_made_it_is_no_pass(self):
        # Any pushed workflow's own token can post this status on any head.
        self.assertIn(f"has no run on {self.head}", self.spoiled([]))
        for run, expected in (
            (lane_run(7, self.head, workflow_id="ci.yml"), "is 'ci.yml', not main-fast-lane.yml"),
            (lane_run(7, self.head, event="push"), "is a 'push' run, not pull_request"),
            (lane_run(7, "e" * 40), f"ran {'e' * 40}, not head {self.head}"),
            (lane_run(8, self.head), "is not a run of #7"),
            (lane_run(7, self.head, event_payload=json.dumps({"number": 8, "pull_request": {"number": 7}})),
             "is not a run of #7"),
            (lane_run(7, self.head, event_payload=json.dumps({"number": 7, "pull_request": {"number": 8}})),
             "is not a run of #7"),
            (lane_run(7, self.head, labels=("infra",)), "is not a requested lane"),
            (lane_run(7, self.head, draft=True), "is not a requested lane"),
            (lane_run(7, self.head, event_payload="{"), "run 9 could not be read"),
            (lane_run(7, self.head, event_payload=None), "run 9 could not be read"),
        ):
            with self.subTest(expected=expected):
                self.assertIn(expected, self.spoiled([run]))

    def test_a_run_counts_only_with_exactly_one_green_gate_job_of_its_own(self):
        for jobs, expected in (
            ([], "has 0 'Main promotion gate' jobs"),
            ([{**gate_job(), "name": "Main promotion gate "}], "has 0 'Main promotion gate' jobs"),
            ([gate_job(), {**gate_job(), "id": 91}], "has 2 'Main promotion gate' jobs"),
            ([gate_job(8)], "'Main promotion gate' job is 'success'"),
            *(([gate_job(status=state)], f"job is '{state}'") for state in ("skipped", "failure", "cancelled", "running")),
        ):
            with self.subTest(expected=expected):
                self.assertIn(expected, self.spoiled([lane_run(7, self.head)], jobs))
        forge = self.forge()
        forge.run_jobs = mock.Mock(side_effect=landing.ForgeError(500, "down"))
        self.assertIn("run 9 could not be read", self.refused(forge))
        for error in (landing.ForgeError(500, "down"), ReceiptError("Evidence pagination limit reached")):
            forge = self.forge()
            forge.lane_runs = mock.Mock(side_effect=error)
            self.assertIn("could not list the lane runs", self.refused(forge))

    def test_one_genuine_run_among_the_heads_others_is_enough(self):
        cheap = lane_run(7, self.head, 30, labels=())
        red, green = lane_run(7, self.head, 20), lane_run(7, self.head, 10, status="cancelled")
        for runs in ([cheap, red, green], [green, cheap, red]):
            forge = self.forge()
            forge.lane_runs = lambda head, runs=runs: runs
            forge.run_jobs = lambda run_id: [gate_job(run_id, "success" if run_id == 10 else "failure")]
            self.land(forge, dry_run=True)

    def test_a_batch_pass_still_lands_a_head_whose_own_green_status_is_not_genuine(self):
        forge = self.forge()
        forge.lane_runs = lambda head: []
        with mock.patch.object(landing, "batch_pass", return_value="batch b-1"):
            self.land(forge, dry_run=True)

    def test_a_gate_that_does_not_read_green_is_reported_as_it_stands(self):
        for state in ("skipped", "pending", "failure"):
            forge = self.forge(gate=state)
            forge.lane_runs = mock.Mock(return_value=[])
            self.assertNotIn("reads success", self.refused(forge))
            forge.lane_runs.assert_not_called()

    def test_the_runs_are_asked_for_by_head_and_not_by_event(self):
        # `event=pull_request` makes Forgejo leave out the runs a label started.
        api = mock.Mock()
        api.pages.return_value = [{"id": 9}]
        forge = landing.Forge("https://forge.example", "owner/repo", "test-token")
        with mock.patch.object(forge, "_api", return_value=api):
            self.assertEqual(forge.lane_runs(self.head), [{"id": 9}])
        api.pages.assert_called_once_with(
            "/actions/runs", {"workflow_id": "main-fast-lane.yml", "head_sha": self.head}, field="workflow_runs")

    def test_one_green_requested_run_of_the_head_is_its_receipt(self):
        # docs/ci/REQUESTED-LANE.md: a later cheap or label-event run on the
        # same head posts a newer skipped (or failed) gate; the pass stands.
        green = {"id": 5, "context": GATE, "status": "success", "creator": None, "updated_at": "2026-11-15T10:00:00Z",
                 "target_url": "green"}
        skipped = {"id": 9, "context": GATE, "status": "skipped", "creator": None, "updated_at": "2026-11-15T11:00:00Z",
                   "target_url": "skipped"}
        failed = {"id": 12, "context": GATE + " (pull_request)", "status": "failure", "creator": None,
                  "updated_at": "2026-11-15T12:00:00Z", "target_url": "failed"}
        self.assertEqual(landing.reported_gate([green, skipped]), ("success", "green"))
        self.assertEqual(landing.reported_gate([skipped, failed, green]), ("success", "green"))
        # Without a pass the latest status still says where the gate stands.
        self.assertEqual(landing.reported_gate([skipped, failed]), ("failure", "failed"))
        self.assertEqual(landing.reported_gate([skipped]), ("skipped", "skipped"))
        # A pass in another context is not this gate's pass.
        other = {"id": 13, "context": "main fast lane / paperwork (pull_request)", "status": "success"}
        self.assertEqual(landing.reported_gate([skipped, other]), ("skipped", "skipped"))

    def test_an_untested_head_lands_only_with_a_reason_that_is_printed_and_recorded(self):
        forge = self.forge(gate="failure")
        sha = self.land(forge, untested="Paul ordered a direct merge of the hotfix")
        self.assertEqual(sha, forge.landed)
        self.assertTrue(self.said[0].startswith("WARNING: LANDING AN UNTESTED HEAD. #7"), self.said[0])
        self.assertIn("is failure", self.said[0])
        self.assertEqual(self.said[1], "WARNING: accepted with --accept-untested: Paul ordered a direct merge of the hotfix")
        self.assertEqual(
            forge.commit_message(sha).splitlines()[-2:],
            ["Reviewed-on: https://forge.example/owner/repo/pulls/7",
             "Landed-Untested: Paul ordered a direct merge of the hotfix"],
        )

    def test_a_green_head_records_no_untested_reason_even_when_one_is_offered(self):
        forge = self.forge()
        self.land(forge, untested="not needed")
        self.assertNotIn("Landed-Untested", forge.merges[0][3])
        self.assertFalse(any(line.startswith("WARNING") for line in self.said))

    # -- the landing -------------------------------------------------------------

    def test_a_good_pull_request_lands_with_exactly_its_title_and_trailers(self):
        forge = self.forge()
        sha = self.land(forge)
        self.assertEqual(sha, self.repo.git("rev-parse", "main"))
        self.assertEqual(forge.merges, [(
            7,
            self.head,
            "Merge pull request 'fix(thing): stop the thing' (#7) from claude/the-fix into main",
            self.body.strip() + "\n\nReviewed-on: https://forge.example/owner/repo/pulls/7",
        )])
        self.assertEqual(self.said[:3], [forge.merges[0][2], *self.lines])
        self.assertEqual(self.said[-1], f"landed #7 as {sha} with 2 Regression-Test lines")
        self.assertEqual(self.slept, [])
        self.assertEqual(list(landing.parse_regression_fields(forge.commit_message(sha))),
                         [line.split(": ", 1)[1] for line in self.lines])

    def test_the_trailers_are_what_landing_lines_prints(self):
        from validation.regression_field import main as regression_field

        body = ("Prose.\n\nRegression-Test: tests/operations/test_land.py"
                "::test_the_trailers_are_what_landing_lines_prints\n")
        out = io.StringIO()
        with mock.patch.dict("os.environ", {"PR_TITLE": "", "PR_BODY": "", "GITHUB_EVENT_PATH": ""}), \
                contextlib.redirect_stdout(out):
            code = regression_field(["--landing-lines", "--body", body])
        self.assertEqual(code, 0)
        lines = landing.landing_lines(landing.parse_regression_fields(body))
        self.assertEqual("".join(line + "\n" for line in lines), out.getvalue())
        _subject, message = landing.landing_message(pull(7, "fix(x): y", "0" * 40, body))
        self.assertEqual(landing.missing_trailers(message, lines), ())

    def test_a_pull_request_that_needs_no_line_lands_with_the_train_message_and_no_trailer(self):
        head = self.repo.branch("claude/docs", "docs: say more", {"notes/more.md": "more\n"})
        forge = FakeForge(self.repo, pull(8, "docs: say more", head, "Prose only.\n", "claude/docs"))
        self.assertEqual(self.land(forge, head), forge.landed)
        self.assertEqual(forge.merges, [(
            8, head, "Merge pull request 'docs: say more' (#8) from claude/docs into main",
            "Prose only.\n\nReviewed-on: https://forge.example/owner/repo/pulls/8",
        )])

    def test_a_dry_run_prints_the_message_and_merges_nothing(self):
        forge = self.forge()
        self.assertIsNone(self.land(forge, dry_run=True))
        self.assertEqual(forge.merges, [])
        self.assertEqual(self.said[:3], [
            "Merge pull request 'fix(thing): stop the thing' (#7) from claude/the-fix into main", *self.lines,
        ])
        self.assertIn("nothing was merged", self.said[-1])

    def test_try_again_later_is_waited_out_and_then_lands(self):
        forge = self.forge(answers=(later(), later(), None))
        self.assertEqual(self.land(forge, retries=5, wait=3.0), forge.landed)
        self.assertEqual(len(forge.merges), 3)
        self.assertEqual(self.slept, [3.0, 3.0])

    def test_try_again_later_is_bounded_and_says_nothing_merged(self):
        forge = self.forge(answers=tuple(later() for _ in range(10)))
        with self.assertRaises(landing.LandRefused) as raised:
            self.land(forge, retries=3, wait=2.0)
        self.assertEqual(len(forge.merges), 4)
        self.assertEqual(self.slept, [2.0, 2.0, 2.0])
        self.assertIn("still computing whether #7 merges", str(raised.exception))
        self.assertIn("nothing was merged", str(raised.exception))
        self.assertEqual(self.repo.git("rev-parse", "main"), self.repo.main)

    def test_a_forge_refusal_is_reported_and_a_conflict_is_called_one(self):
        for status, text, kind in (
            (405, "Does not have enough approvals", landing.LandRefused),
            (409, "head out of date", landing.LandRefused),
            (409, "There are merge conflicts", landing.LandConflict),
        ):
            with self.subTest(status=status, text=text):
                forge = self.forge(answers=(landing.ForgeError(status, json.dumps({"message": text})),))
                with self.assertRaises(landing.LandRefused) as raised:
                    self.land(forge)
                self.assertIs(type(raised.exception), kind)
                self.assertIn(text, str(raised.exception))
                self.assertEqual(self.slept, [])

    def test_a_landing_that_lost_its_trailers_is_an_error_naming_them(self):
        forge = self.forge(keep_message=False)
        with self.assertRaises(landing.LandedWrong) as raised:
            self.land(forge)
        why = str(raised.exception)
        self.assertIn(f"#7 landed as {forge.landed}", why)
        self.assertIn("it lacks `Regression-Test: tests/test_thing.py::test_the_thing_stops`", why)
        self.assertIn("[[errata]]", why)

    def test_the_lines_are_resolved_again_in_the_commit_that_actually_landed(self):
        forge = self.forge(lose_file="tests/test_thing.py")
        with self.assertRaises(landing.LandedWrong) as raised:
            self.land(forge)
        self.assertIn("the landing commit's own tree does not carry", str(raised.exception))

    def test_a_landing_commit_that_cannot_be_fetched_is_not_reported_as_good(self):
        forge = self.forge()

        def unreachable(_sha):
            raise landing.HistoryError("no such commit")

        with self.assertRaises(landing.LandedWrong) as raised:
            landing.land(forge, 7, self.head, self.repo.root, fetch=self.repo.fetch(self.head),
                         fetch_commit=unreachable, sleep=self.slept.append, say=self.said.append)
        self.assertIn("could not be fetched", str(raised.exception))

    # -- nothing moved between the checks and the merge ---------------------------

    def moving(self, change) -> FakeForge:
        """A forge on which `change` happens just before the pre-merge re-read."""

        def on_pull(forge: FakeForge) -> None:
            if forge.reads == 2:
                change(forge)

        return self.forge(on_pull=on_pull)

    def test_main_moving_between_the_checks_and_the_merge_is_refused(self):
        def main_moves(_forge):
            self.repo.write("later.txt", "later\n")
            self.repo.commit("chore: someone else landed")

        why = self.refused(self.moving(main_moves))
        self.assertIn("main moved from", why)
        self.assertIn("nothing was merged", why)

    def test_a_retarget_a_push_an_edit_or_a_redraft_before_the_merge_is_refused(self):
        for change, expected in (
            (lambda forge: forge.state.update(base={"ref": "effort/x"}), "only lands on main"),
            (lambda forge: forge.state.update(head={"ref": "claude/the-fix", "sha": "1" * 40}), "head is " + "1" * 40),
            (lambda forge: forge.state.update(body="Regression-Test: tests/test_thing.py::test_other\n"),
             "description was edited while landing"),
            (lambda forge: forge.state.update(title="WIP: " + self.TITLE), "still a draft"),
            (lambda forge: forge.state.update(state="closed"), "is closed"),
        ):
            with self.subTest(expected=expected):
                self.assertIn(expected, self.refused(self.moving(change)))

    # -- the message is the merge train's -----------------------------------------

    def test_the_real_body_of_1596_lands_as_the_train_would_with_its_six_raft_client_trailers(self):
        body = (FIXTURES / "pr-1596-body.md").read_text(encoding="utf-8")
        golden = (FIXTURES / "pr-1596-train-message.txt").read_text(encoding="utf-8")
        source = "".join(f"#[tokio::test]\nasync fn {name}() {{}}\n\n" for name in RAFT_TESTS)
        title = "fix(hiqlite): lease idle Raft client connections instead of dialing per client"
        branch = "fix/raft-client-reuse-idle-connections"
        head = self.repo.branch(branch, title, {RAFT_CLIENT: source})
        state = {**pull(1596, title, head, body, branch), "html_url": "http://forge.lan:3000/noirr/plurx/pulls/1596"}
        forge = FakeForge(self.repo, state)
        sha = self.land(forge, head)
        (_number, _head, subject, message), = forge.merges
        self.assertEqual(subject, f"Merge pull request '{title}' (#1596) from {branch} into main")
        # What ci-fleet 472831c's `_merge_message` builds for this pull request,
        # joined as its `_build` joins them for the commit it tests.
        self.assertEqual(subject + "\n\n" + message + "\n", golden)
        expected = [f"Regression-Test: {RAFT_CLIENT}::{name}" for name in RAFT_TESTS]
        self.assertEqual(self.said[1:7], expected)
        self.assertEqual([f"Regression-Test: {value}" for value in
                          landing.parse_regression_fields(forge.commit_message(sha))], expected)

    # -- the wire ----------------------------------------------------------------

    def test_the_merge_request_is_pinned_to_the_head_carries_the_message_and_deletes_the_branch(self):
        response = mock.MagicMock()
        response.__enter__.return_value = response
        response.read.return_value = b""
        opener = mock.Mock(return_value=response)
        forge = landing.Forge("https://forge.example/", "owner/repo", "test-token", opener)
        forge.merge(7, self.head, "the title", "Regression-Test: a::b")
        request = opener.call_args.args[0]
        self.assertEqual(request.full_url, "https://forge.example/api/v1/repos/owner/repo/pulls/7/merge")
        self.assertEqual(request.get_method(), "POST")
        self.assertEqual(request.get_header("Authorization"), "token test-token")
        self.assertEqual(json.loads(request.data), {
            "Do": "merge",
            "MergeTitleField": "the title",
            "MergeMessageField": "Regression-Test: a::b",
            "head_commit_id": self.head,
            "delete_branch_after_merge": True,
        })

    def test_the_gate_is_read_from_every_status_of_the_head(self):
        # The combined /status view keeps only the newest status per context:
        # a later skipped gate would hide the requested run's green one.
        pages = [[{"id": 9, "context": GATE, "status": "skipped", "creator": None}] + [{"id": 100 + i, "context": "other", "status": "success"}
                                                                       for i in range(49)],
                 [{"id": 5, "context": GATE, "status": "success", "creator": None}]]

        def opener(request, timeout=None):
            response = mock.MagicMock()
            response.__enter__.return_value = response
            response.read.return_value = json.dumps(pages[len(urls)]).encode()
            urls.append(request.full_url)
            return response

        urls: list[str] = []
        forge = landing.Forge("https://forge.example", "owner/repo", "test-token", opener)
        self.assertEqual(landing.reported_gate(forge.statuses(self.head))[0], "success")
        self.assertEqual(urls, [f"https://forge.example/api/v1/repos/owner/repo/commits/{self.head}/statuses?page={n}&limit=50"
                                for n in (1, 2)])

    def test_the_token_never_follows_a_redirect(self):
        seen: list[tuple[str, str | None]] = []

        def server(redirect_to: str | None):
            class Handler(http.server.BaseHTTPRequestHandler):
                def do_GET(self):
                    seen.append((self.path, self.headers.get("Authorization")))
                    if redirect_to:
                        self.send_response(302)
                        self.send_header("Location", redirect_to + self.path)
                        self.send_header("Content-Length", "0")
                        self.end_headers()
                    else:
                        payload = b'{"number": 7}'
                        self.send_response(200)
                        self.send_header("Content-Length", str(len(payload)))
                        self.end_headers()
                        self.wfile.write(payload)

                def log_message(self, *_args):
                    pass

            httpd = http.server.HTTPServer(("127.0.0.1", 0), Handler)
            threading.Thread(target=httpd.serve_forever, daemon=True).start()
            self.addCleanup(httpd.server_close)
            self.addCleanup(httpd.shutdown)
            return f"http://127.0.0.1:{httpd.server_address[1]}"

        elsewhere = server(None)
        forge = landing.Forge(server(elsewhere), "owner/repo", "sekrit-token")
        with self.assertRaises(landing.ForgeError) as raised:
            forge.pull(7)
        self.assertEqual(raised.exception.status, 302)
        self.assertEqual(seen, [("/api/v1/repos/owner/repo/pulls/7", "token sekrit-token")],
                         "only the configured forge may see the request")

    def test_the_command_line_wants_a_full_head_a_real_reason_and_never_prints_the_token(self):
        for argv, expected in (
            (["7", "--head", self.head[:9]], "full 40-character"),
            (["7", "--head", self.head, "--accept-untested", "  "], "needs the reason"),
        ):
            with self.subTest(argv=argv):
                err = io.StringIO()
                with mock.patch.dict("os.environ", {"FORGEJO_TOKEN": "sekrit-token"}), contextlib.redirect_stderr(err):
                    code = landing.main_land([*argv, "--root", str(self.repo.root)])
                self.assertEqual(code, 2)
                self.assertIn(expected, err.getvalue())
                self.assertNotIn("sekrit-token", err.getvalue())

    # -- a moved main (AGENTS.md "Landing on main": test once, land the tested head) --

    def notes(self) -> list[str]:
        return [line for line in self.said if "past #7's base" in line]

    def promotion(self) -> tuple[FakeForge, str]:
        head = self.repo.branch("effort/the-thing", "feat(thing): the thing",
                                {"thing.txt": "the thing\n"})
        forge = FakeForge(self.repo, pull(7, "feat(thing): promote the thing", head, "",
                                          branch="effort/the-thing"))
        forge.effort_qualification = lambda number, head_sha, main, root, run_id: {
            "run": run_id, "job": 6, "tree": "1" * 40, "url": "https://forge.example/runs/5"}
        return forge, head

    def test_an_effort_promotion_lands_on_its_qualification_with_both_parents_bound(self):
        forge, head = self.promotion()
        main = self.repo.git("rev-parse", "main")
        sha = self.land(forge, head, qualification_run=5)
        self.assertEqual(self.repo.git("rev-parse", f"{sha}^1", f"{sha}^2").split(), [main, head])
        self.assertTrue(any(line.startswith("Verified ci / effort qualification: run 5")
                            for line in self.said))

    def test_an_effort_promotion_without_its_qualification_never_reaches_the_merge(self):
        forge, head = self.promotion()
        self.assertIn("names no qualification receipt", self.refused(forge, head))

    def test_main_racing_in_after_the_last_look_is_reported_against_the_exact_tree_proof(self):
        forge, head = self.promotion()
        merge = forge.merge

        def raced(*args):
            self.repo.write("raced.txt", "raced in\n")
            self.repo.commit("chore: raced in after the last look")
            merge(*args)

        forge.merge = raced
        with self.assertRaises(landing.LandedWrong) as raised:
            self.land(forge, head, qualification_run=5)
        self.assertIn("not the qualified main", str(raised.exception))

    def test_a_green_head_lands_over_a_moved_main_and_is_told_no_re_merge_is_needed(self):
        self.repo.write("other.txt", "someone else landed\n")
        self.repo.commit("chore: main moved")
        self.repo.write("more.txt", "and again\n")
        main = self.repo.commit("chore: main moved again")
        sha = self.land(self.forge())
        self.assertEqual(self.repo.git("rev-parse", f"{sha}^1", f"{sha}^2").split(), [main, self.head],
                         "the landing merges the reviewed head itself onto the moved main")
        [note] = self.notes()
        self.assertIn(f"main {main[:9]} is 2 commits past #7's base", note)
        self.assertIn("needs no re-merge and no new lane", note)
        self.assertIn(f"git log {self.head[:9]}..{main[:9]}", note)

    def test_only_the_commits_main_gained_since_the_head_last_merged_it_are_counted(self):
        self.repo.write("other.txt", "first\n")
        self.repo.commit("chore: main moved")
        self.repo.git("checkout", "-q", "claude/the-fix")
        self.repo.git("merge", "-q", "--no-ff", "main", "-m", "Merge main into the fix")
        head = self.repo.git("rev-parse", "HEAD")
        self.repo.git("checkout", "-q", "main")
        self.repo.write("later.txt", "later\n")
        main = self.repo.commit("chore: main moved after the merge")
        self.land(self.forge(head=head), head)
        [note] = self.notes()
        self.assertIn(f"main {main[:9]} is 1 commit past #7's base", note)

    def test_a_head_that_already_contains_main_gets_no_note(self):
        self.assertIsNone(landing.main_moved_note(self.repo.root, 7, self.repo.git("rev-parse", "main"),
                                                  self.head))
        self.land(self.forge())
        self.assertEqual(self.notes(), [])

    def test_the_note_never_claims_the_gate_passed_and_an_untested_landing_still_warns(self):
        self.repo.write("other.txt", "someone else landed\n")
        self.repo.commit("chore: main moved")
        self.land(self.forge(gate="failure"), untested="Paul ordered it: outage")
        [note] = self.notes()
        self.assertNotIn("stands", note)
        self.assertTrue(any(line.startswith("WARNING: LANDING AN UNTESTED HEAD") for line in self.said))

    def test_a_git_failure_reading_main_leaves_the_landing_alone(self):
        with mock.patch.object(landing, "_git", side_effect=landing.HistoryError("bad object")):
            self.assertIsNone(landing.main_moved_note(self.repo.root, 7, "a" * 40, self.head))

    def test_a_conflict_says_to_merge_main_once_and_request_the_lane_once(self):
        head = self.repo.branch("claude/conflict", "fix(thing): edit the readme", {"README.md": "theirs\n"})
        self.repo.write("README.md", "ours\n")
        self.repo.commit("chore: main moved")
        forge = self.forge("fix(thing): edit the readme", head, change={"mergeable": False})
        why = self.refused(forge, head, kind=landing.LandConflict)
        self.assertIn("merge main into the branch once", why)
        self.assertIn("request the lane once on the new head", why)


class BatchForge(FakeForge):
    """A forge whose member head carries ci-fleet's batch status (docs/ci/REQUESTED-LANE.md, "Batches").

    The batch pull request, its fast-lane run and that run's jobs are what
    `verify_batch` reads back; each test spoils one of them.
    """

    def __init__(self, repo: Repo, member: dict, batch_pull: dict, run: dict, jobs: list[dict],
                 statuses: list[dict], fetched: str):
        super().__init__(repo, member)
        self.batch_pull = batch_pull
        self.the_run = run
        self.jobs = jobs
        self.member_statuses = statuses
        self.fetched = fetched
        self.fetched_pulls: list[int] = []

    def pull(self, number: int) -> dict:
        if number == self.batch_pull["number"]:
            return dict(self.batch_pull)
        return super().pull(number)

    def statuses(self, sha: str) -> list[dict]:
        self.asked.append(sha)
        return list(self.member_statuses)

    def run(self, run_id: int) -> dict:
        if run_id != self.the_run["id"]:
            raise landing.ForgeError(404, "{}")
        return dict(self.the_run)

    def run_jobs(self, run_id: int) -> list[dict]:
        if run_id != self.the_run["id"]:
            return super().run_jobs(run_id)
        return [dict(job) for job in self.jobs]

    def fetch_pull(self, root: Path, number: int) -> str:
        self.fetched_pulls.append(number)
        return self.fetched


class BatchCase(LandFixture):
    """A member head whose verdict came from a batch run lands only once that run is traced."""

    RUN = 4242
    BATCH_PR = 900

    def setUp(self):
        super().setUp()
        other = self.repo.branch("claude/other", "feat(other): another member", {"other.txt": "other\n"})
        self.repo.git("checkout", "-q", "-b", "lane-batch/b-17", self.repo.main)
        for member in (self.head, other):
            self.repo.git("merge", "-q", "--no-ff", member, "-m", f"lane batch b-17: merge {member[:9]}")
        self.batch_head = self.repo.git("rev-parse", "HEAD")
        self.repo.git("checkout", "-q", "main")
        self.unrelated = self.repo.branch("claude/unrelated", "feat(x): not a member", {"x.txt": "x\n"})

    def description(self, **change) -> str:
        values = {"run": self.RUN, "pull": self.BATCH_PR, "head": self.batch_head, **change}
        return (f"ci-fleet batch b-17: run {values['run']} of #{values['pull']} at {values['head']} green"
                f" · with #8 · interaction")

    def batch_status(self, **change) -> dict:
        return {"id": 31, "context": landing.BATCH_CONTEXT, "status": "success",
                "description": self.description(), "creator": {"login": landing.LANE_BOT},
                "target_url": f"https://forge.example/owner/repo/actions/runs/{self.RUN}",
                "updated_at": "2026-11-24T10:00:00Z", **change}

    def batch_forge(self, *, status: dict | None = None, run: dict | None = None,
                    gate_job: dict | None = None, batch_pull: dict | None = None,
                    fetched: str | None = None, solo: str | None = None) -> BatchForge:
        member = pull(7, self.TITLE, self.head, self.body)
        the_run = {"id": self.RUN, "workflow_id": "main-fast-lane.yml", "event": "pull_request",
                   "status": "success", "commit_sha": self.batch_head,
                   "event_payload": json.dumps({"number": self.BATCH_PR, "action": "label_updated",
                                                "pull_request": {"number": self.BATCH_PR}}),
                   **(run or {})}
        jobs = [{"id": 1, "run_id": self.RUN, "name": "fast policy and contract preflight", "status": "success"},
                {"id": 2, "run_id": self.RUN, "name": "Main promotion gate", "status": "success",
                 **(gate_job or {})}]
        the_pull = {**pull(self.BATCH_PR, "lane batch b-17", self.batch_head, "", branch="lane-batch/b-17"),
                    "state": "closed", **(batch_pull or {})}
        statuses = [status or self.batch_status()]
        if solo is not None:
            statuses.append({"id": 40, "context": GATE, "status": solo, "creator": None})
        forge = BatchForge(self.repo, member, the_pull, the_run, jobs, statuses,
                           self.batch_head if fetched is None else fetched)
        return forge

    def ignored(self, forge: BatchForge, reason: str) -> None:
        why = self.refused(forge)
        self.assertIn("has reported no 'main fast lane / Main promotion gate' status", why)
        notes = [line for line in self.said if line.startswith(f"Ignoring '{landing.BATCH_CONTEXT}'")]
        self.assertEqual(len(notes), 1, self.said)
        self.assertIn(reason, notes[0])

    def test_a_verified_batch_pass_lands_the_member(self):
        forge = self.batch_forge()
        sha = self.land(forge)
        self.assertEqual(sha, self.repo.git("rev-parse", "main"))
        self.assertIn(f"Verified {landing.BATCH_CONTEXT}: batch b-17: run {self.RUN} of #{self.BATCH_PR} "
                      f"at {self.batch_head}, its 'Main promotion gate' job 2", self.said)
        self.assertEqual(forge.fetched_pulls, [self.BATCH_PR])

    def test_a_batch_status_is_never_read_as_the_solo_gate(self):
        self.assertEqual(landing.reported_gate([self.batch_status()]), ("missing", ""))

    def test_a_run_of_another_workflow_is_ignored(self):
        self.ignored(self.batch_forge(run={"workflow_id": "ci.yml"}), "is 'ci.yml', not main-fast-lane.yml")

    def test_a_run_that_is_not_a_pull_request_run_is_ignored(self):
        self.ignored(self.batch_forge(run={"event": "workflow_dispatch"}), "not pull_request")

    def test_a_run_whose_gate_job_failed_is_ignored(self):
        self.ignored(self.batch_forge(gate_job={"status": "failure"}), "'Main promotion gate' job is 'failure'")

    def test_a_run_that_did_not_succeed_is_ignored(self):
        self.ignored(self.batch_forge(run={"status": "failure"}), "concluded 'failure'")

    def test_a_run_of_another_head_is_ignored(self):
        self.ignored(self.batch_forge(run={"commit_sha": self.unrelated}), f"not batch head {self.batch_head}")

    def test_a_batch_pull_request_at_another_head_is_ignored(self):
        self.ignored(self.batch_forge(batch_pull={"head": {"ref": "lane-batch/b-17", "sha": self.unrelated}}),
                     f"#{self.BATCH_PR} head is {self.unrelated}")

    def test_a_fetched_batch_head_that_differs_is_ignored(self):
        self.ignored(self.batch_forge(fetched=self.unrelated), f"refs/pull/{self.BATCH_PR}/head is {self.unrelated}")

    def test_a_member_that_is_not_in_the_batch_is_ignored(self):
        forge = self.batch_forge()
        forge.state = pull(7, self.TITLE, self.unrelated, self.body)
        why = self.refused(forge, head=self.unrelated)
        self.assertIn("has not passed", why)
        self.assertTrue(any(f"{self.unrelated} is not an ancestor of batch head {self.batch_head}" in line
                            for line in self.said), self.said)

    def test_a_malformed_description_is_ignored(self):
        for description in (
            self.description().replace(" green", " red"),
            self.description(head=self.batch_head[:12]),
            self.description() + " · and more",
            "ci-fleet batch b-17: run 4242 green",
        ):
            with self.subTest(description=description):
                self.said.clear()
                self.ignored(self.batch_forge(status=self.batch_status(description=description)),
                             "is not ci-fleet's batch grammar")

    def test_a_batch_pull_request_not_from_a_lane_batch_branch_is_ignored(self):
        for branch in ("claude/b-17", "lane-batch/b-18"):
            with self.subTest(branch=branch):
                self.said.clear()
                self.ignored(self.batch_forge(batch_pull={"head": {"ref": branch, "sha": self.batch_head}}),
                             f"is from {branch!r}, not lane-batch/b-17")

    def test_a_closed_batch_whose_branch_was_deleted_still_verifies(self):
        # Forgejo then answers head.ref = refs/pull/<n>/head; head.label keeps the branch.
        head = {"label": "lane-batch/b-17", "ref": f"refs/pull/{self.BATCH_PR}/head", "sha": self.batch_head}
        self.land(self.batch_forge(batch_pull={"head": head}))
        self.assertTrue(any(line.startswith(f"Verified {landing.BATCH_CONTEXT}") for line in self.said))

    def test_a_deleted_branch_must_still_have_been_a_lane_batch_branch(self):
        head = {"label": "claude/b-17", "ref": f"refs/pull/{self.BATCH_PR}/head", "sha": self.batch_head}
        self.ignored(self.batch_forge(batch_pull={"head": head}), "is from 'claude/b-17'")

    def test_a_batch_pull_request_into_another_base_is_ignored(self):
        self.ignored(self.batch_forge(batch_pull={"base": {"ref": "release"}}), "does not target main")

    def test_a_batch_status_from_another_account_is_ignored(self):
        self.ignored(self.batch_forge(status=self.batch_status(creator={"login": "pjunod"})),
                     "posted by pjunod, not ci-fleet-lane")

    def test_an_unreadable_run_is_ignored(self):
        self.ignored(self.batch_forge(status=self.batch_status(description=self.description(run=5))),
                     "could not show its run or pull request")

    def test_an_unverified_batch_status_does_not_hide_a_solo_pass(self):
        forge = self.batch_forge(run={"workflow_id": "ci.yml"}, solo="success")
        self.land(forge)
        self.assertEqual(len(forge.merges), 1)
        self.assertFalse(any(line.startswith("Ignoring") for line in self.said))

    def test_an_unverified_batch_status_does_not_turn_a_solo_failure_into_a_pass(self):
        why = self.refused(self.batch_forge(run={"event": "push"}, solo="failure"))
        self.assertIn("is failure", why)


class FamilyForge(BatchForge):
    """A forge whose member head carries ci-fleet's Apple family status; `runs` maps run id to (run, jobs)."""

    runs: dict

    def run(self, run_id: int) -> dict:
        if run_id not in self.runs:
            raise landing.ForgeError(404, "{}")
        return dict(self.runs[run_id][0])

    def run_jobs(self, run_id: int) -> list[dict]:
        return [dict(job) for job in self.runs[run_id][1]]

    def fetch(self, root: Path, number: int) -> tuple[str, str]:
        self.repo.git("update-ref", "refs/land/main", "main")
        return self.repo.git("rev-parse", "main"), self.state["head"]["sha"]


class FamilyCase(LandFixture):
    """A head whose Apple job ran once on a combined tree lands only when both halves are traced.

    Every test but the first spoils one thing the landing check must notice.
    """

    RUN, BATCH_PR, OWN = 4242, 900, 3131

    def setUp(self):
        super().setUp()
        self.other = self.repo.branch("claude/other", "feat(other): another member", {"other.txt": "other\n"})
        self.unrelated = self.repo.branch("claude/unrelated", "feat(x): not a member", {"x.txt": "x\n"})
        self.batch_head = self.combine(self.head, self.other)

    def combine(self, *heads: str, start: str | None = None) -> str:
        self.repo.git("checkout", "-q", "--detach", start or self.repo.main)
        for head in heads:
            self.repo.git("merge", "-q", "--no-ff", head, "-m", f"merge {head[:9]}")
        head = self.repo.git("rev-parse", "HEAD")
        self.repo.git("checkout", "-q", "main")
        return head

    def description(self, **change) -> str:
        values = {"run": self.RUN, "pull": self.BATCH_PR, "head": self.batch_head, "own": self.OWN, **change}
        return (f"ci-fleet apple batch b-17: run {values['run']} of #{values['pull']} at {values['head']} green"
                f" · own run {values['own']}")

    def family_forge(self, *, status=None, run=None, labels=("lane-apple",), ref="lane-batch/b-17", gate=None,
                     own=None, own_labels=("lane",), own_number=7, own_jobs=None, batch_pull=None) -> FamilyForge:
        def payload(number, names, ref):
            return json.dumps({"number": number, "action": "label_updated", "pull_request": {
                "number": number, "draft": False, "head": {"ref": ref}, "labels": [{"name": name} for name in names]}})

        combined = {"id": self.RUN, "workflow_id": "main-fast-lane.yml", "event": "pull_request", "status": "success",
                    "commit_sha": self.batch_head, "event_payload": payload(self.BATCH_PR, labels, ref), **(run or {})}
        mine = {"id": self.OWN, "workflow_id": "main-fast-lane.yml", "event": "pull_request", "status": "cancelled",
                "commit_sha": self.head, "event_payload": payload(own_number, own_labels, "claude/the-fix"), **(own or {})}
        jobs = {**{name: "success" for name in landing.FAMILY_REQUIRED}, "fast Rust gate": "skipped",
                landing.FAMILY_JOB: "cancelled", landing.GATE_JOB: "cancelled", landing.FAMILY_GATE_JOB: "cancelled",
                **(own_jobs or {})}
        own_rows = [{"id": n, "run_id": self.OWN, "name": name, "status": state}
                    for n, (name, state) in enumerate(jobs.items(), 10) if state is not None]
        gates = [{"id": 2, "run_id": self.RUN, "name": landing.FAMILY_GATE_JOB, "status": "success", **(gate or {})}]
        the_pull = {**pull(self.BATCH_PR, "apple lane batch b-17", self.batch_head, "", branch="lane-batch/b-17"),
                    "state": "closed", **(batch_pull or {})}
        the_status = {"id": 31, "context": landing.FAMILY_CONTEXT, "status": "success",
                      "description": self.description(), "creator": {"login": landing.LANE_BOT}, **(status or {})}
        forge = FamilyForge(self.repo, pull(7, self.TITLE, self.head, self.body), the_pull, combined, gates,
                            [the_status], self.batch_head)
        forge.runs = {self.RUN: (combined, gates), self.OWN: (mine, own_rows)}
        return forge

    def ignored(self, forge: FamilyForge, reason: str) -> None:
        self.said.clear()
        self.refused(forge)
        notes = [line for line in self.said if line.startswith(f"Ignoring '{landing.FAMILY_CONTEXT}'")]
        self.assertEqual(len(notes), 1, self.said)
        self.assertIn(reason, notes[0])

    def test_a_verified_family_pass_lands_the_member(self):
        for state in ("cancelled", "waiting", "blocked"):
            with self.subTest(state=state):
                landing.verify_family(self.family_forge(own_jobs={landing.FAMILY_JOB: state}),
                                      {"description": self.description(), "creator": {"login": landing.LANE_BOT}},
                                      7, self.head, self.repo.root)
        forge = self.family_forge()  # among the other green statuses every head carries
        forge.member_statuses.append({"id": 90, "context": "main fast lane / paperwork (pull_request)", "status": "success"})
        self.assertEqual(self.land(forge), self.repo.git("rev-parse", "main"))
        self.assertTrue(any(line.startswith(f"Verified {landing.FAMILY_CONTEXT}: own run {self.OWN}")
                            for line in self.said), self.said)

    def test_the_names_and_paths_the_check_rests_on_are_these(self):
        self.assertEqual(landing.FAMILY_REQUIRED, (
            "paperwork", "fast-lane validation scope", "structural gate", "fast policy and contract preflight",
            "Rust unit tests", "Rust unit verdict"))
        self.assertEqual(landing.LANE_CODE, (".forgejo", ".github", "validation", "scripts/land", "scripts/paperwork"))
        self.assertEqual((landing.LANE_BOT, landing.FAMILY_LABEL, landing.FAMILY_GATE_JOB, landing.FAMILY_JOB,
                          landing.FAMILY_CONTEXT, landing.LANE_WORKFLOW, landing.BATCH_BRANCH, landing.TARGET),
                         ("ci-fleet-lane", "lane-apple", "Lane family gate", "Apple compile and native TV navigation",
                          "main fast lane / Apple family (batch)", "main-fast-lane.yml", "lane-batch/", "main"))
        # rust-units.yml is called by the lane, and its jobs are listed in the lane's run.
        workflow = "".join((landing.REPO_ROOT / ".forgejo/workflows" / name).read_text().replace('"', "")
                           for name in ("main-fast-lane.yml", "rust-units.yml"))
        for name in (*landing.FAMILY_REQUIRED, landing.FAMILY_JOB, landing.FAMILY_GATE_JOB, landing.GATE_JOB):
            self.assertEqual(workflow.count(f"\n    name: {name}\n"), 1, name)

    def test_the_family_gate_of_the_own_run_counts_only_when_it_never_ran(self):
        for state in ("blocked", "cancelled", "skipped"):
            with self.subTest(state=state):
                forge = self.family_forge(own_jobs={landing.FAMILY_GATE_JOB: state})
                landing.verify_family(forge, forge.member_statuses[0], 7, self.head, self.repo.root)
        for state in ("failure", "running", "waiting"):
            with self.subTest(state=state):
                self.ignored(self.family_forge(own_jobs={landing.FAMILY_GATE_JOB: state}), "'Lane family gate' is")

    def test_main_moving_on_after_the_combined_run_does_not_spoil_it(self):
        self.repo.write("later.txt", "later\n")
        self.repo.commit("feat(later): main moved")
        self.land(self.family_forge())

    def test_an_older_copy_of_this_script_cannot_read_the_status_as_the_gate(self):
        self.assertFalse(landing.FAMILY_CONTEXT.startswith(landing.GATE_CONTEXT))

    def test_a_claim_that_is_not_ci_fleets_is_ignored(self):
        self.ignored(self.family_forge(status={"creator": {"login": "pjunod"}}), "posted by pjunod")
        for text in (self.description() + " · more", self.description().replace(" · own run 3131", ""),
                     self.description(head=self.batch_head[:12]), self.description().replace("apple", "linux")):
            with self.subTest(text=text):
                self.ignored(self.family_forge(status={"description": text}), "is not ci-fleet's batch grammar")

    def test_a_combined_run_that_is_not_a_green_family_run_is_ignored(self):
        for change, why in (({"run": {"workflow_id": "ci.yml"}}, "not main-fast-lane.yml"),
                            ({"run": {"event": "push"}}, "not pull_request"),
                            ({"run": {"commit_sha": self.unrelated}}, "not batch head"),
                            ({"run": {"status": "cancelled"}}, "concluded 'cancelled'"),
                            ({"labels": ("lane",)}, "was not asked for with 'lane-apple'"),
                            ({"ref": "claude/x"}, "was not asked for with 'lane-apple'"),
                            ({"gate": {"status": "skipped"}}, "job is 'skipped'"),
                            ({"gate": {"name": "Main promotion gate"}}, "has 0 'Lane family gate' jobs"),
                            ({"gate": {"run_id": 98}}, "job is 'success'"),
                            ({"batch_pull": {"head": {"ref": "claude/x", "label": "lane-batch/b-17",
                                                      "sha": self.batch_head}}}, "not lane-batch/b-17"),
                            ({"batch_pull": {"base": {"ref": "release"}}}, "does not target main"),
                            ({"batch_pull": {"head": {"ref": "claude/b-17", "sha": self.batch_head}}},
                             "not lane-batch/b-17")):
            with self.subTest(change=change):
                self.ignored(self.family_forge(**change), why)

    def test_an_own_run_that_is_not_this_heads_requested_lane_is_ignored(self):
        def payload(number, inner):
            return {"event_payload": json.dumps({"number": number, "action": "label_updated", "pull_request": {
                "number": inner, "draft": False, "head": {"ref": "claude/the-fix"}, "labels": [{"name": "lane"}]}})}

        for change, why in (({"own": {"commit_sha": self.other}}, "is not a main-fast-lane.yml pull_request run"),
                            ({"own": {"id": 98}}, "is not a main-fast-lane.yml pull_request run"),
                            ({"own": {"event": "push"}}, "is not a main-fast-lane.yml pull_request run"),
                            ({"own": payload(7, 8)}, "is not the requested lane of #7"),
                            ({"own": payload(8, 7)}, "is not the requested lane of #7"),
                            ({"own": payload(7, None)}, "is not the requested lane of #7"),
                            ({"own": {"workflow_id": "ci.yml"}}, "is not a main-fast-lane.yml pull_request run"),
                            ({"own_labels": ()}, "is not the requested lane of #7"),
                            ({"own_number": 8}, "is not the requested lane of #7"),
                            ({"status": {"description": self.description(own=5)}}, "could not be read")):
            with self.subTest(change=change):
                self.ignored(self.family_forge(**change), why)

    def test_an_own_run_with_any_other_job_not_green_is_ignored(self):
        for name in landing.FAMILY_REQUIRED:
            for state in ("skipped", "failure", "cancelled", "waiting", None):
                with self.subTest(name=name, state=state):
                    self.ignored(self.family_forge(own_jobs={name: state}), f"'{name}' is")
        for state in ("failure", "cancelled", "running", "waiting", "blocked"):
            with self.subTest(state=state):
                self.ignored(self.family_forge(own_jobs={"fast web syntax gate": state}), "'fast web syntax gate' is")

    def test_a_job_listed_twice_never_passes_on_one_of_them(self):
        def listed(name, *states):
            forge = self.family_forge(own_jobs={name: None})
            forge.runs[self.OWN][1].extend({"id": 50 + n, "run_id": self.OWN, "name": name, "status": state}
                                           for n, state in enumerate(states))
            return forge

        for name in landing.FAMILY_REQUIRED:
            self.ignored(listed(name, "success", "success"), f"'{name}' is")
        self.ignored(listed(landing.FAMILY_JOB, "cancelled", "cancelled"), f"'{landing.FAMILY_JOB}' is")
        for states in (("success", "failure"), ("failure", "success")):
            self.ignored(listed("fast web syntax gate", *states), "'fast web syntax gate' is")
            self.ignored(listed(landing.FAMILY_GATE_JOB, *states), "'Lane family gate' is")
        forge = self.family_forge()
        forge.runs[self.RUN][1].append({"id": 3, "run_id": self.RUN, "name": landing.FAMILY_GATE_JOB, "status": "success"})
        self.ignored(forge, "has 2 'Lane family gate' jobs")

    def test_a_family_status_that_is_not_success_is_not_read(self):
        for state in ("pending", "failure", "error", "warning", "skipped", ""):
            with self.subTest(state=state):
                self.said.clear()
                self.assertIn("has reported no", self.refused(self.family_forge(status={"status": state})))
                self.assertFalse([line for line in self.said if landing.FAMILY_CONTEXT in line])

    def test_a_head_whose_own_apple_job_has_a_verdict_or_still_runs_is_ignored(self):
        for state in ("success", "failure", "running", "skipped", None):
            with self.subTest(state=state):
                self.ignored(self.family_forge(own_jobs={landing.FAMILY_JOB: state}), f"'{landing.FAMILY_JOB}' is")

    def test_a_combined_tree_without_exactly_this_head_is_ignored(self):
        self.batch_head = self.combine(self.other, self.unrelated)
        self.ignored(self.family_forge(), "is not one of the combined heads")
        # An ancestor of a combined head is not the head that was combined.
        self.repo.git("checkout", "-q", "--detach", self.head)
        self.repo.write("more.txt", "more\n")
        newer = self.repo.commit("fix(thing): more")
        self.batch_head = self.combine(newer, self.other)
        self.ignored(self.family_forge(), "is not one of the combined heads")

    def test_a_merge_whose_tree_git_would_not_make_is_ignored(self):
        self.repo.git("checkout", "-q", "--detach", self.batch_head)
        self.repo.git("rm", "-q", "tests/test_thing.py")
        self.repo.git("commit", "-q", "--amend", "--no-edit")
        self.batch_head = self.repo.git("rev-parse", "HEAD")
        self.repo.git("checkout", "-q", "main")
        self.ignored(self.family_forge(), "is not the merge of its parents")

    def test_an_extra_commit_on_the_combined_tree_is_ignored(self):
        self.repo.git("checkout", "-q", "--detach", self.batch_head)
        self.repo.write("extra.txt", "extra\n")
        self.batch_head = self.repo.commit("chore: not a merge")
        self.repo.git("checkout", "-q", "main")
        self.ignored(self.family_forge(), "is not a merge of one head")

    def test_a_merge_of_more_than_one_head_at_once_is_ignored(self):
        self.repo.git("checkout", "-q", "--detach", self.repo.main)
        self.repo.git("merge", "-q", "--no-ff", self.head, self.other, "-m", "both at once")
        self.batch_head = self.repo.git("rev-parse", "HEAD")
        self.repo.git("checkout", "-q", "main")
        self.assertEqual(len(self.repo.git("rev-list", "--parents", "-n", "1", self.batch_head).split()), 4)
        self.ignored(self.family_forge(), "is not a merge of one head")

    def test_a_git_that_fails_is_never_an_answer(self):
        real = subprocess.run

        def failing(wanted, code, first_only=False):
            hits = []

            def run(command, *args, **options):
                done = real(command, *args, **options)
                if all(word in command for word in wanted) and not (first_only and hits):
                    hits.append(command)
                    done.returncode = code
                return done
            return mock.patch.object(landing.subprocess, "run", run), hits

        def verify():
            forge = self.family_forge()
            landing.verify_family(forge, forge.member_statuses[0], 7, self.head, self.repo.root)

        verify()
        # The right output with a failing exit code, so only the code can be what refuses it.
        for wanted in (("rev-list",), ("merge-tree",), ("rev-parse", f"{self.batch_head}^{{tree}}"),
                       ("merge-base", "--all"), ("diff",)):
            for code in (1, 128):
                patched, hits = failing(wanted, code)
                with self.subTest(wanted=wanted, code=code), patched:
                    with self.assertRaisesRegex(landing.BatchUnverified, "cannot check the combined tree"):
                        verify()
                    self.assertTrue(hits)
        for code in (2, 128, -9):
            patched, hits = failing(("--is-ancestor", self.batch_head), code, first_only=True)
            with self.subTest(ancestor=code), patched:
                with self.assertRaisesRegex(landing.BatchUnverified, "is not a merge of one head"):
                    verify()
                self.assertTrue(hits)

    def test_lane_code_moved_away_or_moved_in_is_a_change_of_it(self):
        text = "".join(f"line {n}\n" for n in range(30))
        self.repo.write("scripts/land", text)
        self.repo.write("tools/other", text.replace("line", "row"))
        self.repo.main = self.repo.commit("feat(ci): main has a lane script")
        for old, new in (("scripts/land", "tools/land"), ("tools/other", "scripts/paperwork"),
                         ("scripts/land", "scripts/paperwork")):
            with self.subTest(old=old, new=new):
                self.repo.git("checkout", "-q", "--detach", self.repo.main)
                self.repo.git("mv", old, new)
                mover = self.repo.commit("refactor: move it")
                self.repo.git("checkout", "-q", "main")
                self.batch_head = self.combine(self.head, mover)
                self.ignored(self.family_forge(), "the combined tree changes the lane's own code")

    def test_a_combined_tree_that_does_not_start_from_main_is_ignored(self):
        self.batch_head = self.combine(self.head, start=self.unrelated)
        self.ignored(self.family_forge(), "is not a merge of one head")

    def test_a_member_or_partner_that_changes_the_lanes_own_code_is_ignored(self):
        for path in (".forgejo/workflows/main-fast-lane.yml", ".github/x", "validation/landing.py", "scripts/land",
                     "scripts/paperwork"):
            with self.subTest(path=path):
                judge = self.repo.branch(f"claude/judge-{path.replace('/', '-')}", "feat(ci): judge", {path: "x\n"})
                self.batch_head = self.combine(self.head, judge)
                self.ignored(self.family_forge(), "the combined tree changes the lane's own code")
        # A member whose change main also has leaves no trace in the combined tree, but judged its own run.
        self.repo.git("checkout", "-q", "claude/the-fix")
        self.repo.write("validation/landing.py", "same\n")
        self.head = self.repo.commit("fix(thing): judge")
        self.repo.git("checkout", "-q", "main")
        self.repo.write("validation/landing.py", "same\n")
        self.batch_head = self.combine(self.head, start=self.repo.commit("feat(ci): the same change"))
        self.ignored(self.family_forge(), f"{self.head} changes the lane's own code")

    def test_the_callers_git_settings_do_not_decide_the_merge(self):
        """One head renames the file another edits: with `merge.renames=false` that merge is a conflict."""
        lines = [f"line {n}\n" for n in range(30)]
        self.repo.write("story.txt", "".join(lines))
        self.repo.main = self.repo.commit("docs: a story")
        editor = self.repo.branch("claude/editor", "docs: edit it", {"story.txt": "".join(["changed\n", *lines[1:]])})
        self.repo.git("checkout", "-q", "--detach", self.repo.main)
        self.repo.git("mv", "story.txt", "tale.txt")
        mover = self.repo.commit("docs: rename it")
        self.repo.git("checkout", "-q", "main")
        self.batch_head = self.combine(self.head, editor, mover)
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / "gitconfig"
            config.write_text("[merge]\n\trenames = false\n")
            with mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": str(config)}):
                parents = self.repo.git("rev-list", "--parents", "-n", "1", self.batch_head).split()[1:]
                plain = subprocess.run(["git", "-C", str(self.repo.root), "merge-tree", "--write-tree", *parents],
                                       capture_output=True, check=False)
                if plain.returncode == 0:
                    self.skipTest("this git's merge-tree ignores merge.renames, so the setting cannot matter here")
                forge = self.family_forge()
                landing.verify_family(forge, forge.member_statuses[0], 7, self.head, self.repo.root)
            with mock.patch.dict(os.environ, {"GIT_CONFIG_SYSTEM": str(config), "GIT_CONFIG_NOSYSTEM": "0"}):
                forge = self.family_forge()
                landing.verify_family(forge, forge.member_statuses[0], 7, self.head, self.repo.root)

    def test_answers_that_belong_to_another_run_or_pull_request_are_ignored(self):
        self.ignored(self.family_forge(run={"id": 99}), "reads back as 99")
        for number, inner in ((901, 901), (901, self.BATCH_PR), (self.BATCH_PR, 901)):
            payload = json.dumps({"number": number, "action": "label_updated", "pull_request": {
                "number": inner, "draft": False, "head": {"ref": "lane-batch/b-17"}, "labels": [{"name": "lane-apple"}]}})
            self.ignored(self.family_forge(run={"event_payload": payload}), f"is not a run of #{self.BATCH_PR}")
        self.ignored(self.family_forge(batch_pull={"head": {"ref": "lane-batch/b-17", "sha": self.other}}),
                     f"#{self.BATCH_PR} head is {self.other}")
        forge = self.family_forge()
        forge.fetched = self.other
        self.ignored(forge, f"refs/pull/{self.BATCH_PR}/head is {self.other}")
        forge = self.family_forge()
        forge.runs[self.OWN][1][0]["run_id"] = 98
        self.ignored(forge, "lists a job of run 98")

    def test_a_head_with_two_merge_bases_is_ignored(self):
        # Its own changes cannot be told from main's, so neither can a change to the lane.
        side = self.repo.branch("claude/side", "feat(side): side", {"side.txt": "side\n"})
        self.repo.git("merge", "-q", "--no-ff", self.unrelated, "-m", "main takes unrelated")
        self.repo.git("merge", "-q", "--no-ff", side, "-m", "main takes side")
        self.repo.git("checkout", "-q", "claude/the-fix")
        for head in (self.unrelated, side):
            self.repo.git("merge", "-q", "--no-ff", head, "-m", f"merge {head[:9]}")
        self.head = self.repo.git("rev-parse", "HEAD")
        self.repo.git("checkout", "-q", "main")
        self.batch_head = self.combine(self.head, start=self.repo.git("rev-parse", "main"))
        self.ignored(self.family_forge(), "has 2 merge bases")

    def test_a_combined_tree_with_no_end_is_ignored(self):
        heads = [self.repo.branch(f"claude/m{n}", f"feat(m{n}): m", {f"m{n}.txt": "m\n"}) for n in range(16)]
        self.batch_head = self.combine(self.head, *heads)
        self.ignored(self.family_forge(), "the combined tree does not start from main")

    def test_a_family_pass_never_hides_a_failed_gate_of_its_own(self):
        forge = self.family_forge(gate={"status": "failure"})
        forge.member_statuses.append({"id": 40, "context": GATE, "status": "failure", "creator": None})
        self.assertIn("is failure", self.refused(forge))


class PushCheckCase(unittest.TestCase):
    """The job that runs on every push to main."""

    TEST = {"tests/test_thing.py": "def test_the_thing_stops():\n    assert True\n"}
    LINE = "Regression-Test: tests/test_thing.py::test_the_thing_stops"

    def setUp(self):
        self.repo = Repo(self)
        self.before = self.repo.main

    def merge(self, number: int, title: str, branch: str, files: dict[str, str], message: str = "") -> str:
        self.repo.branch(branch, title, files)
        subject = f"Merge pull request '{title}' (#{number}) from {branch} into main"
        self.repo.git("merge", "-q", "--no-ff", branch, "-m", subject + ("\n\n" + message if message else ""))
        return self.repo.git("rev-parse", "HEAD")

    def errors(self, pulls: dict | None = None) -> list[str]:
        """Offline when `pulls` is None; otherwise the forge's answer per number."""

        if pulls is None:
            return landing.audit_push(self.repo.root, self.before, "HEAD", None)

        def pull_of(number: int):
            answer = pulls.get(number)
            if isinstance(answer, Exception):
                raise answer
            return answer

        return landing.audit_push(self.repo.root, self.before, "HEAD", pull_of)

    def test_a_landing_carrying_its_lines_passes(self):
        sha = self.merge(7, "fix(thing): stop the thing", "b", self.TEST, f"Words.\n\n{self.LINE}\n\nReviewed-on: u")
        self.assertEqual(self.errors({7: {"merge_commit_sha": sha, "body": f"Words.\n\n{self.LINE}\n"}}), [])
        self.assertEqual(self.errors(None), [])

    def test_a_corrective_landing_with_the_title_alone_fails_naming_the_pull_request(self):
        sha = self.merge(7, "fix(thing): stop the thing", "b", self.TEST)
        online = {7: {"merge_commit_sha": sha, "body": f"Words.\n\n{self.LINE}\n"}}
        for pulls in (None, online):
            with self.subTest(pulls=pulls):
                errors = self.errors(pulls)
                self.assertTrue(errors)
                self.assertTrue(all(error.startswith(f"#7 landed as {sha[:9]}") for error in errors), errors)
        self.assertIn(self.LINE, "\n".join(self.errors(online)))

    def test_a_feature_landing_that_dropped_its_description_lines_fails(self):
        sha = self.merge(9, "feat(thing): more thing", "b", self.TEST)
        self.assertEqual(self.errors(None), [])
        errors = self.errors({9: {"merge_commit_sha": sha, "body": f"{self.LINE}\n"}})
        self.assertEqual(len(errors), 1)
        self.assertIn("#9 landed", errors[0])
        self.assertIn("without 1 of the Regression-Test lines", errors[0])

    def test_a_feature_landing_bringing_a_corrective_commit_needs_a_line(self):
        self.repo.branch("b", "fix(thing): stop the thing", self.TEST)
        self.repo.git("merge", "-q", "--no-ff", "b", "-m", "Merge pull request 'feat(thing): more' (#9) from b into main")
        errors = self.errors(None)
        self.assertEqual(len(errors), 1)
        self.assertIn("brings in 1 corrective commit: fix(thing): stop the thing", errors[0])

    def test_a_carried_line_must_resolve_in_the_landing_tree(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST,
                   "Regression-Test: tests/test_thing.py::test_something_else")
        errors = self.errors(None)
        self.assertEqual(len(errors), 1)
        self.assertIn("does not define", errors[0])

    def test_every_landing_in_the_push_is_judged_and_other_commits_are_not(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST, self.LINE)
        self.repo.write("notes.md", "n\n")
        self.repo.commit("fix(notes): pushed directly, not a landing")
        self.merge(8, "perf(thing): faster", "c", {"c.txt": "c\n"})
        errors = self.errors(None)
        self.assertEqual(len(errors), 1)
        self.assertIn("#8 landed", errors[0])

    def test_an_unreadable_forge_fails_a_corrective_landing_and_not_a_plain_one(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST, self.LINE)
        self.merge(8, "docs: words", "c", {"c.txt": "c\n"})
        errors = self.errors({7: landing.Unreadable("HTTP 502"), 8: landing.Unreadable("HTTP 502")})
        self.assertEqual(len(errors), 1)
        self.assertIn("#7 landed", errors[0])
        self.assertIn("could not be read from the forge (HTTP 502)", errors[0])

    def test_a_subject_that_only_cites_a_number_is_not_compared_with_that_pull_request(self):
        self.repo.write("notes.md", "n\n")
        self.repo.commit("docs: explain the thing (#12)")
        cited = {"merge_commit_sha": "e" * 40, "body": f"{self.LINE}\n"}
        for pulls in ({12: None}, {12: cited}, None):
            with self.subTest(pulls=pulls):
                self.assertEqual(self.errors(pulls), [])

    def test_a_landing_an_errata_row_records_is_not_reported_again(self):
        sha = self.merge(7, "fix(thing): stop the thing", "b", self.TEST)
        self.repo.write("validation/merge-errata.toml",
                        f'version = 1\nenforce_after = "{self.before}"\n\n[[errata]]\ncommit = "{sha}"\n'
                        f'reason = "recorded"\n')
        self.assertEqual(self.errors(None), [])

    def test_an_unknown_before_judges_the_pushed_commit_alone(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST)
        for before in ("", "0" * 40, "1" * 40):
            with self.subTest(before=before):
                self.assertEqual(len(landing.audit_push(self.repo.root, before, "HEAD", None)), 1)

    def run_check(self, *argv: str, env: dict | None = None) -> tuple[int, str, str]:
        clean = {"GITHUB_API_URL": "", "GITHUB_REPOSITORY": "", "GITHUB_TOKEN": "",
                 "LANDING_BEFORE": "", "LANDING_SHA": "", **(env or {})}
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict("os.environ", clean), contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = landing.main_check(["--root", str(self.repo.root), *argv])
        return code, out.getvalue(), err.getvalue()

    def test_the_command_fails_loudly_and_passes_quietly(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST)
        code, out, err = self.run_check("--offline", "--before", self.before)
        self.assertEqual(code, 1)
        self.assertIn("::error::#7 landed as", out)
        self.assertIn("LANDING WITHOUT ITS REGRESSION-TEST LINES", err)
        self.assertIn("scripts/land", err)
        code, out, _err = self.run_check("--offline", "--before", "HEAD")
        self.assertEqual(code, 0)
        self.assertIn("landing check ok", out)

    def test_the_command_without_a_forge_is_an_error_not_a_pass(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST, self.LINE)
        code, _out, err = self.run_check("--before", self.before)
        self.assertEqual(code, 2)
        self.assertIn("no forge API in this environment", err)

    def test_the_command_fails_closed_when_the_forge_does_not_answer(self):
        self.merge(7, "fix(thing): stop the thing", "b", self.TEST, self.LINE)
        env = {"GITHUB_API_URL": "https://forge.example/api/v1", "GITHUB_REPOSITORY": "owner/repo"}
        with mock.patch.object(landing.Forge, "pull", side_effect=landing.ForgeError(502, "bad gateway")):
            code, out, _err = self.run_check("--before", self.before, env=env)
        self.assertEqual(code, 1)
        self.assertIn("could not be read from the forge (HTTP 502)", out)
        with mock.patch.object(landing.Forge, "pull", side_effect=landing.ForgeError(404, "not found")):
            code, _out, _err = self.run_check("--before", self.before, env=env)
        self.assertEqual(code, 0)


BOOKKEEPING_CATALOG = """version = 1

[settings]
profiles = ["commit"]
always_checks = ["baseline"]

[[checks]]
id = "baseline"
title = "Baseline"
command = "true"
profiles = ["commit"]

[[points]]
id = "app"
title = "Application"
contract = "The app works."
paths = ["clients/**", "tests/**", "validation/**", "README.md"]
checks = ["baseline"]
"""


class LandBookkeepingCase(unittest.TestCase):
    """scripts/land audits the corrective history of the exact landing commit.

    #2249 and #2250 each added an anchor row for #2239's client fix, each in
    a tests/client-fixes.d/ fragment of its own and each right against the
    main it was written on; both landed through scripts/land, which then
    judged only `Regression-Test:` lines, and main carried the duplicate.
    """

    def setUp(self):
        self.repo = Repo(self)
        self.repo.write("validation/points.toml", BOOKKEEPING_CATALOG)
        self.repo.write("clients/app.swift", "func basePolicy() {}\n")
        self.repo.write("tests/client.swift", "func testBasePolicy() {}\n")
        boundary = self.repo.commit("chore: seed the client")
        self.repo.write("tests/client-fixes.toml", f'version = 1\nenforce_after = "{boundary}"\n')
        self.repo.commit("chore: enforce client anchor rows")
        self.repo.write("clients/app.swift", "func basePolicy() {}\nfunc mainPolicy() {}\n")
        self.repo.write("tests/client.swift", "func testBasePolicy() {}\nfunc testMainPolicy() {}\n")
        self.fix = self.repo.commit("fix(client): restore the main policy")
        self.repo.main = self.fix

    def repair(self, number: int, name: str) -> tuple[FakeForge, str]:
        row = (f'[[fixes]]\nid = "{name}"\ncommits = ["{self.fix[:12]}"]\n'
               'source = "clients/app.swift"\nsource_anchor = "mainPolicy"\n'
               'test = "tests/client.swift"\ntest_anchor = "testMainPolicy"\n')
        head = self.repo.branch(name, "chore: anchor the main policy fix",
                                {f"tests/client-fixes.d/{name}.toml": row})
        state = pull(number, "chore: anchor the main policy fix", head, "Changelog: none\n", branch=name)
        return FakeForge(self.repo, state), head

    def land(self, forge: FakeForge, head: str):
        return landing.land(forge, forge.state["number"], head, self.repo.root,
                            fetch=self.repo.fetch(head), fetch_commit=lambda _sha: None,
                            sleep=lambda _seconds: None, say=lambda _line: None)

    def test_the_second_of_two_parallel_anchor_repairs_is_refused_at_landing(self):
        first, first_head = self.repair(8, "repair-a")
        second, second_head = self.repair(9, "repair-b")
        self.assertTrue(self.land(first, first_head))
        with self.assertRaises(landing.LandRefused) as refused:
            self.land(second, second_head)
        self.assertIn("bookkeeping errors", str(refused.exception))
        self.assertIn(f"client fix commit {self.fix[:12]} is anchored more than once", str(refused.exception))
        self.assertEqual(second.merges, [], "a refused pull request must never reach the merge API")

    def test_an_error_main_already_has_does_not_refuse_a_landing(self):
        # main's fix has no anchor row; an unrelated pull request still lands.
        head = self.repo.branch("docs", "docs: describe the client", {"README.md": "the client\n"})
        tree = self.repo.git("merge-tree", "--write-tree", self.repo.main, head).split("\n", 1)[0]
        own, inherited = landing.bookkeeping(
            self.repo.root, self.repo.main, head, tree,
            "Merge pull request 'docs: describe the client' (#10) from docs into main", "")
        self.assertEqual(own, ())
        self.assertTrue(any(self.fix[:8] in error and "anchor row" in error for error in inherited), inherited)
        forge = FakeForge(self.repo, pull(10, "docs: describe the client", head, "Changelog: none\n",
                                          branch="docs"))
        self.assertTrue(self.land(forge, head))


class PartialCloneCase(unittest.TestCase):
    """A partial clone downloads file contents while the landing reads them."""

    def setUp(self):
        self.repo = Repo(self)
        self.path = "promised.txt"
        self.repo.write(self.path, "held back by the forge\n")
        self.head = self.repo.commit("chore: a file this clone lacks")
        self.repo.git("config", "uploadpack.allowFilter", "true")
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.clone = Path(directory.name) / "clone"
        self.repo.git("clone", "-q", "--no-checkout", "--filter=blob:none",
                      self.repo.root.as_uri(), str(self.clone))

    def server(self) -> tuple[str, list]:
        """A forge that turns every git request away, and the credentials each one brought."""

        seen = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                seen.append(self.headers.get_all("Authorization"))
                self.send_response(404)
                self.end_headers()

            def log_message(self, *_args):
                pass

        httpd = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        self.addCleanup(httpd.server_close)
        self.addCleanup(httpd.shutdown)
        return f"http://127.0.0.1:{httpd.server_address[1]}", seen

    def promise(self, url: str) -> None:
        self.repo.git("-C", str(self.clone), "remote", "set-url", "origin", f"{url}/owner/repo.git")

    def run_land(self, forge_url: str) -> tuple[int, str]:
        """main_land, with a landing that only reads the file this clone lacks."""

        def read(*_args, **_kwargs):
            reader = history._CatFile(self.clone)
            try:
                # As the audit does: a first unreadable file, then one more try.
                with contextlib.suppress(history.HistoryError):
                    reader.read(f"{self.head}:{self.path}")
                reader.read(f"{self.head}:{self.path}")
            finally:
                reader.close()

        err = io.StringIO()
        with (mock.patch.dict("os.environ", {"FORGEJO_TOKEN": "sekrit-token", "GIT_CONFIG_COUNT": "1",
                                             "GIT_CONFIG_KEY_0": "land.kept", "GIT_CONFIG_VALUE_0": "yes"}),
              mock.patch.object(landing, "land", read), contextlib.redirect_stderr(err)):
            before = dict(os.environ)
            code = landing.main_land(["7", "--head", self.head, "--forge-url", forge_url,
                                      "--repo", "owner/repo", "--root", str(self.clone)])
            self.assertEqual(dict(os.environ), before, "the token must not outlive the landing")
        self.assertNotIn("sekrit-token", err.getvalue())
        return code, err.getvalue()

    def test_a_file_git_downloads_on_demand_is_asked_for_with_the_landing_token(self):
        url, seen = self.server()
        self.promise(url)
        self.run_land(url)
        self.assertTrue(seen, "the read never reached the forge")
        self.assertEqual(seen[0], ["token sekrit-token"])

    def test_another_host_never_sees_the_landing_token(self):
        url, _ = self.server()
        elsewhere, seen = self.server()
        self.promise(elsewhere)
        self.run_land(url)
        self.assertTrue(seen, "the read never reached the other host")
        self.assertEqual([sent for sent in seen if sent], [])

    def test_a_failed_download_is_reported_with_what_git_said(self):
        url, _ = self.server()
        self.promise(url)
        code, err = self.run_land(url)
        self.assertEqual(code, 2)
        self.assertIn(self.path, err)
        self.assertIn("from promisor remote", err)

    def test_closing_a_reader_whose_git_died_does_not_raise(self):
        reader = history._CatFile(self.repo.root)
        self.assertEqual(reader.read(f"{self.head}:README.md"), "base\n")
        process = reader._process
        process.kill()
        process.wait()
        process.stdin.write(b"left unsent")
        reader.close()
        self.assertTrue(process.stdin.closed and process.stdout.closed)
        self.assertIsNone(reader._process)

    def test_the_token_joins_the_git_settings_already_in_the_environment(self):
        forge = landing.Forge("http://forge.example", "owner/repo", "sekrit-token")
        with mock.patch.dict("os.environ", {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "land.kept",
                                            "GIT_CONFIG_VALUE_0": "yes"}):
            with forge.signed_in_git():
                # A fetch inside the landing adds the header again; one must be sent.
                env = forge._git_env()

        def git_config(*args):
            return subprocess.run(("git", "config", *args), cwd=self.repo.root, env=env, text=True,
                                  capture_output=True, check=False).stdout.splitlines()
        self.assertEqual(git_config("--get", "land.kept"), ["yes"])
        self.assertEqual(git_config("--get-all", "http.http://forge.example/.extraheader")[-2:],
                         ["", "Authorization: token sekrit-token"])


class WiringCase(unittest.TestCase):
    def test_main_runs_the_full_history_audit_on_every_push_and_says_what_is_new(self):
        workflow = (ROOT / ".forgejo/workflows/landing-check.yml").read_text(encoding="utf-8")
        step = workflow.split("- name: Main's corrective history audits clean", 1)[1].split("- name:", 1)[0]
        self.assertIn("if: always()", step)
        self.assertIn('python3 -m validation.history --push-before "$LANDING_BEFORE" '
                      '--candidate "$LANDING_SHA"', step)

    def test_the_push_to_main_workflow_runs_the_landing_check_over_the_whole_push(self):
        workflow = (ROOT / ".forgejo/workflows/landing-check.yml").read_text(encoding="utf-8")
        self.assertRegex(workflow, r"(?m)^on:\n  push:\n    branches: \[main\]\n")
        self.assertIn("fetch-depth: 0", workflow)
        self.assertIn("GITHUB_TOKEN: ${{ github.token }}", workflow)
        self.assertIn("LANDING_BEFORE: ${{ github.event.before }}", workflow)
        self.assertIn("LANDING_SHA: ${{ github.sha }}", workflow)
        self.assertIn("python3 -m validation.landing check", workflow)
        self.assertNotIn("--offline", workflow)

    def test_scripts_land_is_the_documented_landing_path(self):
        script = ROOT / "scripts/land"
        self.assertTrue(script.stat().st_mode & 0o111, "scripts/land must be executable")
        self.assertIn("main_land", script.read_text(encoding="utf-8"))
        for doc in ("AGENTS.md", "docs/ci/REQUESTED-LANE.md"):
            text = " ".join((ROOT / doc).read_text(encoding="utf-8").split())
            self.assertTrue("scripts/land <pr> --head <sha>" in text, doc)
            self.assertTrue("never the raw merge API" in text, doc)
        agents = (ROOT / "AGENTS.md").read_text(encoding="utf-8")
        self.assertTrue("full 40-character" in " ".join(agents.split()))
        self.assertTrue("exits 3" in " ".join(agents.split()))
        self.assertFalse([line for line in agents.splitlines() if "scripts/land" in line and len(line) > 100])


if __name__ == "__main__":
    unittest.main()
