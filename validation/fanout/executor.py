"""Run batches of Rust unit tests from the fan-out queue until none are left.

Runs inside the plurx CI container on a disposable executor VM, from the source checkout
(`--workspace-remap` needs it for fixtures), with the VM's instance-profile role:

    python3 -m validation.fanout.executor --run R --bucket B --table T \
        --archive-key archive/<sha256>.tar.zst --listing-key build/<commit>/listing.json

Each batch runs with the same nextest profile, threads and checks as a CI shard
(validation/rust_units.py). Its outcomes and per-test durations are read from nextest's fresh
JUnit report and written to the table; the batch's console output goes to S3 for debugging.
The archive is extracted once; later batches reuse the extracted build (nextest's
`--binaries-metadata` route), falling back to re-extracting if that route fails.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import socket
import subprocess
import sys
import threading
import time
import xml.etree.ElementTree as ET
from pathlib import Path

from validation import crash_evidence, rust_units
from validation.fanout import aws, queue

STATE = Path("target/rust-units")
EXTRACT = STATE / "extract"
LOGS = STATE / "fanout-logs"
IDLE_POLL_SECONDS = 5


def log(message):
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def junit_durations(report):
    """{test id: seconds} from the JUnit report (the same ids junit_outcomes uses)."""
    durations = {}
    for suite in ET.parse(report).getroot():
        binary = suite.get("name", "")
        for case in suite:
            try:
                durations[f"{binary} {case.get('name', '')}"] = float(case.get("time", "0"))
            except ValueError:
                pass
    return durations


class CannotRun(Exception):
    """nextest itself failed: nothing about the batch's tests is known, so nothing is recorded."""


class Runner:
    """nextest invocations for one executor: extract once, then reuse the extracted build."""

    def __init__(self, archive, threads):
        self.archive, self.threads = archive, threads
        self.extracted = False
        self.reuse = True

    def command(self, filters, extra):
        common = ["--profile", "ci", "--no-fail-fast", "--no-tests=fail", "--retries", "0", "--color", "never",
                  "--workspace-remap", str(Path.cwd())]
        if self.extracted and self.reuse:
            target = (EXTRACT / "target").resolve()
            base = ["cargo-nextest", "nextest", "run",
                    "--binaries-metadata", str(target / "nextest" / "binaries-metadata.json"),
                    "--cargo-metadata", str(target / "nextest" / "cargo-metadata.json"),
                    "--target-dir-remap", str(target)]
        else:
            base = ["cargo-nextest", "nextest", "run", "--archive-file", str(self.archive),
                    "--extract-to", str(EXTRACT.resolve()), "--extract-overwrite"]
        command = base + common + extra
        for expression in filters:
            command += ["-E", expression]
        return command

    def reports(self):
        return [Path("target/nextest/ci/rust-units.xml"), EXTRACT / "target" / "nextest" / "ci" / "rust-units.xml"]

    def run(self, filters, extra, log_path):
        """(returncode, outcomes, durations, seconds); outcomes are {} when nextest could not run."""
        for report in self.reports():
            report.unlink(missing_ok=True)
        EXTRACT.mkdir(parents=True, exist_ok=True)  # nextest canonicalizes --extract-to before creating it
        mode = "reuse" if self.extracted and self.reuse else "archive"
        started = time.monotonic()
        with open(log_path, "a") as output:
            output.write(f"$ ({mode}) {' '.join(self.command(filters, extra))[:2000]}\n")
            output.flush()
            crashes = crash_evidence.CrashEvidence()
            returncode = subprocess.call(self.command(filters, extra), stdout=output, stderr=subprocess.STDOUT)
        seconds = time.monotonic() - started
        report = next((r for r in self.reports() if r.is_file()), None)
        # Printed to the container's log, which the VM uploads (driver.EXECUTOR_SCRIPT).
        aborted = crash_evidence.aborted_tests(report) if report else {}
        crashes.finish(aborted.values(), ", ".join(list(aborted)[:3]))
        if returncode not in (0, 4, 100) or (report is None and returncode != 4):
            if mode == "reuse":
                log(f"reusing the extracted build failed (exit {returncode}); re-extracting from now on")
                self.reuse = False
                return self.run(filters, extra, log_path)
            raise CannotRun(f"nextest could not run (exit {returncode}); see {log_path.name}")
        self.extracted = True
        outcomes = rust_units.junit_outcomes(report) if report else {}
        rust_units.verify_exit(returncode, outcomes)
        return returncode, outcomes, junit_durations(report) if report else {}, seconds


class Lease(threading.Thread):
    """Renews the batch lease while it runs; notices a spot interruption warning."""

    def __init__(self, work, sk):
        super().__init__(daemon=True)
        self.work, self.sk = work, sk
        self.stop, self.lost = threading.Event(), False

    def run(self):
        while not self.stop.wait(queue.RENEW_SECONDS):
            if not self.work.renew(self.sk, aws.ConditionFailed):
                self.lost = True
                return


