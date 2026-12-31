"""Land one pull request on `main` through the Forgejo API, and audit a landing.

`make history-check` reads a corrective pull request's `Regression-Test:`
lines from the landing commit's message (docs/VALIDATION.md, "The boundary,
and what replaces a fragment past it"). The raw
API does not: `POST …/pulls/<N>/merge` without `MergeMessageField` lands the
title alone, and a landing commit cannot be amended, so every such merge
costs a permanent row in `validation/merge-errata.toml` (#1596 and #1599 on
2026-11-14, eleven more on 2026-11-15).

Two entry points share one definition of a landing message:

* `scripts/land <pr> --head <sha>` is the landing path for every merge into
  `main` (docs/ci/REQUESTED-LANE.md). It refuses a pull request that is not ready, whose head has
  not passed the lane's promotion gate, or whose merge tree it cannot build;
  resolves every line in the tree the merge will produce; merges with the
  message the retired merge train used; then reads the landed commit back.
  It never asks the head to contain current `main`: the gate qualifies the head,
  a clean merge of it lands, and a moved `main` is only reported, never a reason
  to re-merge or rerun (AGENTS.md "Landing on main"). Only `--source-gate-run`,
  an ordinary pull request's exact-tree proof, binds the current `main`.
  `--qualification-run`, which an `effort/` or `integration/*-into-main`
  promotion must name (its `ci.yml` `effort-qualification-<pr>` receipt,
  `validation.effort_qualification_landing`), binds the head and a qualified
  base that current `main` contains; a later `main` needs no new run.
* `python3 -m validation.landing check` runs on every push to `main`
  (`.forgejo/workflows/landing-check.yml`) and fails, naming the pull request,
  when a landing lacks the lines its description carries. It is the same
  question `make history-check` asks in `ci.yml`, asked when the landing
  happens instead of at the next manual dispatch.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
from typing import Callable, Iterator
import urllib.error
import urllib.parse
import urllib.request

from validation import changelog_field
from validation.history import (
    CORRECTIVE_RE,
    REGRESSION_TRAILER,
    HistoryError,
    _excuse,
    _git,
    _git_env,
    audit_history,
    git_tree_reader,
    landing_commit_title,
    load_merge_ledger,
    parse_regression_fields,
    resolve_regression_test,
)
from validation.regression_field import corrective_subjects, landing_lines
from validation.runner import REPO_ROOT


TARGET = "main"
# Forgejo's own work-in-progress prefixes; either keeps a pull request a draft.
DRAFT_RE = re.compile(r"^\s*(?:wip:|\[wip\])", re.IGNORECASE)
# Forgejo answers 405 with this text while it is still computing whether the
# pull request merges cleanly.
RETRY_LATER = re.compile(r"try again later", re.IGNORECASE)
FULL_SHA_RE = re.compile(r"[0-9a-f]{40}")
MERGE_RETRIES = 12
MERGE_WAIT = 5.0
READBACK_RETRIES = 5
READBACK_WAIT = 2.0
# Green: the fast lane's `promotion_gate` job itself succeeded on this head.
# It runs only on a requested lane run (the `lane` label); a run that skipped
# the gate (a cheap push run, a draft, a paperwork-only run) reports an
# overall success and is not green.
GATE_CONTEXT = "main fast lane / Main promotion gate"
UNTESTED_TRAILER = "Landed-Untested"
# A batch pass (docs/ci/REQUESTED-LANE.md, "Batches"): ci-fleet ran the lane
# once on a `lane-batch/` pull request merging several heads and posted this
# status on each member head. It is a pass only once `verify_batch` has traced
# it to that run; until then it is ignored, neither a pass nor a failure.
BATCH_CONTEXT = GATE_CONTEXT + " (batch)"
LANE_BOT = "ci-fleet-lane"
# Forgejo's own Actions user. It is not an account, so the statuses API shows
# `creator: null` for what the workflow engine posts and an account otherwise.
ACTIONS_USER_ID = -2
LANE_WORKFLOW = "main-fast-lane.yml"
GATE_JOB = "Main promotion gate"
BATCH_BRANCH = "lane-batch/"
BATCH_RE = re.compile(
    r"ci-fleet batch (?P<batch>b-[A-Za-z0-9][A-Za-z0-9._-]{0,63}): run (?P<run>[1-9][0-9]{0,18}) "
    r"of #(?P<pull>[1-9][0-9]{0,9}) at (?P<head>[0-9a-f]{40}) green"
    r"(?: · with(?: #[1-9][0-9]{0,9})+)?(?: · interaction)?"
)

# A family pass (same document, "Job families"): the head's own lane run is green
# but for its Apple job, which ci-fleet ran once on a combined tree. The name
# must not start with GATE_CONTEXT: copies of this script from before it would
# read any such status as the gate itself, unverified.
FAMILY_CONTEXT = "main fast lane / Apple family (batch)"
FAMILY_LABEL = "lane-apple"
FAMILY_GATE_JOB = "Lane family gate"
FAMILY_JOB = "Apple compile and native TV navigation"
FAMILY_RE = re.compile(
    r"ci-fleet apple batch (?P<batch>b-[A-Za-z0-9][A-Za-z0-9._-]{0,63}): run (?P<run>[1-9][0-9]{0,18}) "
    r"of #(?P<pull>[1-9][0-9]{0,9}) at (?P<head>[0-9a-f]{40}) green · own run (?P<own>[1-9][0-9]{0,18})"
)
# Jobs every requested run runs, so skipped is not an answer for them. Any other
# job is skipped only by its own `if`; cancelling a run writes `cancelled`.
FAMILY_REQUIRED = ("paperwork", "fast-lane validation scope", "structural gate",
                   "fast policy and contract preflight", "Rust unit tests", "Rust unit verdict")
# The lane's own code. A head that changes it is judged by its own rules, so it
# never lands on a family pass (ci-fleet's cifleet/lane_family.py leaves it out).
LANE_CODE = (".forgejo", ".github", "validation", "scripts/land", "scripts/paperwork")


class LandRefused(Exception):
    """Nothing was merged, and the reason is the pull request's to fix."""


class LandConflict(LandRefused):
    """Nothing was merged: the pull request does not merge cleanly into main."""


class LandedWrong(Exception):
    """The merge happened and the landing commit is not what was asked for."""


class ForgeError(Exception):
    def __init__(self, status: int, body: str):
        super().__init__(f"HTTP {status}")
        self.status = status
        self.body = body


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """urllib re-sends request headers to wherever a redirect points.

    The Authorization header must reach the configured forge and nothing
    else, so a redirect is an error (it surfaces as the 3xx HTTPError).
    """

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


_OPENER = urllib.request.build_opener(_NoRedirect)


