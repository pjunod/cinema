"""Run a fanned-out Rust unit plan on AWS spot VMs, as the plan's one shard job.

`python3 -m validation.rust_units plan --fanout` gives a plan that would need two or more shards
one shard instead (`"executor": "fanout"`). That shard job runs this in place of
`rust_units shard`:

    python3 -m validation.fanout.ci --archive target/rust-units/archive.tar.zst \
        --listing target/rust-units/listing.json

It puts the archive, listing and source in S3, publishes the plan's tests as batches to the
DynamoDB queue, and launches spot executor VMs (validation/fanout/executor.py) as one EC2 Fleet
sized to the plan and to the spot vCPUs other runs leave free. It waits for capacity rather than
failing: a run that cannot get VMs yet keeps its batches queued.

The job log stays the evidence. As each batch finishes, this prints one evidence frame for it in
`rust_units.logged_outcomes`'s format, built from the executors' recorded outcomes after
checking each result against the evidence digest its executor computed from nextest's report.
Every test appears in at most one frame, no checkpoint lines are printed, and a test nextest never
reported gets no outcome (it is missing, never a made-up failure). Failing tests' console output
is copied into the log, escaped, so test text cannot forge evidence. When every batch has
finished, the shard receipt is written exactly as `rust_units shard` writes it; when the
deadline passes first, nothing is written and the job fails, and the verdict claims the frames
already printed.

Credentials come from the environment (AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY, the stack's
plurx-fanout-ci user). RUST_UNITS_FANOUT_VCPU is the account's spot vCPU quota (default 32) and
RUST_UNITS_FANOUT_SLOTS the most executor slots one run asks for (default 8). Slots spot cannot
grant, for want of quota or capacity, are asked for on demand at once instead of waiting; only
when the on-demand quota is full too does the run wait for room.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

from validation import rust_units
from validation.fanout import aws, driver, queue

TESTS_PER_SLOT = 700          # about ten minutes of tests for one 4-vCPU slot
DEADLINE_SECONDS = 80 * 60    # inside the shard job's 90-minute timeout
POLL_SECONDS = 15
VM_DEADLINE_MINUTES = 85      # an executor VM powers itself off after this, whatever happens
FAILURE_LINES = 4000          # console lines of failing tests copied into the job log, at most
STATUS = re.compile(r"^\s+(PASS|FAIL|SIGSEGV|SIGABRT|SIGKILL|TIMEOUT|LEAK|SKIP|ABORT)\b.*\[\s*[0-9.]+s\]")


def log(message):
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def planned(plan):
    """(partitioned tests, serial tests) of the plan."""
    tests, serial = [], []
    for entry in plan["crates"].values():
        tests += entry["remaining"]
        serial += entry["serial"]
    return sorted(tests), sorted(serial)


def wanted_slots(tests, most):
    return max(1, min(most, math.ceil(tests / TESTS_PER_SLOT)))


def usable(result):
    """The result's outcomes when they match the evidence its executor recorded, else None."""
    outcomes = result.get("outcomes")
    evidence = result.get("evidence")
    if not isinstance(outcomes, dict) or not isinstance(evidence, list) or len(evidence) != 3:
        return None
    returncode, count, digest = evidence
    if count != len(outcomes) or digest != rust_units.evidence_digest(outcomes):
        return None
    try:
        rust_units.verify_exit(returncode, outcomes)
    except rust_units.UnitsError:
        return None
    return outcomes


def batch_outcomes(tests, results):
    """One batch's outcomes over all its usable results: a pass anywhere is a pass."""
    tests = set(tests)
    combined = {}
    for result in results:
        outcomes = usable(result) or {}
        for test, status in outcomes.items():
            if test in tests and combined.get(test) != "PASS":
                combined[test] = status
    return combined


def frame(outcomes):
    """Evidence lines `rust_units.logged_outcomes` accepts as one completed invocation."""
    if "FAIL" in outcomes.values():
        returncode = 100
    elif "PASS" in outcomes.values():
        returncode = 0
    else:
        returncode = 4
    lines = [rust_units.EVIDENCE_CASE + json.dumps([test, status], separators=(",", ":"))
             for test, status in sorted(outcomes.items())]
    lines.append(rust_units.EVIDENCE_END + json.dumps(
        [returncode, len(outcomes), rust_units.evidence_digest(outcomes)], separators=(",", ":")))
    return lines


def failure_output(console, failed):
    """Escaped console lines of the failing tests' sections of one batch log."""
    names = {test.split(" ", 1)[1] for test in failed}
    out, keep = [], False
    for line in console.splitlines():
        if STATUS.match(line):
            keep = line.lstrip().startswith(("FAIL", "SIG", "TIMEOUT", "ABORT")) and any(n in line for n in names)
        if keep:
            out.append("nextest: " + json.dumps(line))
    return out


