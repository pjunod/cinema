"""Read-only authentication of an effort promotion's qualification receipt for landing.

An `effort/<project>` or `integration/<project>-into-main` pull request into
`main` merges only after the fast lane's `Main promotion gate` passes *and*
the `effort-qualification-<pr>` receipt exists for its head and a base the
current `main` contains (AGENTS.md, effort rules; docs/DEVELOPMENT_PIPELINE.md §5).
`scripts/land --qualification-run <run>` names the `ci.yml` promotion dispatch
that wrote it, and `verify` proves, from the forge alone, that the run:

* is a successful first-attempt `ci.yml` `workflow_dispatch` on the promotion
  branch at exactly the head being landed;
* was dispatched with `promotion_pr`, `promotion_head_sha` and
  `promotion_base_sha` naming this pull request, that head and a `main` the
  head contains and the `main` `scripts/land` is about to merge into
  (which `landing._unchanged` re-reads immediately before the merge) also
  contains;
* has one successful first-attempt `Main promotion gate` job; and
* uploaded, from that gate job (its own log names the upload and the archive
  digest), one `effort-qualification-<pr>` archive whose recorded job results
  are the forge's own first-attempt job results and whose receipt
  `qualification.build_receipt` rebuilds exactly from those facts, with the
  workflow ref computed here rather than read from the receipt.

A `main` that moved past the qualified base does not void the receipt
(AGENTS.md, effort rules): `scripts/land` merges the head into it only
through a conflict-free merge tree, the same test-once rule every ordinary
pull request lands under. Until 2026-12-20 the qualified base had to *be* the
live `main` and live `main` had to be in the head, so every landing during the
2.5-hour qualification voided it (#2734 was voided three times in one
afternoon). `publish_qualified_main` asks the same questions after the merge;
this asks them before it, which is where a missing receipt can still stop
anything.
"""

from __future__ import annotations

import json
from pathlib import Path
import re
import subprocess

from validation import mirror_guard
from validation import python_unit_receipts as receipts
from validation import qualification
from validation import source_gate_landing as surfaces

WORKFLOW = "ci.yml"
GATE_JOB = "Main promotion gate"
# One job whatever the number of measuring parts, and it needs them all.
COVERAGE_JOB = "Rust coverage report"
RECEIPT_MEMBER = "qualification-receipt.json"
CREATOR_TASK = "pr_gate"


def _ancestor(root: Path, ancestor: str, descendant: str) -> bool:
    return subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", ancestor, descendant],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def artifact_name(number: int) -> str:
    return f"effort-qualification-{number}"


