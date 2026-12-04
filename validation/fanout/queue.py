"""Work queue and results for the spot fan-out, in one DynamoDB table.

Every item of a run shares the partition key ``run#<run>``:

- ``meta``             the plan: archive digest, commit, totals, created time
- ``batch#<nnnnn>``    one batch: its tests, state (pending, leased, done, lost), owner, lease
                       expiry, attempts
- ``result#<nnnnn>#<attempt>``  what one attempt at a batch produced: outcome and duration per
                       test, executor, start and end

A claim is one conditional update: a batch is taken when it is pending, or when its lease has
expired. Lease expiry is judged by executor clocks; EC2 instances keep Amazon Time Sync, whose
skew is far below the lease length. A batch whose lease lapsed ``MAX_ATTEMPTS`` times is marked
lost and its tests count as failed ("executor lost"), so one batch that kills its executor cannot
loop forever.

Results are written once per attempt and never overwritten, so a re-leased batch whose first
executor was still alive leaves two results; the verdict takes PASS over FAIL for the same test
and reports such tests as flaky (a test only has to pass once).
"""

from __future__ import annotations

import json
import time
from dataclasses import dataclass

MAX_ATTEMPTS = 3
LEASE_SECONDS = 120
RENEW_SECONDS = 30
TTL_SECONDS = 14 * 24 * 3600
STATES = ("pending", "leased", "done", "lost")


# --------------------------------------------------------------------------
# DynamoDB attribute values


def marshal(value):
    if value is None:
        return {"NULL": True}
    if isinstance(value, bool):
        return {"BOOL": value}
    if isinstance(value, (int, float)):
        return {"N": repr(value) if isinstance(value, float) else str(value)}
    if isinstance(value, str):
        return {"S": value}
    if isinstance(value, (list, tuple)):
        return {"L": [marshal(v) for v in value]}
    if isinstance(value, dict):
        return {"M": {k: marshal(v) for k, v in value.items()}}
    raise TypeError(f"cannot store {type(value).__name__} in DynamoDB")


def unmarshal(attribute):
    (kind, value), = attribute.items()
    if kind == "NULL":
        return None
    if kind == "BOOL":
        return value
    if kind == "N":
        number = float(value)
        return int(number) if number.is_integer() and "." not in value and "e" not in value.lower() else number
    if kind == "S":
        return value
    if kind == "L":
        return [unmarshal(v) for v in value]
    if kind == "M":
        return {k: unmarshal(v) for k, v in value.items()}
    if kind == "SS":
        return list(value)
    raise TypeError(f"unknown DynamoDB attribute type {kind}")


def item(values):
    return {k: marshal(v) for k, v in values.items()}


def plain(stored):
    return {k: unmarshal(v) for k, v in stored.items()}


def partition(run):
    return f"run#{run}"


def batch_key(index):
    return f"batch#{index:05d}"


# --------------------------------------------------------------------------
# Batches


@dataclass(frozen=True)
class Batch:
    index: int
    tests: tuple[str, ...]
    serial: bool = False
    expected_seconds: float = 0.0