def interruption_noticed():
    try:
        return aws.imds_get("spot/instance-action") is not None
    except OSError:
        return False


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--run", required=True)
    parser.add_argument("--bucket", required=True)
    parser.add_argument("--table", default="plurx-fanout")
    parser.add_argument("--region", default="us-east-1")
    parser.add_argument("--archive-key", required=True)
    parser.add_argument("--archive-sha256", required=True)
    parser.add_argument("--listing-key", required=True)
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--cpus", type=int, default=rust_units.SHARD_CPUS, help="CPUs to pin tests to")
    parser.add_argument("--slot", type=int, default=0, help="this executor's slot on its VM")
    args = parser.parse_args(argv)

    boot = time.time()
    instance = f"{aws.imds_get('instance-id') or socket.gethostname()}-s{args.slot}"
    instance_type = aws.imds_get("instance-type") or "unknown"
    zone = aws.imds_get("placement/availability-zone") or "unknown"
    client = aws.Client(args.region, aws.CredentialSource())
    work = queue.Queue(client, args.table, args.run, executor=instance)
    LOGS.mkdir(parents=True, exist_ok=True)
    summary = {"instance": instance, "type": instance_type, "zone": zone, "run": args.run,
               "container_start": boot, "batches": [], "mode_fallback": False}

    STATE.mkdir(parents=True, exist_ok=True)
    archive = STATE / "archive.tar.zst"
    started = time.time()
    client.s3_get(args.bucket, args.archive_key, str(archive))
    digest = sha256_file(archive)
    rust_units.require(digest == args.archive_sha256,
                       f"archive digest {digest} is not the builder's {args.archive_sha256}")
    listing = json.loads(client.s3_get(args.bucket, args.listing_key))
    suites = rust_units.nextest_suites(listing)
    summary["fetch_seconds"] = time.time() - started
    log(f"{instance} ({instance_type}, {zone}): archive {digest[:12]} verified in {summary['fetch_seconds']:.1f}s")

    test_tmp = rust_units.use_checkout_test_tmp()
    rust_units.require_test_disk(test_tmp)
    rust_units.bound_cpus(args.cpus)
    runner = Runner(archive, args.threads)
    idle_since = None
    while True:
        if interruption_noticed():
            log("spot interruption notice: taking no more batches")
            summary["interrupted"] = time.time()
            break
        batch = work.claim(aws.ConditionFailed)
        if batch is None:
            counts = work.progress()
            if counts["pending"] == 0 and counts["leased"] == 0:
                log(f"queue empty: {counts}")
                break
            idle_since = idle_since or time.time()
            time.sleep(IDLE_POLL_SECONDS)
            continue
        if idle_since:
            summary.setdefault("idle_seconds", 0)
            summary["idle_seconds"] += time.time() - idle_since
            idle_since = None
        tests, attempt, sk = batch["tests"], batch["attempts"], batch["sk"]
        if batch.get("serial"):
            filters, extra = rust_units.filter_expressions(tests, {}), ["--run-ignored", "only", "--test-threads", "1"]
        else:
            filters, extra = rust_units.filter_expressions(tests, suites), ["--test-threads", str(args.threads)]
        lease = Lease(work, sk)
        lease.start()
        began = time.time()
        log_path = LOGS / f"{sk.replace('#', '-')}-a{attempt}.log"
        try:
            returncode, outcomes, durations, seconds = runner.run(filters, extra, log_path)
            error = None
        except rust_units.UnitsError as problem:
            returncode, outcomes, durations, seconds, error = -1, {}, {}, time.time() - began, str(problem)
        except CannotRun as problem:
            # Record nothing and leave the lease to lapse: another executor retries the batch, and
            # one that never runs anywhere becomes lost (its tests FAIL) after queue.MAX_ATTEMPTS.
            lease.stop.set()
            lease.join()
            log(f"{sk}: {problem}; this executor stops taking batches")
            summary["cannot_run"] = {"sk": sk, "error": str(problem)}
            try:
                client.s3_put(args.bucket, f"logs/{args.run}/{instance}/{log_path.name}", str(log_path), "text/plain")
            except aws.AwsError:
                pass
            break
        lease.stop.set()
        lease.join()
        planned = set(tests)
        # Only what nextest's report says: a test it never reported has no outcome and runs again
        # (validation.fanout.ci), rather than being recorded as a failure it never had.
        recorded = {t: o for t, o in outcomes.items() if t in planned}
        missing = sorted(planned - set(outcomes))
        extra_info = {"returncode": returncode, "nextest_seconds": round(seconds, 3), "error": error,
                      # The frame the CI job prints for this result is checked against these.
                      "evidence": [returncode, len(recorded), rust_units.evidence_digest(recorded)],
                      "missing": missing[:20], "missing_count": len(missing), "lease_lost": lease.lost,
                      "mode": "reuse" if runner.extracted and runner.reuse else "archive"}
        work.complete(batch, attempt, recorded, durations, began, time.time(), extra_info, aws.ConditionFailed)
        summary["batches"].append({"sk": sk, "attempt": attempt, "tests": len(tests), "seconds": round(seconds, 1),
                                   "failed": sum(v == "FAIL" for v in recorded.values()), "missing": len(missing),
                                   "returncode": returncode})
        summary["mode_fallback"] = not runner.reuse
        log(f"{sk} attempt {attempt}: {len(tests)} tests, {sum(v == 'PASS' for v in recorded.values())} passed "
            f"in {seconds:.0f}s (exit {returncode}{', ' + error if error else ''})")
        try:
            client.s3_put(args.bucket, f"logs/{args.run}/{instance}/{log_path.name}", str(log_path), "text/plain")
        except aws.AwsError as problem:
            log(f"log upload failed: {problem}")

    summary["finished"] = time.time()
    summary["aws_requests"] = dict(client.counts)
    client.s3_put(args.bucket, f"logs/{args.run}/{instance}/summary.json",
                  json.dumps(summary, indent=2).encode(), "application/json")
    log(f"done: {len(summary['batches'])} batches")
    return 0


if __name__ == "__main__":
    sys.exit(main())