class Forge:
    """The Forgejo calls a landing needs, for one repository."""

    def __init__(self, url: str, repo: str, token: str | None, opener: Callable = _OPENER.open):
        self.url = url.rstrip("/")
        self.repo = repo
        self._token = token
        self._open = opener

    def _call(self, method: str, path: str, payload: dict | None = None) -> object:
        headers = {"Accept": "application/json"}
        if self._token:
            headers["Authorization"] = f"token {self._token}"
        data = None
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(
            f"{self.url}/api/v1/repos/{self.repo}{path}", data=data, headers=headers, method=method
        )
        try:
            with self._open(request, timeout=30) as response:
                raw = response.read()
        except urllib.error.HTTPError as error:
            raise ForgeError(error.code, error.read().decode("utf-8", "replace")) from None
        return json.loads(raw) if raw.strip() else None

    def pull(self, number: int) -> dict:
        return self._call("GET", f"/pulls/{number}")

    def statuses(self, sha: str) -> list[dict]:
        """Every commit status reported for `sha`, newest first.

        The full list, not the combined `/status` view: that keeps only the
        newest status per context, so a later run on the same head (a cheap
        push-event run, a label tidy-up) posting a skipped gate would hide the
        requested run's green one, which `gate_state` accepts.
        """

        statuses: list[dict] = []
        for page in range(1, 21):
            rows = self._call("GET", f"/commits/{sha}/statuses?page={page}&limit=50") or []
            statuses.extend(rows)
            if len(rows) < 50:
                break
        return statuses

    def _api(self):
        from validation import python_unit_receipts as receipts
        return receipts.API(self.url + "/api/v1", self.repo, self._token)

    def run(self, run_id: int) -> dict:
        return self._api().get(f"/actions/runs/{run_id}")

    def lane_runs(self, head: str) -> list[dict]:
        """Every run of the fast lane on `head`.

        Not filtered by event: `event=pull_request` leaves out the runs a label
        started, although each of those reads back as a `pull_request` run.
        """

        return self._api().pages("/actions/runs", {"workflow_id": LANE_WORKFLOW, "head_sha": head},
                                 field="workflow_runs")

    def run_jobs(self, run_id: int) -> list[dict]:
        return self._api().pages(f"/actions/runs/{run_id}/jobs")

    def source_gate(self, number, head, main, root, run_id):
        from validation import source_gate_landing
        from validation import python_unit_receipts as receipts
        api = receipts.API(self.url + '/api/v1', self.repo, self._token)
        try:
            return source_gate_landing.verify(api, number, head, main, root, run_id)
        except receipts.ReceiptError as error:
            raise LandRefused('Manual ci source gate refused: ' + str(error)) from error

    def effort_qualification(self, number, head, main, root, run_id):
        from validation import effort_qualification_landing
        from validation import python_unit_receipts as receipts
        api = receipts.API(self.url + '/api/v1', self.repo, self._token)
        from validation.qualification import QualificationError
        try:
            return effort_qualification_landing.verify(api, number, head, main, root, run_id)
        except (receipts.ReceiptError, QualificationError, subprocess.CalledProcessError) as error:
            raise LandRefused('Effort qualification receipt refused: ' + str(error)) from error
        except (KeyError, TypeError, ValueError) as error:
            # Fail closed with a refusal, not a traceback: the forge's answer lacks what the proof needs.
            raise LandRefused(f'Effort qualification receipt refused: the forge answer is not the '
                              f'expected shape ({type(error).__name__}: {error})') from error

    def merge(self, number: int, head: str, title: str, message: str) -> None:
        self._call("POST", f"/pulls/{number}/merge", {
            "Do": "merge",
            "MergeTitleField": title,
            "MergeMessageField": message,
            "head_commit_id": head,
            "delete_branch_after_merge": True,
        })

    def commit_message(self, sha: str) -> str:
        return self._call("GET", f"/git/commits/{sha}")["commit"]["message"]

    def _git_env(self) -> dict:
        """The token travels in the environment, never in an argument list or a
        stored remote URL, goes to this forge only, and is not sent after a
        redirect. Settings already in GIT_CONFIG_* stay."""

        env = os.environ.copy()
        settings = [("http.followRedirects", "false")]
        if self._token:
            header = f"http.{self.url}/.extraHeader"
            # The empty value drops headers set earlier, so exactly one is sent.
            settings += [(header, ""), (header, f"Authorization: token {self._token}")]
        try:
            count = max(0, int(env.get("GIT_CONFIG_COUNT") or 0))
        except ValueError:
            count = 0
        for index, (key, value) in enumerate(settings, count):
            env[f"GIT_CONFIG_KEY_{index}"], env[f"GIT_CONFIG_VALUE_{index}"] = key, value
        env.update({"GIT_TERMINAL_PROMPT": "0", "GIT_CONFIG_COUNT": str(count + len(settings))})
        return env

    @contextlib.contextmanager
    def signed_in_git(self) -> Iterator[None]:
        """Sign in every Git command this process starts, until the block ends.

        In a partial clone, any command that reads a file may first download
        it from the forge, so signing in only the fetches is not enough.
        """

        before = os.environ.copy()
        os.environ.update(self._git_env())
        try:
            yield
        finally:
            for name in set(os.environ) - set(before):
                del os.environ[name]
            os.environ.update(before)

    def fetch(self, root: Path, number: int) -> tuple[str, str]:
        """Bring main and the pull request's head into `root`; their SHAs."""

        env = self._git_env()
        fetched = subprocess.run(
            ["git", "-C", str(root), "fetch", "--quiet", "--no-tags", f"{self.url}/{self.repo}.git",
             f"+refs/heads/{TARGET}:refs/land/{TARGET}",
             f"+refs/pull/{number}/head:refs/land/pull-{number}"],
            env=env, capture_output=True, text=True, check=False,
        )
        if fetched.returncode != 0:
            raise HistoryError(f"cannot fetch {TARGET} and pull request #{number} from the forge "
                               f"(git fetch exit {fetched.returncode})")
        return (
            _git(root, "rev-parse", f"refs/land/{TARGET}").strip(),
            _git(root, "rev-parse", f"refs/land/pull-{number}").strip(),
        )

    def fetch_commit(self, root: Path, sha: str) -> None:
        """Make main's current history, which holds the landing `sha`, readable in `root`."""

        env = self._git_env()
        subprocess.run(
            ["git", "-C", str(root), "fetch", "--quiet", "--no-tags", f"{self.url}/{self.repo}.git",
             f"+refs/heads/{TARGET}:refs/land/{TARGET}"],
            env=env, capture_output=True, text=True, check=False,
        )
        _git(root, "rev-parse", "--verify", f"{sha}^{{commit}}")

    def fetch_pull(self, root: Path, number: int) -> str:
        """Bring pull request `number`'s head (open or closed) into `root`; its SHA."""

        fetched = subprocess.run(
            ["git", "-C", str(root), "fetch", "--quiet", "--no-tags", f"{self.url}/{self.repo}.git",
             f"+refs/pull/{number}/head:refs/land/batch-{number}"],
            env=self._git_env(), capture_output=True, text=True, check=False,
        )
        if fetched.returncode != 0:
            raise HistoryError(f"cannot fetch pull request #{number} from the forge "
                               f"(git fetch exit {fetched.returncode})")
        return _git(root, "rev-parse", f"refs/land/batch-{number}").strip()


# -- the merge tree ------------------------------------------------------------------


def _git_version(root: Path) -> tuple[int, int]:
    found = re.search(r"(\d+)\.(\d+)", _git(root, "version"))
    return (int(found.group(1)), int(found.group(2))) if found else (0, 0)


def classic_merge_tree(root: Path, main: str, head: str) -> str | None:
    """The merge's tree from a three-way index merge, for a Git older than 2.38.

    `read-tree -m` and `git-merge-one-file` in a throwaway index and work
    tree: the checkout is not touched. It knows one merge base and no renames,
    so None means "this could not build it", not "it conflicts".
    """

    bases = _git(root, "merge-base", "--all", main, head).split()
    if len(bases) != 1:
        return None
    git_dir = _git(root, "rev-parse", "--absolute-git-dir").strip()
    with tempfile.TemporaryDirectory() as scratch:
        work = Path(scratch) / "work"
        work.mkdir()
        env = {**os.environ, "GIT_DIR": git_dir, "GIT_WORK_TREE": str(work),
               "GIT_INDEX_FILE": str(Path(scratch) / "index")}
        for command in (
            ("read-tree", "-i", "-m", "--aggressive", bases[0], main, head),
            ("merge-index", "-o", "-q", "git-merge-one-file", "-a"),
            ("write-tree",),
        ):
            done = subprocess.run(("git", *command), cwd=work, env=env, capture_output=True,
                                  text=True, check=False)
            if done.returncode != 0:
                return None
        tree = done.stdout.strip()
    return tree if FULL_SHA_RE.fullmatch(tree) else None


def merge_tree(root: Path, main: str, head: str) -> tuple[str | None, bool]:
    """(the tree merging `head` into `main` produces, whether None proves a conflict)."""

    if _git_version(root) >= (2, 38):
        try:
            tree = _git(root, "merge-tree", "--write-tree", main, head).split("\n", 1)[0].strip()
        except HistoryError:
            return None, True
        return (tree if FULL_SHA_RE.fullmatch(tree) else None), True
    return classic_merge_tree(root, main, head), False