def verify(api, number: int, head: str, main: str, root: Path, run_id: int) -> dict:
    """Why run `run_id` qualifies `head` of `number` against `main`; ReceiptError otherwise."""

    require = receipts.require
    receipts.positive(run_id)
    repo = api.get("")
    repo_id, slug = receipts.positive(repo["id"]), repo["full_name"]
    owner_id = receipts.positive(repo["owner"]["id"])
    pull = api.get(f"/pulls/{number}")
    branch = pull["head"]["ref"]
    require(qualification.promotion_ref(branch),
            f"#{number} is from {branch!r}, not an effort/ or integration/*-into-main promotion branch")
    require(pull["number"] == number and pull["state"] == "open" and pull.get("merged") is False
            and pull["base"]["ref"] == "main" and pull["head"]["sha"] == head
            and pull["base"]["repo"]["id"] == pull["head"]["repo"]["id"] == repo_id,
            f"#{number} is not the open same-repository promotion of {head} into main")
    require(api.get("/branches/main")["commit"]["id"] == main,
            f"main is no longer {main}; the receipt must bind the main this landing merges into")
    run = api.get(f"/actions/runs/{run_id}")
    require(run.get("id") == run_id and run.get("workflow_id") == WORKFLOW
            and run.get("repository", {}).get("id") == repo_id
            and run.get("trigger_event") == "workflow_dispatch" and run.get("prettyref") == branch,
            f"run {run_id} is not a {WORKFLOW} promotion dispatch on {branch}")
    require(run.get("status") == "success", f"run {run_id} concluded {run.get('status')!r}, not success")
    require(run.get("commit_sha") == head,
            f"run {run_id} qualified {run.get('commit_sha')}, not the head {head} being landed; "
            f"a moved effort head needs its own qualification")
    event = receipts.bounded_json(run["event_payload"].encode())
    inputs = event.get("inputs") or {}
    require(event.get("ref") == "refs/heads/" + branch and inputs.get("promotion_pr") == str(number)
            and inputs.get("promotion_head_sha") == head,
            f"run {run_id} was not dispatched for #{number} at {head}")
    base = inputs.get("promotion_base_sha")
    require(isinstance(base, str) and re.fullmatch(r"[0-9a-f]{40}", base) is not None,
            f"run {run_id} names no immutable promotion_base_sha")
    require(_ancestor(root, base, main),
            f"run {run_id} qualified against main {base}, which is not in the history of main {main}; "
            f"merge main into the effort, request the lane once, and dispatch qualification again")
    require(_ancestor(root, base, head),
            f"the main {base} run {run_id} qualified against is not an ancestor of {head}")
    jobs = api.pages(f"/actions/runs/{run_id}/jobs")
    gates = [job for job in jobs if job.get("name") == GATE_JOB]
    require(len(gates) == 1 and gates[0].get("status") == "success" and gates[0].get("attempt") == 1
            and gates[0].get("run_id") == run_id and gates[0].get("repo_id") == repo_id
            and gates[0].get("owner_id") == owner_id,
            f"run {run_id} has no single successful first-attempt '{GATE_JOB}' job")
    artifacts = api.pages(f"/actions/runs/{run_id}/artifacts")
    record = surfaces.uploaded(api, artifacts, artifact_name(number), gates[0], CREATOR_TASK,
                               {RECEIPT_MEMBER})[RECEIPT_MEMBER]
    require(record.get("kind") == "effort-qualification"
            and record.get("binding_mode") == "authenticated-manual-promotion",
            f"{artifact_name(number)} of run {run_id} is not an authenticated effort qualification")
    workflow_path = mirror_guard.git_workflow_path(head, ".forgejo/workflows/" + WORKFLOW, root)
    binding = dict(schema=1, repository=slug, pull_request=number, base_sha=base, head_sha=head,
                   base_ref="main", head_ref=branch)
    environment = dict(GITHUB_REPOSITORY=slug, GITHUB_EVENT_NAME="workflow_dispatch",
                       GITHUB_RUN_ID=str(run_id), GITHUB_RUN_ATTEMPT="1", GITHUB_SHA=head,
                       GITHUB_WORKFLOW_REF=f"{slug}/{workflow_path}@refs/heads/{branch}",
                       PLURX_PROMOTION_PR=str(number), PLURX_PROMOTION_HEAD_SHA=head,
                       PLURX_PROMOTION_BASE_SHA=base, PLURX_PROMOTION_BINDING=json.dumps(binding))
    # `ci.yml` runs the unit tests inside its Rust job only for a continuation
    # and for an instrumented run; otherwise the fan-out's verdict must be there.
    instrumented = any(job.get("name") == COVERAGE_JOB and job.get("status") == "success" for job in jobs)
    # The recorded job results are the forge's own, not the receipt's word.
    surfaces.require_surfaces(jobs, record, run_id, repo_id, owner_id, record.get("retained_unit_evidence"),
                              rust_retainable=True,
                              rust_fanned_out=not inputs.get("workspace_rust_evidence") and not instrumented)
    if record.get("retained_unit_evidence") is not None:
        environment["PLURX_RETAINED_UNITS"] = json.dumps(record["retained_unit_evidence"])
    tree = qualification.git_object(root, head + "^{tree}")
    try:
        expected = qualification.build_receipt(environment, record.get("jobs") or {}, head, tree)
    except qualification.QualificationError as error:
        raise receipts.ReceiptError(f"{artifact_name(number)} of run {run_id}: {error}") from error
    require(record == expected,
            f"{artifact_name(number)} of run {run_id} does not describe {head} (tree {tree}) against main {base}")
    return {"run": run_id, "job": gates[0].get("id"), "tree": tree, "base": base, "main": main, "head": head,
            "url": api.root.split("/api/v1/repos/")[0] + "/" + slug + "/actions/runs/" + str(run_id)}