def receipt(plan, outcomes):
    results = {}
    for crate in plan["crates"]:
        mine = {t: o for t, o in outcomes.items() if rust_units.crate_of(t.split(" ", 1)[0]) == crate}
        results[crate] = {"passed": sorted(t for t, o in mine.items() if o == "PASS"),
                          "failed": sorted(t for t, o in mine.items() if o == "FAIL"),
                          "skipped": sorted(t for t, o in mine.items() if o == "SKIP")}
    return {"schema": rust_units.SCHEMA, "producer": "validation.fanout.ci", "run": plan["run"],
            "index": 1, "shards": plan["shards"], "head": plan["head"],
            "job": rust_units.JOB_SHARD.format(index=1), "results": results}


def topup_slots(want, live, launched):
    return max(0, min(want - live, driver.REPLACE_FACTOR * want - launched))


def exact_types(types, slots):
    # A mixed-weight fleet can round up the last VM. Use one weight that
    # divides the request, keeping every family and zone at that size.
    weight = max(n for n in map(driver.slots_for, types) if slots % n == 0)
    return [t for t in types if driver.slots_for(t) == weight]


def fill(need, spot_room, launch):
    """Ask spot for the slots its quota has room for, then on demand for whatever spot did not grant.

    `launch(market, slots)` returns ([(instance id, slots)], errors). Waiting for spot quota or
    capacity costs a run more in time than on-demand VMs cost in money (about twice the spot price,
    for the minutes a run takes), so a run only waits when the on-demand quota is full as well.
    Returns [(market, slots asked, launched, errors)] for each market asked.
    """
    asked, granted = [], 0
    for market, slots in (("spot", min(need, spot_room)), ("on-demand", None)):
        if slots is None:
            slots = need - granted
        if slots <= 0:
            continue
        more, errors = launch(market, slots)
        granted += sum(n for _, n in more)
        asked.append((market, slots, more, errors))
        if market == "spot" and any(message.partition(":")[0] not in {
                "InsufficientInstanceCapacity", "InsufficientCapacity", "MaxSpotInstanceCountExceeded",
                "VcpuLimitExceeded", "UnfulfillableCapacity",
                "capacity-not-available", "instance-limit-exceeded"} for _, message in errors):
            break
    return asked


def compile_workspace(listing, here):
    """The checkout path the archive was compiled at, which must be this job's own checkout.

    The archive job lists the archive with `--workspace-remap .` from its checkout, so every suite's
    cwd is under the path it compiled at. Executor slots mount the source there, because tests that
    read the source tree use compiled-in paths that --workspace-remap does not move.
    """
    root = str(here).rstrip("/") + "/"
    cwds = {suite.get("cwd", "") for suite in listing.get("rust-suites", {}).values()}
    stray = sorted(c for c in cwds if not (c + "/").startswith(root))
    rust_units.require(bool(cwds) and not stray,
                       f"the archive was compiled outside this checkout ({root}): {stray[:3]}")
    return str(here)