def main_moved_note(root: Path, number: int, main: str, head: str) -> str | None:
    """What to tell a session landing a head that `main` has moved past; None when it has not.

    The gate qualifies the head, and a clean merge of it lands as it is: a moved
    `main` is no reason to merge it in or to run the lane again, only to read what it
    changed against the pull request (AGENTS.md, "Landing on main"). Saying so here,
    where every landing passes, is what stops the habit of re-merging green pull
    requests. It says nothing about whether the gate passed; `require_green` does.
    """

    try:
        behind = int(_git(root, "rev-list", "--count", f"{head}..{main}").strip() or 0)
    except (HistoryError, ValueError):
        return None
    if behind == 0:
        return None
    return (f"{TARGET} {main[:9]} is {behind} commit{'s' if behind != 1 else ''} past #{number}'s base "
            f"and merges cleanly with {head[:9]}; main moving needs no re-merge and no new lane. Read "
            f"`git log {head[:9]}..{main[:9]}` against this pull request: merge only for a real interaction "
            f"(AGENTS.md \"Landing on main\")")


# -- the message ---------------------------------------------------------------------


def landing_message(pull: dict, untested: str | None = None) -> tuple[str, str]:
    """The subject and message a landing of `pull` carries.

    The retired merge train's form (`cifleet/train.py` `_merge_message`,
    ci-fleet 472831c): Forgejo's own subject, then the whole description and a
    `Reviewed-on:` line, which is also what `MERGE_TEMPLATE.md` prefills the
    web form with. The description is where the `Regression-Test:` lines are,
    so every landing on `main` reads the same.
    `untested` adds the reason a head was landed without a green gate.
    """

    title = str(pull.get("title") or "")
    branch = str((pull.get("head") or {}).get("ref") or "")
    subject = f"Merge pull request '{title}' (#{pull.get('number')}) from {branch} into {TARGET}"
    message = str(pull.get("body") or "").strip()
    if pull.get("html_url"):
        message = (message + "\n\n" if message else "") + f"Reviewed-on: {pull['html_url']}"
    if untested:
        message = (message + "\n" if message else "") + f"{UNTESTED_TRAILER}: {untested}"
    return subject, message


def missing_trailers(message: str, trailers: tuple[str, ...]) -> tuple[str, ...]:
    carried = {line.strip() for line in message.splitlines()}
    return tuple(line for line in trailers if line not in carried)


# -- the gate ------------------------------------------------------------------------


def posted_by_actions(status: dict) -> bool:
    """Whether the workflow engine or a job's own token posted this status, and not an account.

    The two look the same, and any pushed workflow has such a token, so this
    alone proves nothing: `gate_state` also asks for the run.
    """

    if "creator" not in status:
        return False
    creator = status["creator"]
    return creator is None or (isinstance(creator, dict) and creator.get("id") == ACTIONS_USER_ID)


def reported_gate(statuses: list[dict]) -> tuple[str, str]:
    """(state, where to look) of the promotion gate as a commit's statuses tell it; see `gate_state`.

    "missing" when the lane never reported the gate for this commit.
    Any `success` on this exact head is the answer: one complete green
    requested run is the receipt, and a later cheap or label-event run on
    the same head posts a newer `skipped` gate that must not hide it.
    Otherwise the latest status says where the gate stands. A batch status
    (BATCH_CONTEXT) is not read here: `batch_pass` decides it. Nor is one an
    account posted under the gate's name: only the lane's own run reports it.
    """

    gates = [
        status for status in statuses
        if posted_by_actions(status) and str(status.get("context") or "") != BATCH_CONTEXT
        and (str(status.get("context") or "") == GATE_CONTEXT
             or str(status.get("context") or "").startswith(GATE_CONTEXT + " ("))
    ]
    if not gates:
        return "missing", ""
    passed = [status for status in gates if str(status.get("status") or status.get("state") or "") == "success"]
    if passed:
        gates = passed
    latest = max(gates, key=lambda status: (str(status.get("updated_at") or ""), status.get("id") or 0))
    return str(latest.get("status") or latest.get("state") or "missing"), str(latest.get("target_url") or "")


def gate_state(forge, number: int, head: str, statuses: list[dict]) -> tuple[str, str]:
    """`reported_gate`, whose `success` counts only with the lane run of #`number` that made it.

    Without that run the state is "unverified", and the second value says why.
    """

    state, where = reported_gate(statuses)
    if state != "success":
        return state, where
    why = _missing_gate_run(forge, number, head)
    return ("unverified", why) if why else (state, where)


def _missing_gate_run(forge, number: int, head: str) -> str | None:
    """Why no requested lane run of #`number` on `head` has a green promotion gate; None when one has.

    The runs are looked up by head. A status's `target_url` is whatever its
    poster wrote, and the number in it is not the API's run id.
    """

    from validation.lane_request import requested
    from validation.main_preflight_adoption import terminal_status
    from validation.python_unit_receipts import NOT_ADOPTED

    def need(condition, why: str) -> None:
        if not condition:
            raise BatchUnverified(why)

    try:
        runs = sorted(forge.lane_runs(head), key=lambda run: run["id"], reverse=True)
    except (ForgeError, *NOT_ADOPTED) as error:
        return f"the forge could not list the lane runs of {head}: {error}"
    reasons = []
    for run in runs:
        run_id = run["id"]
        try:
            event = _lane_event(run, run_id, "head", head, need)
            need(event.get("number") == number and (event.get("pull_request") or {}).get("number") == number,
                 f"run {run_id} is not a run of #{number}")
            need(requested(event), f"run {run_id} is not a requested lane")
            gates = [job for job in forge.run_jobs(run_id) if job.get("name") == GATE_JOB]
            need(len(gates) == 1, f"run {run_id} has {len(gates)} '{GATE_JOB}' jobs, not one")
            need(gates[0].get("run_id") == run_id and terminal_status(gates[0]) == "success",
                 f"run {run_id}'s '{GATE_JOB}' job is {terminal_status(gates[0])!r}")
            return None
        except BatchUnverified as why:
            reasons.append(str(why))
        except (ForgeError, *NOT_ADOPTED) as error:
            reasons.append(f"run {run_id} could not be read ({error})")
    return "; ".join(reasons) or f"{LANE_WORKFLOW} has no run on {head}"


def _lane_event(run: dict, run_id: int, what: str, head: str, need) -> dict:
    """The event of `run`, once it is `run_id`, a pull_request run of the fast lane on `head`."""

    need(run.get("id") == run_id, f"run {run_id} reads back as {run.get('id')}")
    need(run.get("workflow_id") == LANE_WORKFLOW,
         f"run {run_id} is {run.get('workflow_id')!r}, not {LANE_WORKFLOW}")
    need(run.get("event") == "pull_request", f"run {run_id} is a {run.get('event')!r} run, not pull_request")
    need(run.get("commit_sha") == head, f"run {run_id} ran {run.get('commit_sha')}, not {what} {head}")
    return json.loads(run["event_payload"])


def _state(status: dict) -> str:
    return str(status.get("status") or status.get("state") or "")


def _batch_claim(status: dict, grammar: re.Pattern, need) -> re.Match:
    """The run a batch status names, once it is ci-fleet's own and parses exactly."""

    description = str(status.get("description") or "")
    claim = grammar.fullmatch(description)
    need(claim, f"its description {description[:120]!r} is not ci-fleet's batch grammar")
    need(str((status.get("creator") or {}).get("login") or "") == LANE_BOT,
         f"it was posted by {(status.get('creator') or {}).get('login') or 'an unknown account'}, "
         f"not {LANE_BOT}")
    return claim


