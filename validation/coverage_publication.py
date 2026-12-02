"""Publish the coverage measured by a complete, landed Forgejo qualification."""
from __future__ import annotations

import base64
from datetime import datetime, timezone
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

from validation import coverage_report, landing
from validation import python_unit_receipts as receipts
from validation import qualification
from validation import source_gate_landing


COVERAGE_JOB = "Rust coverage report"
MAIN_GATE_JOB = "publish merged image (Forgejo registry)"
COVERAGE_CORPUS = coverage_report.COMPLETE_CORPUS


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
                and run["prettyref"] == branch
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


def coverage_artifact(api, artifacts, name, producer, member):
    item, path, digest = source_gate_landing.uploaded_identity(
        api, artifacts, name, producer, "rust_coverage_report", receipts.MAX_BYTES,
    )
    raw = api.bytes(path)
    receipts.require(len(raw) == item["size_in_bytes"] and hashlib.sha256(raw).hexdigest() == digest,
                     "Coverage archive differs from the producer's upload")
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        entries = archive.infolist()
        receipts.require(len(entries) == 1 and entries[0].filename == member
                         and not entries[0].is_dir() and 0 < entries[0].file_size <= receipts.MAX_BYTES,
                         "Unknown or oversized coverage archive contents")
        payload = archive.read(entries[0])
    return receipts.positive(item["id"]), hashlib.sha256(payload).hexdigest(), receipts.bounded_json(payload)


def line_counts(lines):
    count, covered = lines["count"], lines["covered"]
    receipts.require(type(count) is int and type(covered) is int and 0 <= covered <= count and count > 0,
                     "Invalid coverage line counters")
    return count, covered


def coverage_record(api, repo_id, run_id, head, gate_name=landing.GATE_JOB):
    jobs = api.pages(f"/actions/runs/{run_id}/jobs")
    gates = [job for job in jobs if job["name"] == gate_name]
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
    receipt_id, receipt_digest, record = coverage_artifact(
        api, artifacts, f"rust-qualification-coverage-{run_id}-{attempt}",
        producer, "receipt.json",
    )
    receipts.require(type(record["schema"]) is int and record["schema"] == 1 and record["status"] == "passed"
                     and record["source_commit"] == head and record["corpus"] == COVERAGE_CORPUS,
                     "Coverage receipt is incomplete or for another candidate")
    for field in ("source_sha256", "report_sha256"):
        receipts.require(isinstance(record[field], str) and re.fullmatch("[0-9a-f]{64}", record[field]),
                         f"Invalid coverage {field}")
    count, covered = line_counts(record["line_coverage"])
    timestamp = datetime.fromisoformat(record["measured_at_utc"])
    receipts.require(timestamp.utcoffset() is not None, "Coverage measurement time has no timezone")
    report_id, report_digest, report = coverage_artifact(
        api, artifacts, f"rust-qualification-coverage-report-{run_id}-{attempt}",
        producer, "cov.json",
    )
    receipts.require(report_digest == record["report_sha256"] and len(report["data"]) == 1
                     and line_counts(report["data"][0]["totals"]["lines"]) == (count, covered),
                     "Coverage report digest or totals differ from the receipt")
    provenance = {
        "run": run_id, "attempt": attempt, "gate_job": receipts.positive(gate["id"]),
        "producer_job": receipts.positive(producer["id"]), "receipt_artifact": receipt_id,
        "receipt_sha256": receipt_digest, "report_artifact": report_id, "report_sha256": report_digest,
    }
    return record, 100 * covered / count, timestamp.astimezone(timezone.utc).date().isoformat(), provenance


def on_first_parent(repository, ancestor, tip):
    if ancestor == tip:
        return True
    history = subprocess.check_output(
        ["git", "rev-list", "--first-parent", tip, "--"], cwd=repository, text=True, timeout=30,
    )
    return ancestor in history.splitlines()


def landing_on_main(api, env, repository, sha):
    current = main_tip(api)
    if current != sha:
        qualification._ensure_task_history_tips(env, repository, (sha, current))
    return on_first_parent(repository, sha, current)


