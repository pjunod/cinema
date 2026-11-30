"""Publish the coverage measured by a complete, landed Forgejo qualification."""
from __future__ import annotations

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from validation import landing
from validation import python_unit_receipts as receipts
from validation import qualification
from validation import source_gate_landing


COVERAGE_JOB = "Rust coverage evidence"
COVERAGE_CORPUS = [
    "default-workspace", "ignored-cgnat-sharing", "augmented-core",
    "augmented-full-integrations", "vodencode-restart-check",
]


def commit_fields(repository, sha):
    fields = subprocess.check_output(
        ["git", "show", "-s", "--format=%s%n%P%n%T", sha], cwd=repository, text=True,
    ).splitlines()
    return fields[0], fields[1].split(), fields[2]


def main_tip(api):
    return receipts.sha(api.get("/branches/main")["commit"]["id"])


def eligible_runs(api, repo_id, number, base, head, branch):
    query = {"workflow_id": "ci.yml", "head_sha": head}
    runs = api.pages("/actions/runs", query, field="workflow_runs")
    for listed in runs:
        if listed.get("commit_sha") != head or listed.get("status") != "success":
            continue
        run_id = receipts.positive(listed["id"])
        run = api.get(f"/actions/runs/{run_id}")
        if not (run["id"] == run_id and run["commit_sha"] == head
                and run["workflow_id"] == "ci.yml" and run["status"] == "success"
                and run["trigger_event"] == "workflow_dispatch"
                and run["repository"]["id"] == repo_id):
            continue
        event = receipts.bounded_json(run["event_payload"].encode())
        inputs = event.get("inputs") or {}
        if (event.get("ref") == "refs/heads/" + branch
                and inputs.get("measure_coverage") in (True, "true")
                and inputs.get("promotion_pr") == str(number)
                and inputs.get("promotion_head_sha") == head
                and inputs.get("promotion_base_sha") == base):
            yield run_id


def coverage_record(api, repo_id, run_id, head):
    jobs = api.pages(f"/actions/runs/{run_id}/jobs")
    gates = [job for job in jobs if job["name"] == landing.GATE_JOB]
    producers = [job for job in jobs if job["name"] == COVERAGE_JOB]
    receipts.require(len(gates) == len(producers) == 1,
                     "Ambiguous or missing promotion gate or coverage job")
    producer, gate = producers[0], gates[0]
    attempt = receipts.positive(gate["attempt"])
    for job in (producer, gate):
        receipts.require(job["run_id"] == run_id and job["repo_id"] == repo_id
                         and job["status"] == "success" and job["attempt"] == attempt,
                         "The successful coverage job and promotion gate must belong to one attempt")
    artifacts = api.pages(f"/actions/runs/{run_id}/artifacts")
    record = source_gate_landing.uploaded(
        api, artifacts, f"rust-qualification-coverage-{run_id}-{attempt}",
        producer, "rust_coverage", {"receipt.json"},
    )["receipt.json"]
    receipts.require(record["schema"] == 1 and record["status"] == "passed"
                     and record["source_commit"] == head and record["corpus"] == COVERAGE_CORPUS,
                     "Coverage receipt is incomplete or for another candidate")
    for field in ("source_sha256", "report_sha256"):
        receipts.require(isinstance(record[field], str) and re.fullmatch("[0-9a-f]{64}", record[field]),
                         f"Invalid coverage {field}")
    lines = record["line_coverage"]
    count, covered = lines["count"], lines["covered"]
    receipts.require(type(count) is int and type(covered) is int and 0 <= covered <= count and count > 0,
                     "Invalid coverage line counters")
    timestamp = datetime.fromisoformat(record["measured_at_utc"])
    receipts.require(timestamp.utcoffset() is not None, "Coverage measurement time has no timezone")
    return record, 100 * covered / count, timestamp.astimezone(timezone.utc).date().isoformat()


def find_record(api, env, repository):
    """Choose the newest successful run for the exact checked-out landing."""
    sha = receipts.sha(env["GITHUB_SHA"])
    receipts.require(env["GITHUB_REF"] == "refs/heads/main"
                     and env["GITHUB_EVENT_NAME"] in ("push", "workflow_dispatch")
                     and qualification.git_object(repository, "HEAD") == sha,
                     "Coverage publisher must check out the triggered main SHA")
    if main_tip(api) != sha:
        return None
    subject, parents, tree = commit_fields(repository, sha)
    landed = landing.landing_commit_title(subject)
    if not landed or len(parents) != 2:
        return None
    number = int(landed[1])
    base, head = map(receipts.sha, parents)
    if qualification.git_object(repository, head + "^{tree}") != tree:
        return None
    repo = api.get("")
    repo_id = receipts.positive(repo["id"])
    pull = api.get(f"/pulls/{number}")
    if not (repo["full_name"] == env["GITHUB_REPOSITORY"] and pull["number"] == number
            and pull["merged"] is True and pull["merge_commit_sha"] == sha
            and pull["head"]["sha"] == head and pull["base"]["ref"] == "main"
            and pull["head"]["repo"]["id"] == pull["base"]["repo"]["id"] == repo_id):
        return None
    branch = pull["head"]["ref"]
    if not qualification.promotion_ref(branch):
        branch = pull["head"].get("label", "").split(":", 1)[-1]
    if not qualification.promotion_ref(branch):
        return None
    runs = sorted(eligible_runs(api, repo_id, number, base, head, branch), reverse=True)
    for run_id in runs:
        try:
            return coverage_record(api, repo_id, run_id, head)
        except receipts.NOT_ADOPTED as error:
            print(f"Coverage from qualification {run_id} is unavailable: {error}")
    return None


def publish(env, repository=Path(".")):
    api = receipts.API(env["GITHUB_API_URL"], env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    result = find_record(api, env, repository)
    if result is None or main_tip(api) != env["GITHUB_SHA"]:
        print("No complete matching coverage for current main. The previous badge stays in place.")
        return
    record, percent, measured_on = result
    for floor, color, fill in (
        (90, "brightgreen", "#4c1"), (75, "green", "#97ca00"), (55, "yellowgreen", "#a4a61d"),
        (40, "yellow", "#dfb317"), (20, "orange", "#fe7d37"), (0, "red", "#e05d44"),
    ):
        if percent >= floor:
            break
    with tempfile.TemporaryDirectory(prefix="qualified-coverage-") as directory:
        record_path = Path(directory) / "receipt.json"
        record_path.write_text(json.dumps(record), encoding="utf-8")
        subprocess.run([
            "scripts/publish-badge", "--branch", "badges", "--alias", "codex/badges",
            "--filename", "coverage", "--receipt", str(record_path), "--label", "unit coverage",
            "--message", f"{percent:.1f}% · {measured_on} UTC", "--fill", fill,
            "--json-color", color, "--label-width", "91", "--message-width", "188",
        ], cwd=repository, env=env, check=True)


if __name__ == "__main__":
    publish(os.environ)
