"""Require the native sharing restart run that a measured qualification relies on.

The separate-daemon sharing restart test cannot pass in the coverage
campaign's Docker container, so `sharing-restart-native.yml` runs it in a VM.
That workflow does nothing else and fails unless exactly that one test passes,
so its successful main run at the qualified commit is the evidence.

Enrollment checks this before the campaign starts. The report job checks again
and records the run in the merged coverage receipt.
"""
from __future__ import annotations

import os
from pathlib import Path
import sys

from validation import python_unit_receipts as receipts


WORKFLOW = "sharing-restart-native.yml"
JOB = "native sharing daemon restart"


def successful_run(api, repo_id, head):
    listed = api.pages("/actions/runs", {"workflow_id": WORKFLOW, "head_sha": head}, field="workflow_runs")
    for entry in sorted(listed, key=lambda entry: receipts.positive(entry["id"]), reverse=True):
        if entry.get("commit_sha") != head or entry.get("status") != "success":
            continue
        run_id = receipts.positive(entry["id"])
        run = api.get(f"/actions/runs/{run_id}")
        if not (run["id"] == run_id and run["commit_sha"] == head and run["workflow_id"] == WORKFLOW
                and run["status"] == "success" and run["trigger_event"] == "workflow_dispatch"
                and run["prettyref"] == "main" and run["repository"]["id"] == repo_id):
            continue
        jobs = api.pages(f"/actions/runs/{run_id}/jobs")
        # A skipped job also ends in a successful run; only a passed one counts.
        if (len(jobs) == 1 and jobs[0]["name"] == JOB and jobs[0]["status"] == "success"
                and jobs[0]["run_id"] == run_id and jobs[0]["repo_id"] == repo_id):
            return run_id
    return None


def require(env):
    # CI Fleet admits the VM job only from main, so no other ref can have a run.
    receipts.require(env["GITHUB_REF"] == "refs/heads/main",
                     "Measured coverage runs only on main: the native sharing restart test it needs "
                     "cannot run for an unmerged head. Measure the landed commit instead.")
    head = receipts.sha(env["GITHUB_SHA"])
    api = receipts.API(env["GITHUB_API_URL"], env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    repo = api.get("")
    receipts.require(repo["full_name"] == env["GITHUB_REPOSITORY"], "Unexpected repository identity")
    run_id = successful_run(api, receipts.positive(repo["id"]), head)
    receipts.require(run_id is not None,
                     f"No successful {WORKFLOW} run on main at {head}. Dispatch it on main and let "
                     "it pass before dispatching measured coverage. If main has moved, qualify its new tip.")
    print(f"Native sharing restart: run {run_id} passed at {head}")
    return run_id


def record(run_id, path):
    receipt = receipts.bounded_json(path.read_bytes())
    receipts.atomic_json(path, {**receipt, "native_restart": {"workflow": WORKFLOW, "run": run_id}})


if __name__ == "__main__":
    passed = require(os.environ)
    if len(sys.argv) == 2:
        record(passed, Path(sys.argv[1]))
