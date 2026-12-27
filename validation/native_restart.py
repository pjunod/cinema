"""Require the native sharing restart run that a measured qualification relies on.

The separate-daemon sharing restart test cannot pass in the coverage
campaign's Docker container, so `sharing-restart-native.yml` runs it in a VM.
That workflow does nothing else and fails unless exactly that one test passes,
so its successful main run at the qualified commit is the evidence.

Enrollment, before the campaign starts, also accepts such a run that is still
queued or running: `main` moves faster than the VM job finishes, so both
workflows are dispatched together. The report job accepts only a passed run and
records it in the merged coverage receipt.
"""
from __future__ import annotations

import os
from pathlib import Path
import sys

from validation import python_unit_receipts as receipts


WORKFLOW = "sharing-restart-native.yml"
JOB = "native sharing daemon restart"
PASSED = frozenset({"success"})
PENDING = frozenset({"waiting", "blocked", "running"})


def matching_run(api, repo_id, head, statuses=PASSED):
    listed = api.pages("/actions/runs", {"workflow_id": WORKFLOW, "head_sha": head}, field="workflow_runs")
    for entry in sorted(listed, key=lambda entry: receipts.positive(entry["id"]), reverse=True):
        if entry.get("commit_sha") != head or entry.get("status") not in statuses:
            continue
        run_id = receipts.positive(entry["id"])
        run = api.get(f"/actions/runs/{run_id}")
        if not (run["id"] == run_id and run["commit_sha"] == head and run["workflow_id"] == WORKFLOW
                and run["status"] in statuses and run["trigger_event"] == "workflow_dispatch"
                and run["prettyref"] == "main" and run["repository"]["id"] == repo_id):
            continue
        jobs = api.pages(f"/actions/runs/{run_id}/jobs")
        # A skipped job also ends in a successful run; it never counts.
        if (len(jobs) == 1 and jobs[0]["name"] == JOB and jobs[0]["status"] in statuses
                and jobs[0]["run_id"] == run_id and jobs[0]["repo_id"] == repo_id):
            return run_id
    return None


def require(env, enrolling=False):
    # CI Fleet admits the VM job only from main, so no other ref can have a run.
    receipts.require(env["GITHUB_REF"] == "refs/heads/main",
                     "Measured coverage runs only on main: the native sharing restart test it needs "
                     "cannot run for an unmerged head. Measure the landed commit instead.")
    head = receipts.sha(env["GITHUB_SHA"])
    api = receipts.API(env["GITHUB_API_URL"], env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    repo = api.get("")
    receipts.require(repo["full_name"] == env["GITHUB_REPOSITORY"], "Unexpected repository identity")
    repo_id = receipts.positive(repo["id"])
    run_id = matching_run(api, repo_id, head)
    if run_id is None and enrolling:
        run_id = matching_run(api, repo_id, head, PASSED | PENDING)
        if run_id is not None:
            print(f"Native sharing restart: run {run_id} is under way at {head}; the report requires it to pass")
            return run_id
    receipts.require(run_id is not None,
                     f"No {'passed or running' if enrolling else 'passed'} {WORKFLOW} run on main at {head}. "
                     "Dispatch it on main just before measured coverage. If main has moved, qualify its new tip.")
    print(f"Native sharing restart: run {run_id} passed at {head}")
    return run_id


def record(run_id, path):
    receipt = receipts.bounded_json(path.read_bytes())
    receipts.atomic_json(path, {**receipt, "native_restart": {"workflow": WORKFLOW, "run": run_id}})


if __name__ == "__main__":
    if len(sys.argv) == 2:
        record(require(os.environ), Path(sys.argv[1]))
    else:
        require(os.environ, enrolling=True)