def make_batches(tests, serial=(), durations=None, target_seconds=None, batch_size=100):
    """Split `tests` into batches, longest expected work first.

    With durations (seconds per test id, from an earlier run) tests are packed into batches of
    about `target_seconds` of serial test time, longest tests first, so the slow ones start
    early and the tail is short. Without them, tests are dealt out in turn into batches of about
    `batch_size`, which spreads each crate's slow tests across batches. Serial tests (run alone,
    one thread) form their own batch, first.
    """
    tests = sorted(tests)
    batches = []
    if serial:
        batches.append(Batch(0, tuple(sorted(serial)), True,
                             sum((durations or {}).get(t, 0.0) for t in serial)))
    if not tests:
        return batches
    if durations:
        known = [durations[t] for t in tests if t in durations]
        fallback = sorted(known)[len(known) // 2] if known else 1.0
        cost = {t: durations.get(t, fallback) for t in tests}
        target = target_seconds or max(cost.values())
        current, spent = [], 0.0
        groups = []
        for test in sorted(tests, key=lambda t: (-cost[t], t)):
            if current and spent + cost[test] > target:
                groups.append((current, spent))
                current, spent = [], 0.0
            current.append(test)
            spent += cost[test]
        if current:
            groups.append((current, spent))
        groups.sort(key=lambda g: -g[1])
    else:
        count = max(1, -(-len(tests) // batch_size))
        dealt = [tests[i::count] for i in range(count)]
        groups = [(group, 0.0) for group in dealt]
    start = len(batches)
    for offset, (group, spent) in enumerate(groups):
        batches.append(Batch(start + offset, tuple(sorted(group)), False, spent))
    return batches


# --------------------------------------------------------------------------
# The table


class Queue:
    def __init__(self, client, table, run, executor="driver", clock=time.time):
        self.client, self.table, self.run, self.executor, self.clock = client, table, run, executor, clock

    def _call(self, op, payload):
        return self.client.dynamodb(op, {"TableName": self.table, **payload})

    def publish(self, meta, batches):
        """Write the plan: one meta item and every batch, pending."""
        expires = int(self.clock()) + TTL_SECONDS
        rows = [item({"pk": partition(self.run), "sk": "meta", "ttl": expires,
                      "batches": len(batches), **meta})]
        for batch in batches:
            rows.append(item({"pk": partition(self.run), "sk": batch_key(batch.index), "ttl": expires,
                              "state": "pending", "attempts": 0, "tests": list(batch.tests),
                              "serial": batch.serial, "expected": round(batch.expected_seconds, 3)}))
        for start in range(0, len(rows), 25):
            pending = {self.table: [{"PutRequest": {"Item": row}} for row in rows[start:start + 25]]}
            for attempt in range(8):
                answer = self.client.dynamodb("BatchWriteItem", {"RequestItems": pending})
                pending = answer.get("UnprocessedItems") or {}
                if not pending:
                    break
                time.sleep(min(2 ** attempt * 0.1, 3))
            else:
                raise RuntimeError("DynamoDB did not accept every plan item")

    def meta(self):
        answer = self._call("GetItem", {"Key": item({"pk": partition(self.run), "sk": "meta"}),
                                        "ConsistentRead": True})
        return plain(answer["Item"]) if "Item" in answer else None

    def _query(self, prefix, projection=None):
        payload = {"KeyConditionExpression": "pk = :pk AND begins_with(sk, :prefix)",
                   "ExpressionAttributeValues": item({":pk": partition(self.run), ":prefix": prefix}),
                   "ConsistentRead": True}
        if projection:
            payload["ProjectionExpression"] = ", ".join(f"#{p}" for p in projection)
            payload["ExpressionAttributeNames"] = {f"#{p}": p for p in projection}
        rows = []
        while True:
            answer = self._call("Query", payload)
            rows += [plain(r) for r in answer.get("Items", [])]
            if "LastEvaluatedKey" not in answer:
                return rows
            payload["ExclusiveStartKey"] = answer["LastEvaluatedKey"]

    def batches(self, with_tests=False):
        fields = None if with_tests else ["sk", "state", "owner", "lease_until", "attempts", "expected", "serial"]
        return self._query("batch#", fields)

    def results(self):
        return self._query("result#")

    def claim(self, condition_failed):
        """Take the next batch: pending ones in plan order, then expired leases.

        Returns the claimed batch as a dict (with its tests and attempt number), or None when
        nothing is claimable right now. `condition_failed` is the exception class the client
        raises when a conditional write loses a race.
        """
        now = self.clock()
        rows = self.batches()
        pending = [r for r in rows if r["state"] == "pending"]
        expired = [r for r in rows if r["state"] == "leased" and r.get("lease_until", 0) < now]
        for row in sorted(pending, key=lambda r: r["sk"]) + sorted(expired, key=lambda r: r["lease_until"]):
            if row["state"] == "leased" and row.get("attempts", 0) >= MAX_ATTEMPTS:
                self._lose(row, now, condition_failed)
                continue
            try:
                answer = self._call("UpdateItem", {
                    "Key": item({"pk": partition(self.run), "sk": row["sk"]}),
                    "UpdateExpression": ("SET #state = :leased, #owner = :me, lease_until = :until, "
                                         "claimed_at = :now ADD attempts :one"),
                    "ConditionExpression": ("#state = :pending OR (#state = :leased AND lease_until < :now)"),
                    "ExpressionAttributeNames": {"#state": "state", "#owner": "owner"},
                    "ExpressionAttributeValues": item({":leased": "leased", ":pending": "pending",
                                                       ":me": self.executor, ":until": now + LEASE_SECONDS,
                                                       ":now": now, ":one": 1}),
                    "ReturnValues": "ALL_NEW"})
            except condition_failed:
                continue
            return plain(answer["Attributes"])
        return None

    def _lose(self, row, now, condition_failed):
        try:
            self._call("UpdateItem", {
                "Key": item({"pk": partition(self.run), "sk": row["sk"]}),
                "UpdateExpression": "SET #state = :lost, lost_at = :now",
                "ConditionExpression": "#state = :leased AND lease_until < :now",
                "ExpressionAttributeNames": {"#state": "state"},
                "ExpressionAttributeValues": item({":lost": "lost", ":leased": "leased", ":now": now})})
        except condition_failed:
            pass

    def renew(self, sk, condition_failed):
        """Extend our lease; False when the batch is no longer ours."""
        now = self.clock()
        try:
            self._call("UpdateItem", {
                "Key": item({"pk": partition(self.run), "sk": sk}),
                "UpdateExpression": "SET lease_until = :until",
                "ConditionExpression": "#state = :leased AND #owner = :me",
                "ExpressionAttributeNames": {"#state": "state", "#owner": "owner"},
                "ExpressionAttributeValues": item({":until": now + LEASE_SECONDS, ":leased": "leased",
                                                   ":me": self.executor})})
            return True
        except condition_failed:
            return False

    def complete(self, batch, attempt, outcomes, durations, started, ended, extra, condition_failed):
        """Record this attempt's results, then mark the batch done if we still hold it."""
        index = batch["sk"].split("#", 1)[1]
        self._call("PutItem", {"Item": item({
            "pk": partition(self.run), "sk": f"result#{index}#{attempt}", "ttl": int(self.clock()) + TTL_SECONDS,
            "executor": self.executor, "outcomes": outcomes,
            "durations": {t: round(d, 3) for t, d in durations.items()},
            "started": started, "ended": ended, **extra}),
            # Written once: an attempt's result is never replaced.
            "ConditionExpression": "attribute_not_exists(sk)"})
        try:
            self._call("UpdateItem", {
                "Key": item({"pk": partition(self.run), "sk": batch["sk"]}),
                "UpdateExpression": "SET #state = :done, done_at = :now",
                "ConditionExpression": "#owner = :me AND #state = :leased",
                "ExpressionAttributeNames": {"#state": "state", "#owner": "owner"},
                "ExpressionAttributeValues": item({":done": "done", ":now": self.clock(), ":me": self.executor,
                                                   ":leased": "leased"})})
        except condition_failed:
            pass  # another executor took it over after our lease lapsed; both results stand

    def progress(self):
        counts = {state: 0 for state in STATES}
        for row in self.batches():
            counts[row["state"]] = counts.get(row["state"], 0) + 1
        return counts


# --------------------------------------------------------------------------
# Verdict


def verdict(planned, batches, results):
    """Every planned test's outcome from the results, with lost batches as failures.

    Returns (outcomes, problems) where outcomes maps test -> PASS/FAIL/SKIP and problems lists
    what keeps the run incomplete or unexpected. PASS wins over FAIL for the same test (it was
    re-run after a lapsed lease); such tests are reported as flaky.
    """
    planned = set(planned)
    seen = {}
    for result in results:
        for test, outcome in result["outcomes"].items():
            seen.setdefault(test, set()).add(outcome)
    for batch in batches:
        if batch["state"] == "lost":
            for test in batch.get("tests", []):
                seen.setdefault(test, set()).add("LOST")
    outcomes, flaky, problems = {}, [], []
    for test in sorted(planned):
        found = seen.get(test)
        if not found:
            problems.append(f"no result: {test}")
            continue
        if "PASS" in found:
            outcomes[test] = "PASS"
            if found & {"FAIL", "LOST"}:
                flaky.append(test)
        elif found & {"FAIL", "LOST"}:
            outcomes[test] = "FAIL"
        else:
            outcomes[test] = sorted(found)[0]
    unexpected = sorted(set(seen) - planned)
    if unexpected:
        problems.append(f"{len(unexpected)} results for tests outside the plan, e.g. {unexpected[:3]}")
    return outcomes, flaky, problems


def dumps(value):
    return json.dumps(value, indent=2, sort_keys=True)