def _batch_run(forge, claim: re.Match, gate_job: str, label: str | None, need, root: Path) -> object:
    """The id of the green `gate_job` of the batch run `claim` names, its batch head fetched into `root`.

    The run is a successful pull_request run of the fast lane on the batch
    head (asked for with `label`, when given), and the pull request is
    ci-fleet's `lane-batch/` branch into main at that head.
    """

    from validation.main_preflight_adoption import terminal_status
    from validation.python_unit_receipts import NOT_ADOPTED

    batch, run_id, pull_number, batch_head = (claim["batch"], int(claim["run"]), int(claim["pull"]),
                                              claim["head"])
    try:
        run = forge.run(run_id)
        event = _lane_event(run, run_id, "batch head", batch_head, need)
        need(event.get("number") == pull_number and (event.get("pull_request") or {}).get("number") == pull_number,
             f"run {run_id} is not a run of #{pull_number}")
        if label is not None:
            from validation.lane_request import FAMILY_LABELS, family
            need(family(event) == FAMILY_LABELS[label], f"run {run_id} was not asked for with {label!r}")
        need(terminal_status(run) == "success", f"run {run_id} concluded {terminal_status(run)!r}")
        gates = [job for job in forge.run_jobs(run_id) if job.get("name") == gate_job]
        need(len(gates) == 1, f"run {run_id} has {len(gates)} '{gate_job}' jobs, not one")
        need(gates[0].get("run_id") == run_id and terminal_status(gates[0]) == "success",
             f"run {run_id}'s '{gate_job}' job is {terminal_status(gates[0])!r}")
        pull = forge.pull(pull_number)
    except BatchUnverified:
        raise
    except (ForgeError, *NOT_ADOPTED) as error:
        raise BatchUnverified(f"the forge could not show its run or pull request ({error})") from None
    # Forgejo (Gitea 1.22) reports `head.ref` as `refs/pull/<n>/head` once the
    # branch is deleted, which ci-fleet does after the run; `head.label` keeps
    # the branch name either way.
    head_info = pull.get("head") or {}
    branch = str(head_info.get("label") or head_info.get("ref") or "")
    need(branch == BATCH_BRANCH + batch and head_info.get("ref") in (branch, f"refs/pull/{pull_number}/head"),
         f"#{pull_number} is from {branch!r}, not {BATCH_BRANCH}{batch}")
    need((pull.get("base") or {}).get("ref") == TARGET, f"#{pull_number} does not target {TARGET}")
    need((pull.get("head") or {}).get("sha") == batch_head,
         f"#{pull_number} head is {(pull.get('head') or {}).get('sha')}, not {batch_head}")
    try:
        fetched = forge.fetch_pull(root, pull_number)
    except HistoryError as error:
        raise BatchUnverified(str(error)) from None
    need(fetched == batch_head, f"refs/pull/{pull_number}/head is {fetched}, not {batch_head}")
    return gates[0].get("id")


def verify_batch(forge, status: dict, head: str, root: Path) -> str:
    """Why a batch status on member `head` is a pass; raises BatchUnverified otherwise.

    Each claim in the description is checked against the forge and git: the
    run is a pull_request run of the fast lane on the batch head that
    succeeded, with a successful promotion gate job; the batch pull request is
    ci-fleet's `lane-batch/` branch into main at that head; `head` is an
    ancestor of the batch head; ci-fleet's bot posted the status.
    """

    def need(condition, why: str) -> None:
        if not condition:
            raise BatchUnverified(why)

    claim = _batch_claim(status, BATCH_RE, need)
    batch_head = claim["head"]
    gate = _batch_run(forge, claim, GATE_JOB, None, need, root)
    ancestor = subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", head, batch_head],
                              capture_output=True, check=False).returncode == 0
    need(ancestor, f"{head} is not an ancestor of batch head {batch_head}")
    return (f"batch {claim['batch']}: run {claim['run']} of #{claim['pull']} at {batch_head}, "
            f"its '{GATE_JOB}' job {gate}")


def _own_run_but_apple(forge, run_id: int, number: int, head: str, need) -> None:
    """`run_id` is `number`'s requested lane run on `head`, green in every job but the Apple one."""

    from validation.lane_request import requested
    from validation.main_preflight_adoption import terminal_status

    run = forge.run(run_id)
    need(run.get("id") == run_id and run.get("workflow_id") == LANE_WORKFLOW and run.get("event") == "pull_request"
         and run.get("commit_sha") == head, f"own run {run_id} is not a {LANE_WORKFLOW} pull_request run of {head}")
    event = json.loads(run["event_payload"])
    need(event.get("number") == number and (event.get("pull_request") or {}).get("number") == number
         and requested(event), f"own run {run_id} is not the requested lane of #{number}")
    jobs: dict[str, list[str]] = {}
    for job in forge.run_jobs(run_id):
        need(job.get("run_id") == run_id, f"own run {run_id} lists a job of run {job.get('run_id')}")
        jobs.setdefault(str(job.get("name")), []).append(str(terminal_status(job)))
    for name in FAMILY_REQUIRED:
        need(jobs.get(name) == ["success"], f"own run {run_id}'s '{name}' is {jobs.get(name) or 'missing'}, not success")
    # `running` means its verdict is coming; `failure` is a verdict on this head.
    need(len(jobs.get(FAMILY_JOB, [])) == 1 and jobs[FAMILY_JOB][0] in ("waiting", "blocked", "cancelled"),
         f"own run {run_id}'s '{FAMILY_JOB}' is {jobs.get(FAMILY_JOB) or 'missing'}")
    for name, states in jobs.items():
        if name not in (FAMILY_JOB, GATE_JOB):
            # The family gate decides nothing in a member's own run: it never starts there.
            fine = ("success", "skipped", *(("blocked", "cancelled") if name == FAMILY_GATE_JOB else ()))
            need(all(state in fine for state in states), f"own run {run_id}'s '{name}' is {states}")


def _combined_tree(root: Path, batch_head: str, head: str, need) -> str:
    """The main commit a combined tree starts from, once it is proved to be that main plus whole heads.

    Along first parents, each commit merges one head and has exactly the tree
    Git makes of that merge; `head` itself is one of them. Neither the combined
    tree nor the member changes the lane's own code, so main's judged both runs.
    """

    def git(*args: str) -> str:
        # The caller's own merge settings must not decide what the merge should be.
        done = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, check=False,
                              env={**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"})
        need(done.returncode == 0, f"git {args[0]} cannot check the combined tree (exit {done.returncode})")
        return done.stdout.strip()

    commit, members = batch_head, []
    while len(members) <= 16:
        parents = git("rev-list", "--parents", "-n", "1", commit).split()[1:]
        on_main = subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", commit,
                                  f"refs/land/{TARGET}"], capture_output=True, check=False).returncode
        if on_main == 0:
            break
        need(on_main == 1 and len(parents) == 2, f"{commit} in the combined tree is not a merge of one head")
        made = git("merge-tree", "--write-tree", "--no-messages", *parents).split("\n")[0]
        need(made == git("rev-parse", f"{commit}^{{tree}}"), f"{commit} is not the merge of its parents")
        members.append(parents[1])
        commit = parents[0]
    need(len(members) <= 16, "the combined tree does not start from main")
    need(head in members, f"{head} is not one of the combined heads")
    forks = git("merge-base", "--all", commit, head).split()
    need(len(forks) == 1, f"{head} has {len(forks)} merge bases with the combined tree's main")
    for old, new, what in ((commit, batch_head, "the combined tree"), (forks[0], head, head)):
        changed = git("diff", "--name-only", old, new, "--", *LANE_CODE)
        need(not changed, f"{what} changes the lane's own code ({changed.splitlines()[:1]})")
    return commit