def previous_landing(api):
    try:
        content = api.get("/contents/coverage-receipt.json", {"ref": "badges"})
    except receipts.ReceiptHTTPError as error:
        if error.status == 404:
            return None
        raise
    receipts.require(content["encoding"] == "base64", "Unknown public coverage receipt encoding")
    record = receipts.bounded_json(base64.b64decode("".join(content["content"].split()), validate=True))
    previous = record.get("landing_commit")
    return receipts.sha(previous) if previous is not None else None


def publisher_head(env, repository):
    sha = receipts.sha(env["GITHUB_SHA"])
    receipts.require(env["GITHUB_REF"] == "refs/heads/main"
                     and env["GITHUB_EVENT_NAME"] in ("push", "workflow_dispatch")
                     and qualification.git_object(repository, "HEAD") == sha,
                     "Coverage publisher must check out the triggered main SHA")
    return sha


def find_main_record(api, env, repository, run_id):
    """Authenticate an explicitly selected post-merge qualification."""
    publisher_head(env, repository)
    receipts.require(env["GITHUB_EVENT_NAME"] == "workflow_dispatch",
                     "Post-merge coverage requires an explicit publisher dispatch")
    repo = api.get("")
    repo_id = receipts.positive(repo["id"])
    run = api.get(f"/actions/runs/{run_id}")
    head = receipts.sha(run["commit_sha"])
    receipts.require(repo["full_name"] == env["GITHUB_REPOSITORY"]
                     and run["id"] == run_id and run["repository"]["id"] == repo_id
                     and run["workflow_id"] == "ci.yml" and run["status"] == "success"
                     and run["trigger_event"] == "workflow_dispatch" and run["prettyref"] == "main",
                     "Post-merge coverage requires a successful exact Forgejo main qualification")
    event = receipts.bounded_json(run["event_payload"].encode())
    inputs = event.get("inputs") or {}
    receipts.require(event.get("ref") == "refs/heads/main"
                     and inputs.get("measure_coverage") in (True, "true")
                     and inputs.get("coverage_main_sha") == head
                     and not any(inputs.get(key) for key in (
                         "promotion_pr", "promotion_head_sha", "promotion_base_sha",
                         "retained_units_sha256", "retained_units_attachment_id", "retained_units_attachment_uuid",
                         "workspace_rust_evidence", "python_unit_evidence", "predecessor_run",
                     )),
                     "Post-merge coverage dispatch does not match the measured commit")
    return head, coverage_record(api, repo_id, run_id, head, MAIN_GATE_JOB)


def find_record(api, env, repository):
    """Choose the newest successful run for the exact checked-out landing."""
    sha = publisher_head(env, repository)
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
            and pull["state"] == "closed" and pull["merged"] is True and pull["merge_commit_sha"] == sha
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
    main_run = env.get("COVERAGE_MAIN_RUN_ID", "")
    if main_run:
        receipts.require(re.fullmatch(r"[1-9][0-9]{0,18}", main_run),
                         "Expected a positive Forgejo coverage run ID")
        sha, result = find_main_record(api, env, repository, int(main_run))
    else:
        result = find_record(api, env, repository)
        sha = receipts.sha(env["GITHUB_SHA"])
    if result is None or not landing_on_main(api, env, repository, sha):
        print("No complete matching coverage for this main landing. The previous badge stays in place.")
        return
    previous = previous_landing(api)
    if previous is not None and (
        (main_run and previous == sha) or not on_first_parent(repository, previous, sha)
    ):
        print(f"Preserving coverage already published for landing {previous}.")
        return
    record, percent, measured_on, provenance = result
    record["landing_commit"] = sha
    message = f"{percent:.1f}% · {measured_on} UTC"
    message_width = "188"
    if main_run:
        record.update(source_kind="post-merge", run_id=int(main_run))
        message += f" · main {sha[:8]}"
        message_width = "294"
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
            "--message", message, "--fill", fill,
            "--json-color", color, "--label-width", "91", "--message-width", message_width,
        ], cwd=repository, env=env, check=True)
    print("COVERAGE_PUBLICATION=" + json.dumps({
        **provenance, "landing_commit": sha, "source_commit": record["source_commit"],
    }, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    publish(os.environ)