class Run:
    def __init__(self, args, fanout=None, clock=time.time, sleep=time.sleep):
        self.args, self.clock, self.sleep = args, clock, sleep
        self.fanout = fanout or driver.Driver(args.results)
        self.client = self.fanout.client
        self.printed = set()
        self.outcomes = {}
        self.failure_lines = 0

    def upload(self, plan):
        archive = Path(self.args.archive)
        digest = sha256_file(archive)
        archive_key = f"archive/{digest}.tar.zst"
        if self.client.s3_head(driver.BUCKET, archive_key) is None:
            started = time.monotonic()
            self.client.s3_put(driver.BUCKET, archive_key, str(archive), "application/zstd")
            log(f"archive uploaded ({archive.stat().st_size / 1e6:.0f} MB) in {time.monotonic() - started:.0f}s")
        listing_key = f"build/ci-{plan['run']}/listing.json"
        self.client.s3_put(driver.BUCKET, listing_key, Path(self.args.listing).read_bytes(), "application/json")
        commit = subprocess.run(["git", "rev-parse", "HEAD"], stdout=subprocess.PIPE, text=True,
                                check=True).stdout.strip()
        source_key = f"source/{commit}.tar.gz"
        if self.client.s3_head(driver.BUCKET, source_key) is None:
            source = Path(self.args.results) / f"source-{commit}.tar.gz"
            subprocess.run(["git", "archive", "--format=tar.gz", "-o", str(source), commit], check=True)
            self.client.s3_put(driver.BUCKET, source_key, str(source), "application/gzip")
            source.unlink()
        return digest, archive_key, listing_key, source_key

    def free_slots(self):
        """Executor slots the spot quota has room for, after every live fan-out spot VM of any run."""
        live = self.fanout.instances({"tag:plurx-fanout": ["1"], "instance-state-name": ["pending", "running"]})
        used = sum(4 * driver.SIZE_SLOTS.get(i["type"].split(".", 1)[-1], 2) for i in live if i["lifecycle"] == "spot")
        return max(0, (self.args.quota_vcpu - used) // 4)

    def report_batches(self, work, rows):
        """Print the frame of every batch that finished since the last call."""
        done = [r for r in rows if r["state"] in ("done", "lost") and r["sk"] not in self.printed]
        if not done:
            return
        results = {}
        for result in work.results():
            index = result["sk"].split("#")[1]
            results.setdefault(f"batch#{index}", []).append(result)
        tests = {r["sk"]: r["tests"] for r in work.batches(with_tests=True)}
        for row in sorted(done, key=lambda r: r["sk"]):
            sk, mine = row["sk"], results.get(row["sk"], [])
            outcomes = batch_outcomes(tests[sk], mine)
            for result in mine:
                note = "" if usable(result) is not None else " (does not match its evidence: not used)"
                print(f"fan-out {sk} attempt {result['sk'].rsplit('#', 1)[1]} by {result.get('executor')}: "
                      f"exit {result.get('returncode')}, {len(result.get('outcomes') or {})} outcomes{note}")
            if row["state"] == "lost":
                print(f"::warning::fan-out {sk} was lost: {len(tests[sk])} tests have no outcome")
            unreported = sorted(set(tests[sk]) - set(outcomes))
            if unreported and row["state"] != "lost":
                print(f"::warning::fan-out {sk}: nextest reported no outcome for {len(unreported)} tests, "
                      f"e.g. {unreported[:3]}")
            if outcomes:
                print("\n".join(frame(outcomes)), flush=True)
            failed = sorted(t for t, o in outcomes.items() if o == "FAIL")
            if failed:
                self.print_failures(sk, mine, failed)
            self.outcomes.update(outcomes)
            self.printed.add(sk)

    def print_failures(self, sk, results, failed):
        budget = FAILURE_LINES - self.failure_lines
        if budget <= 0:
            return
        print(f"::group::fan-out {sk}: output of {len(failed)} failing tests")
        for result in results:
            attempt = result["sk"].rsplit("#", 1)[1]
            key = f"logs/{self.args.run}/{result.get('executor')}/{sk.replace('#', '-')}-a{attempt}.log"
            try:
                console = (self.client.s3_get(driver.BUCKET, key) or b"").decode("utf-8", "replace")
            except aws.AwsError as problem:
                print(f"fan-out log {key} unavailable: {problem}")
                continue
            lines = failure_output(console, failed)[:budget]
            print("\n".join(lines))
            self.failure_lines += len(lines)
            budget -= len(lines)
        print("::endgroup::", flush=True)

    def main(self):
        plan = rust_units.read_json(self.args.plan)
        rust_units.require(plan.get("executor") == "fanout" and plan["shards"] == 1,
                           "the plan is not a fan-out plan")
        tests, serial = planned(plan)
        listing = rust_units.read_json(self.args.listing)
        attempt = os.environ.get("GITHUB_RUN_ATTEMPT", "1")
        self.args.run = f"ci-{plan['run']}-{attempt}-{datetime.now(timezone.utc):%H%M%S}"
        started = self.clock()
        digest, archive_key, listing_key, source_key = self.upload(plan)
        batches = queue.make_batches(tests, serial)
        work = queue.Queue(self.client, driver.TABLE, self.args.run)
        work.publish({"commit": plan["head"], "archive": archive_key, "tests": len(tests) + len(serial),
                      "created": self.clock(), "ci_run": plan["run"]}, batches)
        want = wanted_slots(len(tests) + len(serial), self.args.slots)
        log(f"fan-out {self.args.run}: {len(tests) + len(serial)} tests in {len(batches)} batches, "
            f"up to {want} executor slots")
        script = driver.EXECUTOR_SCRIPT.format(
            rust_min_stack=driver.RUST_MIN_STACK, slot_cpus=4, slot_memory="auto",
            source_url=self.fanout.presign(source_key, hours=3), bucket=driver.BUCKET, baked=driver.BAKED_IMAGE,
            run=self.args.run, archive_key=archive_key, archive_sha256=digest, listing_key=listing_key,
            threads=4, deadline=VM_DEADLINE_MINUTES, workspace=compile_workspace(listing, Path.cwd()))
        types = driver.EXEC_TYPES.split(",")
        version = self.fanout.launch_version(driver.EXEC_TEMPLATE, self.fanout.image(), script, types[0])
        self.fanout.cleanups.append(lambda: self.client.ec2("DeleteLaunchTemplateVersions", {
            "LaunchTemplateName": driver.EXEC_TEMPLATE, "LaunchTemplateVersion.1": version}))
        self.fanout.cleanups.append(lambda: self.end_vms())
        subnets = self.fanout.exec_subnets()
        rust_units.require(subnets, "no fan-out executor subnets (is the plurx-fanout stack updated?)")
        per_vm, seen, launched, last_launch = {}, set(), 0, None
        while self.clock() - started < DEADLINE_SECONDS:
            rows = work.batches()
            self.report_batches(work, rows)
            if all(r["state"] in ("done", "lost") for r in rows):
                break
            live = {i["id"] for i in self.fanout.instances({"tag:plurx-fanout-run": [self.args.run],
                                                            "instance-state-name": ["pending", "running"]})}
            # A VM launched moments ago may not be listed yet: it counts until it has been seen and gone.
            seen |= live
            live_slots = sum(n for i, n in per_vm.items() if i in live or i not in seen)
            pending = sum(r["state"] == "pending" for r in rows)
            since = float("inf") if last_launch is None else self.clock() - last_launch
            if driver.wants_topup(live_slots, want, pending, launched, since):
                last_launch = self.clock()
                need = topup_slots(want, live_slots, launched)
                room = min(need, self.free_slots())
                if room <= 0:
                    log("spot quota is in use by other runs")
                launch = lambda market, slots: self.fanout.launch_fleet(  # noqa: E731
                    self.args.run, version, slots, exact_types(types, slots), subnets,
                    "price-capacity-optimized", market)
                for market, asked, more, errors in fill(need, room, launch):
                    per_vm.update(more)
                    launched += sum(n for _, n in more)
                    log(f"launched {sum(n for _, n in more)} of {asked} slots {market} on {len(more)} VMs "
                        f"({sum(per_vm.values())} so far)"
                        + (f"; refused: {sorted({e[1][:60] for e in errors})}" if errors and not more else ""))
            counts = {s: sum(r["state"] == s for r in rows) for s in queue.STATES}
            log(f"batches {counts}; slots live {live_slots}")
            self.sleep(POLL_SECONDS)
        else:
            log(f"fan-out did not finish in {DEADLINE_SECONDS // 60} minutes; the frames printed so far stand")
            return 1
        rust_units.write_json(rust_units.STATE / "shard" / "receipt.json", receipt(plan, self.outcomes))
        self.summary(started, per_vm)
        passed = sum(o == "PASS" for o in self.outcomes.values())
        failed = sum(o == "FAIL" for o in self.outcomes.values())
        print(f"fan-out: {passed} passed, {failed} failed, "
              f"{len(tests) + len(serial) - len(self.outcomes)} without an outcome "
              "(every required case needs a positive pass)")
        return 0

    def end_vms(self):
        left = [i["id"] for i in self.fanout.instances({"tag:plurx-fanout-run": [self.args.run],
                                                        "instance-state-name": ["pending", "running"]})]
        for start in range(0, len(left), 50):
            self.client.ec2("TerminateInstances", {f"InstanceId.{n + 1}": i for n, i in enumerate(left[start:start + 50])})
        if left:
            log(f"terminated {len(left)} executor VMs left running")

    def summary(self, started, per_vm):
        now = datetime.now(timezone.utc).isoformat()
        total, on_demand = 0.0, 0
        try:
            for info in self.fanout.instances({"tag:plurx-fanout-run": [self.args.run]}):
                cost = self.fanout.instance_cost(info, now, 60, 3000, 250)
                total += cost["total"]
                on_demand += info["lifecycle"] != "spot"
        except (aws.AwsError, KeyError, ValueError) as problem:
            log(f"cost estimate unavailable: {problem}")
            return
        log(f"fan-out took {self.clock() - started:.0f}s on {len(per_vm)} VMs "
            f"({sum(per_vm.values())} slots, {on_demand} VMs on demand); about ${total:.3f} of executor time")


def main(argv=None):
    parser = argparse.ArgumentParser(prog="python3 -m validation.fanout.ci", description=__doc__.split("\n")[0])
    parser.add_argument("--plan", default=str(rust_units.STATE / "plan.json"))
    parser.add_argument("--archive", required=True)
    parser.add_argument("--listing", required=True)
    parser.add_argument("--results", default=str(rust_units.STATE / "fanout"))
    parser.add_argument("--quota-vcpu", type=int, default=int(os.environ.get("RUST_UNITS_FANOUT_VCPU") or 32))
    parser.add_argument("--slots", type=int, default=int(os.environ.get("RUST_UNITS_FANOUT_SLOTS") or 8))
    args = parser.parse_args(argv)
    run = Run(args)
    try:
        return run.main()
    except rust_units.UnitsError as error:
        print(f"fan-out: {error}", file=sys.stderr)
        return 1
    finally:
        for cleanup in reversed(run.fanout.cleanups):
            try:
                cleanup()
            except aws.AwsError as problem:
                log(f"cleanup failed: {problem}")


if __name__ == "__main__":
    sys.exit(main())