def verify_family(forge, status: dict, number: int, head: str, root: Path) -> str:
    """Why a family status on `head` completes its own lane run; raises BatchUnverified otherwise."""

    def need(condition, why: str) -> None:
        if not condition:
            raise BatchUnverified(why)

    claim = _batch_claim(status, FAMILY_RE, need)
    run_id, batch_head, own = int(claim["run"]), claim["head"], int(claim["own"])
    gate = _batch_run(forge, claim, FAMILY_GATE_JOB, FAMILY_LABEL, need, root)
    from validation.python_unit_receipts import NOT_ADOPTED
    try:
        _own_run_but_apple(forge, own, number, head, need)
        forge.fetch(root, number)  # brings refs/land/main
        base = _combined_tree(root, batch_head, head, need)
    except BatchUnverified:
        raise
    except (ForgeError, HistoryError, *NOT_ADOPTED) as error:
        raise BatchUnverified(f"its own run or the combined tree could not be read ({error})") from None
    return (f"own run {own} is green but for its Apple job, and apple batch {claim['batch']}: run {run_id} of "
            f"#{claim['pull']} at {batch_head} (main {base[:9]}), its '{FAMILY_GATE_JOB}' job {gate}")


class BatchUnverified(Exception):
    """A batch status that is not traced to a green batch run; it is ignored."""


def batch_pass(forge, statuses: list[dict], number: int, head: str, root: Path,
               say: Callable[[str], None]) -> str | None:
    """The verified batch or family pass among `head`'s statuses, newest first; None when there is none."""

    checks = {BATCH_CONTEXT: lambda status: verify_batch(forge, status, head, root),
              FAMILY_CONTEXT: lambda status: verify_family(forge, status, number, head, root)}
    batches = sorted((status for status in statuses
                      if str(status.get("context") or "") in checks and _state(status) == "success"),
                     key=lambda status: (str(status.get("updated_at") or ""), status.get("id") or 0),
                     reverse=True)
    for status in batches:
        context = str(status["context"])
        try:
            return f"{context}: {checks[context](status)}"
        except BatchUnverified as why:
            say(f"Ignoring '{context}' status {status.get('id')} on {head}: {why}")
    return None


def require_green(forge, number: int, head: str, untested: str | None,
                  say: Callable[[str], None], *, source_gate_run=None, root=None, main=None) -> bool:
    """Refuse a head whose gate is not green; True when `untested` was what let it through."""

    if source_gate_run is not None:
        if untested:
            raise LandRefused('An authenticated source gate cannot be combined with --accept-untested')
        proof = forge.source_gate(number, head, main, root, source_gate_run)
        say(f"Verified ci / Main promotion gate: actual run {proof['run']}, job {proof['job']}, {proof['url']}")
        return False

    statuses = forge.statuses(head)
    state, url = gate_state(forge, number, head, statuses)
    if state == "success":
        return False
    batch = batch_pass(forge, statuses, number, head, root or REPO_ROOT, say)
    if batch is not None:
        say(f"Verified {batch}")
        return False
    found = {
        "missing": f"the lane has reported no '{GATE_CONTEXT}' status for it",
        "skipped": f"its '{GATE_CONTEXT}' was skipped (a draft or paperwork-only run), which is not a pass",
        "pending": f"its '{GATE_CONTEXT}' is still running",
        "unverified": f"its '{GATE_CONTEXT}' reads success, but no requested run of the lane shows it",
    }.get(state, f"its '{GATE_CONTEXT}' is {state}")
    where = f" ({url})" if url else ""
    if untested:
        say(f"WARNING: LANDING AN UNTESTED HEAD. #{number} head {head}: {found}{where}.")
        say(f"WARNING: accepted with --accept-untested: {untested}")
        say(f"WARNING: the reason goes into the landing commit as `{UNTESTED_TRAILER}:`.")
        return True
    raise LandRefused(
        f"#{number} head {head} has not passed: {found}{where}. Land a head whose gate is green; "
        f"when the owner has ordered a direct merge, say so with --accept-untested '<reason>'"
    )


def promotion_branch(pull: dict) -> str | None:
    """The pull request's head branch when it is an effort promotion, else None.

    By prefix and suffix alone, as ci.yml's scope job and `build_receipt`
    classify it: a promotion branch whose name fails the stricter
    `qualification.promotion_ref` is still a promotion, and its receipt check
    refuses it rather than letting it land as an ordinary pull request.
    """

    branch = str((pull.get("head") or {}).get("ref") or "")
    promotion = (branch.startswith("effort/") and len(branch) > len("effort/")) or (
        branch.startswith("integration/") and branch.endswith("-into-main")
        and len(branch) > len("integration/-into-main"))
    return branch if promotion else None


def require_qualified(forge, pull: dict, number: int, head: str, main: str, root: Path,
                      qualification_run: int | None, untested: str | None,
                      say: Callable[[str], None]) -> bool:
    """Refuse an effort promotion with no qualification receipt that `main` contains.

    True when `untested` (the owner's order) is what let it through. An effort
    or `integration/*-into-main` head merges only after its `ci.yml`
    qualification wrote `effort-qualification-<pr>` for this head against a
    base this `main` contains (AGENTS.md, effort rules; DEVELOPMENT_PIPELINE.md
    §5); the fast lane's gate alone is not enough.
    """

    branch = promotion_branch(pull)
    if branch is None:
        if qualification_run is not None:
            raise LandRefused(f"--qualification-run is for an effort promotion, and #{number} is from "
                              f"{(pull.get('head') or {}).get('ref')!r}: only an effort/ or "
                              f"integration/*-into-main head carries an effort qualification receipt")
        return False
    if qualification_run is not None:
        proof = forge.effort_qualification(number, head, main, root, qualification_run)
        say(f"Verified ci / effort qualification: run {proof['run']}, '{GATE_JOB}' job {proof['job']}, "
            f"tree {proof['tree'][:12]} against {TARGET} {str(proof.get('base') or main)[:9]}, landing on "
            f"{TARGET} {main[:9]}, {proof['url']}")
        return False
    missing = (f"#{number} is the effort promotion {branch} and names no qualification receipt: it lands "
               f"only with the ci.yml effort-qualification-{number} receipt bound to head {head[:9]} and "
               f"a {TARGET} that {TARGET} {main[:9]} contains")
    if untested:
        say(f"WARNING: LANDING AN UNQUALIFIED EFFORT PROMOTION. {missing}.")
        say(f"WARNING: accepted with --accept-untested: {untested}")
        say(f"WARNING: the reason goes into the landing commit as `{UNTESTED_TRAILER}:`, and "
            f"release evidence will refuse this landing.")
        return True
    raise LandRefused(
        f"{missing}. Dispatch ci.yml on {branch} with promotion_pr={number}, promotion_head_sha={head} and "
        f"promotion_base_sha={main} (docs/DEVELOPMENT_PIPELINE.md §5), then run again with "
        f"--qualification-run <run>; when the owner has ordered a direct merge, say so with "
        f"--accept-untested '<reason>'"
    )


# -- landing -------------------------------------------------------------------------


def _ready(pull: dict, number: int, head: str) -> None:
    """The pull request is open, into main, not a draft, and at `head`."""

    title = str(pull.get("title") or "")
    if pull.get("merged"):
        raise LandRefused(f"#{number} is already merged as {pull.get('merge_commit_sha') or 'an unknown commit'}")
    if pull.get("state") != "open":
        raise LandRefused(f"#{number} is {pull.get('state') or 'not open'}, not open")
    base = (pull.get("base") or {}).get("ref")
    if base != TARGET:
        raise LandRefused(f"#{number} targets {base!r}, and scripts/land only lands on {TARGET}")
    if DRAFT_RE.match(title):
        raise LandRefused(f"#{number} is still a draft ({title!r}); take the WIP prefix off its title "
                          f"when it is ready to merge")
    forge_head = (pull.get("head") or {}).get("sha") or ""
    if forge_head != head:
        raise LandRefused(f"#{number} head is {forge_head or 'unknown'}, not the --head {head} you reviewed; "
                          f"look at what was pushed, then run again with the new head")


def prepare(forge, pull: dict, number: int, head: str, root: Path,
            fetch: Callable[[int], tuple[str, str]], untested: str | None = None,
            say: Callable[[str], None] = print, *, source_gate_run=None,
            qualification_run=None) -> tuple[str, str, tuple[str, ...], str]:
    """Every refusal that can be made before the merge.

    Returns (subject, message, the lines the landing must carry, the main the
    lines were resolved against). An `untested` reason is recorded only when
    the gate was in fact not green, or an effort promotion in fact had no
    qualification receipt.
    """

    _ready(pull, number, head)
    if source_gate_run is not None and qualification_run is not None:
        raise LandRefused("--source-gate-run and --qualification-run are two different exact-tree proofs; "
                          "name the one that fits the pull request")
    promotion = promotion_branch(pull) is not None
    exact = source_gate_run is not None or qualification_run is not None or promotion
    prefetched = fetch(number) if exact else None
    if prefetched is not None and prefetched[1] != head:
        raise LandRefused(f"#{number} fetched as {prefetched[1]}, not the --head {head}; it was pushed to "
                          f"while landing")
    gate_untested = require_green(forge, number, head, untested, say, source_gate_run=source_gate_run,
                                  root=root, main=prefetched[0] if prefetched else None)
    receipt_untested = require_qualified(forge, pull, number, head, prefetched[0] if prefetched else "",
                                         root, qualification_run, untested, say)
    if not (gate_untested or receipt_untested):
        untested = None
    main_sha, fetched_head = prefetched or fetch(number)
    if fetched_head != head:
        raise LandRefused(f"#{number} fetched as {fetched_head}, not the --head {head}; it was pushed to "
                          f"while landing")
    remedy = (f"merge {TARGET} into the branch once, push, request the lane once on the new head, "
              f"and run again with it")
    tree, proven = merge_tree(root, main_sha, head)
    if tree is None and (proven or pull.get("mergeable") is False):
        raise LandConflict(f"#{number} conflicts with {TARGET} {main_sha[:9]} (no clean merge of "
                           f"{head[:9]} could be built"
                           + ("" if proven else ", and the forge reports it not mergeable") + f"); {remedy}")
    if tree is None:
        version = ".".join(str(part) for part in _git_version(root))
        raise LandRefused(
            f"cannot build the tree merging #{number} into {TARGET} {main_sha[:9]}: this Git ({version}) "
            f"has no `merge-tree --write-tree` and its three-way index merge could not do it (more than "
            f"one merge base, a rename, or a conflict). The {REGRESSION_TRAILER} lines are only ever "
            f"judged in the merge's own tree, so nothing was merged: run scripts/land with Git 2.38 or "
            f"newer; only if that reports a conflict, {remedy}"
        )

    title = str(pull.get("title") or "")
    fields = parse_regression_fields(str(pull.get("body") or ""))
    read = git_tree_reader(root, tree)
    problems = [
        problem
        for problem in (
            resolve_regression_test(value, read, "the tree the merge will produce") for value in fields
        )
        if problem is not None
    ]
    if not fields:
        needs = title if CORRECTIVE_RE.match(title) else None
        if needs is None:
            subjects = corrective_subjects(root, main_sha, head)
            needs = subjects[0] if subjects else None
        if needs is not None:
            raise LandRefused(f"#{number} is corrective and its description carries no "
                              f"{REGRESSION_TRAILER}: <path>::<test> line: {needs}")
    if problems:
        raise LandRefused(f"#{number} has {REGRESSION_TRAILER} lines that do not resolve in the tree "
                          f"the merge will produce:\n" + "\n".join(f"  - {problem}" for problem in problems))
    subject, message = landing_message({**pull, "number": number}, untested)
    # Errors main already has are not this pull request's; main's own landing
    # check reports them.
    own, _inherited = bookkeeping(root, main_sha, head, tree, subject, message)
    if own:
        raise LandRefused(f"#{number} would bring bookkeeping errors {TARGET} {main_sha[:9]} does not have "
                          f"(make history-check names each fix):\n"
                          + "\n".join(f"  - {error}" for error in own))
    return subject, message, landing_lines(fields), main_sha


def bookkeeping(root: Path, main_sha: str, head: str, tree: str, subject: str,
                message: str) -> tuple[tuple[str, ...], tuple[str, ...]]:
    """(the errors landing would bring to main, those main already has).

    The corrective-history audit (`validation.history`) of the landing commit
    this merge would make -- its tree, both parents and this very message --
    against the audit of main. Paperwork asks the same at every push, but of
    a merge with whatever main was then; this is the last look, at the main
    the merge lands on, so two pull requests that each add one anchor row for
    the same fix cannot both land (#2249 and #2250, 2026-12-05).
    """

    stamp = {"GIT_AUTHOR_NAME": "scripts/land", "GIT_AUTHOR_EMAIL": "land@plurx.invalid",
             "GIT_COMMITTER_NAME": "scripts/land", "GIT_COMMITTER_EMAIL": "land@plurx.invalid"}
    made = subprocess.run(
        ["git", "commit-tree", tree, "-p", main_sha, "-p", head, "-F", "-"],
        cwd=root, input=subject + ("\n\n" + message if message else "") + "\n", text=True,
        capture_output=True, env={**_git_env(), **stamp}, check=False,
    )
    if made.returncode != 0 or not FULL_SHA_RE.fullmatch(made.stdout.strip()):
        raise HistoryError(f"cannot build the landing commit to audit: {made.stderr.strip()}")
    try:
        report = audit_history(root, coverage_path=root / "validation" / "regressions.d",
                               merge_target=main_sha, candidate=made.stdout.strip())
    except HistoryError as error:
        # Unauditable is not passed: nothing is merged on evidence never checked.
        raise LandRefused(f"the landing commit's corrective history cannot be audited: {error}") from error
    return report.errors, report.inherited


def _unchanged(forge, number: int, head: str, main_sha: str, body: str,
               fetch: Callable[[int], tuple[str, str]]) -> None:
    """Immediately before the merge: nothing the checks rested on has moved."""

    again = forge.pull(number)
    _ready(again, number, head)
    if str(again.get("body") or "") != body:
        raise LandRefused(f"#{number}'s description was edited while landing; nothing was merged; "
                          f"run again")
    main_now, head_now = fetch(number)
    if head_now != head:
        raise LandRefused(f"#{number} was pushed to while landing ({head_now}); nothing was merged")
    if main_now != main_sha:
        raise LandRefused(f"{TARGET} moved from {main_sha[:9]} to {main_now[:9]} while landing #{number}, "
                          f"so its lines were resolved against an older tree; nothing was merged; "
                          f"run the same command again")


def land(forge, number: int, head: str, root: Path = REPO_ROOT, *,
         fetch: Callable[[int], tuple[str, str]] | None = None,
         fetch_commit: Callable[[str], None] | None = None,
         untested: str | None = None,
         dry_run: bool = False, source_gate_run: int | None = None, qualification_run: int | None = None,
         retries: int = MERGE_RETRIES, wait: float = MERGE_WAIT,
         sleep: Callable[[float], None] = time.sleep,
         say: Callable[[str], None] = print) -> str | None:
    """Land `number` at `head`; the landing commit's SHA (None for a dry run)."""

    fetch = fetch or (lambda pr: forge.fetch(root, pr))
    fetch_commit = fetch_commit or (lambda sha: forge.fetch_commit(root, sha))
    pull = forge.pull(number)
    subject, message, trailers, main_sha = prepare(forge, pull, number, head, root, fetch, untested, say,
                                                   source_gate_run=source_gate_run,
                                                   qualification_run=qualification_run)
    moved = main_moved_note(root, number, main_sha, head)
    if moved:
        say(moved)
    say(subject)
    for line in trailers:
        say(line)
    say(f"message: the description ({len(str(pull.get('body') or '').strip().splitlines())} lines) and "
        + ", ".join(line.split(":", 1)[0] for line in message.splitlines()
                    if line.startswith(("Reviewed-on:", UNTESTED_TRAILER + ":"))))
    if dry_run:
        say(f"dry run: #{number} would land on {TARGET} {main_sha[:9]} with the message above; "
            f"nothing was merged")
        return None

    for attempt in range(retries + 1):
        _unchanged(forge, number, head, main_sha, str(pull.get("body") or ""), fetch)
        try:
            forge.merge(number, head, subject, message)
            break
        except ForgeError as error:
            if error.status == 405 and RETRY_LATER.search(error.body):
                if attempt == retries:
                    raise LandRefused(
                        f"the forge is still computing whether #{number} merges (HTTP 405 'try again "
                        f"later' on {retries + 1} attempts over {int(retries * wait)}s); nothing was "
                        f"merged; run the same command again"
                    ) from None
                say(f"forge is still computing mergeability of #{number}; waiting {wait:g}s "
                    f"({attempt + 1}/{retries})")
                sleep(wait)
                continue
            if error.status in (405, 409, 422):
                detail = _forge_message(error.body)
                if re.search(r"conflict", detail, re.IGNORECASE):
                    raise LandConflict(f"the forge refused to merge #{number} (HTTP {error.status}: "
                                       f"{detail}); it no longer merges cleanly into {TARGET}") from None
                raise LandRefused(f"the forge refused to merge #{number} (HTTP {error.status}: "
                                  f"{detail}); nothing was merged") from None
            raise

    landed_pull: dict = {}
    for attempt in range(READBACK_RETRIES + 1):
        landed_pull = forge.pull(number) or {}
        if landed_pull.get("merged") and landed_pull.get("merge_commit_sha"):
            break
        if attempt < READBACK_RETRIES:
            sleep(READBACK_WAIT)
    sha = str(landed_pull.get("merge_commit_sha") or "")
    if not landed_pull.get("merged") or not sha:
        raise LandedWrong(f"the forge accepted the merge of #{number} and does not report a merge "
                          f"commit; look at {TARGET} before doing anything else")
    landed = forge.commit_message(sha)
    wrong = []
    if landed.splitlines()[:1] != [subject]:
        wrong.append(f"its subject is {(landed.splitlines() or [''])[0]!r}, not {subject!r}")
    wrong.extend(f"it lacks `{line}`" for line in missing_trailers(landed, trailers))
    recorded = tuple(line for line in message.splitlines() if line.startswith(UNTESTED_TRAILER + ":"))
    if missing_trailers(landed, recorded):
        wrong.append(f"it lacks the `{UNTESTED_TRAILER}:` reason")
    # The audit resolves each line in the landing commit's own tree. main can
    # still move in the instant between the last look and the merge, so ask
    # that question of the commit that actually landed.
    try:
        fetch_commit(sha)
        if source_gate_run is not None or qualification_run is not None:
            # The proof was checked against this main (`--source-gate-run`
            # exactly, `--qualification-run` as containing its qualified base);
            # main moving in the instant after `_unchanged` would make this a
            # merge nobody checked.
            parents = _git(root, "show", "-s", "--format=%P", sha).split()
            if parents != [main_sha, head]:
                wrong.append(f"its parents are {' '.join(parents) or 'unreadable'}, not the qualified "
                             f"{TARGET} {main_sha} and head {head}")
        read = git_tree_reader(root, sha)
        wrong.extend(
            problem
            for problem in (
                resolve_regression_test(line.split(": ", 1)[1], read, "the landing commit's own tree")
                for line in trailers
            )
            if problem is not None
        )
    except HistoryError:
        wrong.append("the landing commit could not be fetched to check its lines in its own tree")
    if wrong:
        raise LandedWrong(
            f"#{number} landed as {sha} and the landing commit is not the one asked for:\n"
            + "\n".join(f"  - {problem}" for problem in wrong)
            + f"\n{TARGET}'s history-check will fail on it; it needs an [[errata]] row in "
              f"validation/merge-errata.toml"
        )
    say(f"landed #{number} as {sha} with {len(trailers)} {REGRESSION_TRAILER} line"
        f"{'' if len(trailers) == 1 else 's'}")
    return sha


def _forge_message(body: str) -> str:
    try:
        parsed = json.loads(body)
    except ValueError:
        parsed = None
    text = parsed.get("message") if isinstance(parsed, dict) else None
    return " ".join(str(text or body).split())[:300] or "no message"


# -- after the fact: every landing in a push to main -------------------------------


class Unreadable(Exception):
    """The forge could not be asked about a pull request."""


def audit_landing(root: Path, sha: str, pull_of: Callable[[int], dict | None] | None) -> list[str]:
    """What is wrong with one first-parent commit of main as a landing, if anything.

    `pull_of` returns the pull request, None when the number is not a pull
    request, and raises Unreadable when the forge cannot say. With
    `pull_of=None` (an explicit offline run) the commit's own message and
    tree are all there is. A subject can end `(#N)` because it cites an issue
    or another pull request, so a description is only compared with the
    commit the forge says that pull request landed as.
    """

    subject = _git(root, "show", "-s", "--format=%s", sha).strip()
    landed = landing_commit_title(subject)
    if landed is None:
        return []
    title, number = landed
    message = _git(root, "show", "-s", "--format=%B", sha)
    carried = parse_regression_fields(message)
    read = git_tree_reader(root, sha)
    where = f"#{number} landed as {sha[:9]}"
    errors = [
        f"{where}: {problem}"
        for problem in (resolve_regression_test(value, read, "its own tree") for value in carried)
        if problem is not None
    ]
    parents = _git(root, "show", "-s", "--format=%P", sha).split()
    brought = (
        [line for line in _git(root, "log", "--no-merges", "--format=%s",
                               f"{parents[0]}..{sha}", "--").splitlines() if CORRECTIVE_RE.match(line)]
        if len(parents) > 1 else []
    )
    corrective = bool(CORRECTIVE_RE.match(title)) or bool(brought)

    if pull_of is not None:
        try:
            pull = pull_of(int(number))
        except Unreadable as unread:
            pull = None
            if corrective:
                errors.append(f"{where}: its description could not be read from the forge ({unread}), "
                              f"so this corrective landing cannot be shown to carry all its lines; "
                              f"re-run this job")
        if pull is not None and pull.get("merge_commit_sha") == sha:
            lacking = missing_trailers(message, landing_lines(parse_regression_fields(str(pull.get("body") or ""))))
            if lacking:
                errors.append(f"{where} without {len(lacking)} of the {REGRESSION_TRAILER} lines its "
                              f"description carries: " + "; ".join(lacking))
    if not carried:
        if CORRECTIVE_RE.match(title):
            errors.append(f"{where} with no {REGRESSION_TRAILER} line, and its title is corrective: {title}")
        elif brought:
            errors.append(f"{where} with no {REGRESSION_TRAILER} line, and it brings in "
                          f"{len(brought)} corrective commit{'' if len(brought) == 1 else 's'}: {brought[0]}")
    return errors


def audit_push(root: Path, before: str, after: str,
               pull_of: Callable[[int], dict | None] | None) -> list[str]:
    """Every landing the push `before..after` put on main, audited.

    A landing an errata row already records is not reported again.
    """

    ledger = load_merge_ledger(root / "validation" / "merge-errata.toml")
    known = bool(before) and set(before) != {"0"}
    if known:
        try:
            _git(root, "rev-parse", "--verify", f"{before}^{{commit}}")
        except HistoryError:
            known = False
    commits = (
        _git(root, "rev-list", "--first-parent", f"{before}..{after}", "--").split()
        if known else [_git(root, "rev-parse", "--verify", f"{after}^{{commit}}").strip()]
    )
    errors: list[str] = []
    for sha in reversed(commits):
        if _excuse(ledger, sha) is None:
            errors.extend(audit_landing(root, sha, pull_of))
    return errors


# -- command lines ------------------------------------------------------------------


def _origin(root: Path) -> tuple[str, str] | None:
    """(forge URL, owner/repo) from the checkout's `origin`, without any credentials in it."""

    try:
        remote = _git(root, "remote", "get-url", "origin").strip()
    except HistoryError:
        return None
    parts = urllib.parse.urlsplit(remote)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        return None
    host = parts.hostname + (f":{parts.port}" if parts.port else "")
    repo = parts.path.strip("/").removesuffix(".git")
    return (f"{parts.scheme}://{host}", repo) if repo.count("/") == 1 else None


def _token(root: Path, token_file: Path | None) -> str | None:
    if os.environ.get("FORGEJO_TOKEN"):
        return os.environ["FORGEJO_TOKEN"].strip()
    if token_file is None:
        config = root / "scripts" / "ci-failures.fleet.json"
        if config.is_file():
            named = json.loads(config.read_text(encoding="utf-8")).get("token_file")
            token_file = Path(os.path.expanduser(named)) if named else None
    return token_file.read_text(encoding="utf-8").strip() if token_file else None


def main_land(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="scripts/land",
        description="Land a pull request on main with its Regression-Test lines in the landing "
                    "commit. The landing path for main; never the raw merge API.",
        epilog="Exit codes: 0 landed (or a clean dry run); 1 refused or conflicting, nothing merged; "
               "2 usage or forge error, nothing merged; 3 MERGED, but the landing commit is wrong "
               "and needs an errata row.",
    )
    parser.add_argument("pr", type=int, help="pull request number")
    parser.add_argument("--head", required=True,
                        help="the full 40-character head SHA you reviewed and the lane tested")
    parser.add_argument("--accept-untested", metavar="REASON",
                        help="land a head whose promotion gate is not green; REASON is printed and "
                             "recorded in the landing commit. For a direct merge the owner ordered.")
    parser.add_argument('--source-gate-run', type=int,
                        help='explicit authenticated ci.yml ordinary-PR source gate; never a status alias')
    parser.add_argument("--qualification-run", type=int, metavar="RUN",
                        help="the ci.yml effort qualification run whose effort-qualification-<pr> receipt "
                             "binds this effort/ or integration/*-into-main head and a base current main "
                             "contains; required for such a head")
    parser.add_argument("--dry-run", action="store_true",
                        help="make every check and print the landing message; merge nothing")
    parser.add_argument("--forge-url", default=os.environ.get("FORGEJO_URL"),
                        help="forge base URL (default: $FORGEJO_URL, else the origin remote)")
    parser.add_argument("--repo", default=os.environ.get("FORGEJO_REPO"),
                        help="owner/name (default: $FORGEJO_REPO, else the origin remote)")
    parser.add_argument("--token-file", type=Path,
                        help="file holding the API token (default: $FORGEJO_TOKEN, else token_file "
                             "in scripts/ci-failures.fleet.json)")
    parser.add_argument("--retries", type=int, default=MERGE_RETRIES,
                        help="how many times to wait on 'try again later' (default %(default)s)")
    parser.add_argument("--wait", type=float, default=MERGE_WAIT,
                        help="seconds between those attempts (default %(default)s)")
    parser.add_argument("--root", type=Path, default=REPO_ROOT, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)

    if not FULL_SHA_RE.fullmatch(args.head):
        print("land: --head must be the full 40-character commit SHA", file=sys.stderr)
        return 2
    untested = args.accept_untested
    if untested is not None:
        untested = " ".join(untested.split())
        if not untested:
            print("land: --accept-untested needs the reason, in words", file=sys.stderr)
            return 2
    if args.source_gate_run is not None and (args.source_gate_run <= 0 or untested):
        print('land: --source-gate-run requires a positive actual run and forbids --accept-untested', file=sys.stderr)
        return 2
    if args.qualification_run is not None and (args.qualification_run <= 0 or untested
                                               or args.source_gate_run is not None):
        print("land: --qualification-run requires a positive actual run and forbids --accept-untested "
              "and --source-gate-run", file=sys.stderr)
        return 2
    origin = _origin(args.root)
    url = args.forge_url or (origin[0] if origin else None)
    repo = args.repo or (origin[1] if origin else None)
    if not url or not repo:
        print("land: pass --forge-url and --repo (the origin remote is not an http(s) forge URL)",
              file=sys.stderr)
        return 2
    try:
        token = _token(args.root, args.token_file)
    except OSError as error:
        print(f"land: cannot read the token file: {error.strerror}", file=sys.stderr)
        return 2
    if not token:
        print("land: set $FORGEJO_TOKEN or pass --token-file", file=sys.stderr)
        return 2
    try:
        forge = Forge(url, repo, token)
        with forge.signed_in_git():
            land(forge, args.pr, args.head, args.root, untested=untested,
                 dry_run=args.dry_run, source_gate_run=args.source_gate_run,
                 qualification_run=args.qualification_run, retries=args.retries, wait=args.wait)
    except LandConflict as conflict:
        print(f"land: CONFLICT, nothing merged: {conflict}", file=sys.stderr)
        return 1
    except LandRefused as refusal:
        print(f"land: refused, nothing merged: {refusal}", file=sys.stderr)
        return 1
    except LandedWrong as wrong:
        print(f"land: MERGED, but: {wrong}", file=sys.stderr)
        return 3
    except ForgeError as error:
        print(f"land: the forge answered HTTP {error.status}: {_forge_message(error.body)}", file=sys.stderr)
        return 2
    except (HistoryError, urllib.error.URLError) as error:
        print(f"land: {error}", file=sys.stderr)
        return 2
    return 0


def main_check(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python3 -m validation.landing check",
        description="Fail when a landing pushed to main lacks its pull request's Regression-Test lines.",
    )
    parser.add_argument("--before", default=os.environ.get("LANDING_BEFORE", ""),
                        help="main before the push (default: $LANDING_BEFORE)")
    parser.add_argument("--after", default=os.environ.get("LANDING_SHA") or "HEAD",
                        help="main after the push (default: $LANDING_SHA, else HEAD)")
    parser.add_argument("--offline", action="store_true",
                        help="judge each landing by its own message and tree, without the forge")
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    args = parser.parse_args(argv)

    pull_of = None
    if not args.offline:
        api, repo = os.environ.get("GITHUB_API_URL"), os.environ.get("GITHUB_REPOSITORY")
        if not api or not repo:
            print("landing check error: no forge API in this environment ($GITHUB_API_URL, "
                  "$GITHUB_REPOSITORY); pass --offline to judge by message and tree alone",
                  file=sys.stderr)
            return 2
        forge = Forge(api.removesuffix("/api/v1"), repo, os.environ.get("GITHUB_TOKEN"))

        def pull_of(number: int) -> dict | None:
            try:
                answer = forge.pull(number)
            except ForgeError as error:
                if error.status == 404:
                    return None
                raise Unreadable(f"HTTP {error.status}") from None
            except (urllib.error.URLError, OSError, ValueError) as error:
                raise Unreadable(type(error).__name__) from None
            if not isinstance(answer, dict):
                raise Unreadable("not a pull request object")
            return answer

    try:
        errors = audit_push(args.root, args.before, args.after, pull_of)
    except HistoryError as error:
        print(f"landing check error: {error}", file=sys.stderr)
        return 2
    try:
        known = bool(args.before) and set(args.before) != {"0"}
        notices = changelog_field.landing_notices(args.root, args.before if known else None, args.after) \
            if known else []
    except changelog_field.ChangelogError as error:
        notices = [f"the Changelog field audit could not read the push: {error}"]
    for notice in notices:
        print(f"::warning::{notice}")
    if errors:
        for error in errors:
            print(f"::error::{error.splitlines()[0]}")
        print("LANDING WITHOUT ITS REGRESSION-TEST LINES:", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        print(
            "A landing commit cannot be amended. Record each one with an [[errata]] row in\n"
            "validation/merge-errata.toml (python3 -m validation.regression_field --body-file <body>\n"
            "--rev <landing sha> --landing-lines prints the lines it should have carried), and land\n"
            "with scripts/land, never the raw merge API: AGENTS.md \"Landing on main\".",
            file=sys.stderr,
        )
        return 1
    print(f"landing check ok: {args.before[:9] or 'no base'}..{args.after[:9]}"
          + (" (offline: message and tree only)" if args.offline else ""))
    return 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["check"]:
        raise SystemExit(main_check(sys.argv[2:]))
    raise SystemExit(main_land(sys.argv[1:]))
