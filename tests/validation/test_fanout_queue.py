"""Queue, batching and verdict rules of the spot fan-out (validation/fanout/queue.py)."""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from validation.fanout import queue  # noqa: E402


class Lost(Exception):
    pass


class FakeDynamo:
    """Just enough DynamoDB for the queue's own expressions, with real conditional semantics."""

    def __init__(self):
        self.rows = {}

    def dynamodb(self, op, payload):
        if op == "BatchWriteItem":
            for requests in payload["RequestItems"].values():
                for request in requests:
                    row = queue.plain(request["PutRequest"]["Item"])
                    self.rows[(row["pk"], row["sk"])] = row
            return {}
        if op == "PutItem":
            row = queue.plain(payload["Item"])
            self.rows[(row["pk"], row["sk"])] = row
            return {}
        if op == "GetItem":
            key = queue.plain(payload["Key"])
            row = self.rows.get((key["pk"], key["sk"]))
            return {"Item": queue.item(row)} if row else {}
        if op == "Query":
            values = queue.plain(payload["ExpressionAttributeValues"])
            rows = [r for (pk, sk), r in sorted(self.rows.items())
                    if pk == values[":pk"] and sk.startswith(values[":prefix"])]
            return {"Items": [queue.item(r) for r in rows]}
        if op == "UpdateItem":
            key = queue.plain(payload["Key"])
            row = self.rows[(key["pk"], key["sk"])]
            v = queue.plain(payload["ExpressionAttributeValues"])
            condition = payload["ConditionExpression"]
            if condition.startswith("#state = :pending"):        # claim
                ok = row["state"] == "pending" or (row["state"] == "leased" and row["lease_until"] < v[":now"])
                if not ok:
                    raise Lost()
                row.update(state="leased", owner=v[":me"], lease_until=v[":until"], claimed_at=v[":now"],
                           attempts=row.get("attempts", 0) + 1)
                return {"Attributes": queue.item(row)}
            if condition == "#state = :leased AND lease_until < :now":   # lose
                if not (row["state"] == "leased" and row["lease_until"] < v[":now"]):
                    raise Lost()
                row.update(state="lost", lost_at=v[":now"])
                return {}
            if condition == "#state = :leased AND #owner = :me":         # renew
                if not (row["state"] == "leased" and row["owner"] == v[":me"]):
                    raise Lost()
                row["lease_until"] = v[":until"]
                return {}
            if condition == "#owner = :me AND #state = :leased":         # complete
                if not (row["state"] == "leased" and row["owner"] == v[":me"]):
                    raise Lost()
                row.update(state="done", done_at=v[":now"])
                return {}
        raise AssertionError(f"unexpected call {op} {payload}")


class Clock:
    def __init__(self, now=1000.0):
        self.now = now

    def __call__(self):
        return self.now


def make_queue(table, name, clock):
    return queue.Queue(table, "plurx-fanout", "r1", executor=name, clock=clock)


class MarshalTest(unittest.TestCase):
    def test_round_trip(self):
        value = {"a": 1, "b": 2.5, "c": "x", "d": [1, "y", None], "e": {"f": True}}
        self.assertEqual(queue.plain(queue.item(value)), value)


class BatchTest(unittest.TestCase):
    def test_without_durations_tests_are_dealt_in_turn(self):
        tests = [f"bin t{i:03d}" for i in range(250)]
        batches = queue.make_batches(tests, batch_size=100)
        self.assertEqual(len(batches), 3)
        self.assertEqual(sorted(t for b in batches for t in b.tests), sorted(tests))
        self.assertEqual(batches[0].tests[:2], ("bin t000", "bin t003"))

    def test_with_durations_slow_tests_lead_and_batches_fit_the_target(self):
        tests = ["b slow", "b mid", "b a", "b b", "b c"]
        durations = {"b slow": 90.0, "b mid": 40.0, "b a": 10.0, "b b": 10.0, "b c": 10.0}
        batches = queue.make_batches(tests, durations=durations, target_seconds=60)
        self.assertEqual(batches[0].tests, ("b slow",))
        self.assertEqual(sorted(t for b in batches for t in b.tests), sorted(tests))
        self.assertTrue(all(b.expected_seconds <= 90 for b in batches))
        self.assertEqual([b.index for b in batches], list(range(len(batches))))

    def test_serial_tests_get_their_own_first_batch(self):
        batches = queue.make_batches(["b x"], serial=["b s1", "b s2"])
        self.assertTrue(batches[0].serial)
        self.assertEqual(batches[0].tests, ("b s1", "b s2"))
        self.assertFalse(batches[1].serial)


class QueueTest(unittest.TestCase):
    def setUp(self):
        self.table, self.clock = FakeDynamo(), Clock()
        driver = make_queue(self.table, "driver", self.clock)
        driver.publish({"archive": "abc"}, queue.make_batches([f"b t{i}" for i in range(4)], batch_size=2))
        self.a = make_queue(self.table, "exec-a", self.clock)
        self.b = make_queue(self.table, "exec-b", self.clock)

    def test_two_executors_take_different_batches_then_nothing_is_left(self):
        first, second = self.a.claim(Lost), self.b.claim(Lost)
        self.assertNotEqual(first["sk"], second["sk"])
        self.assertIsNone(self.a.claim(Lost))

    def test_an_expired_lease_is_taken_over_and_both_results_stand(self):
        first = self.a.claim(Lost)
        self.b.claim(Lost)
        self.clock.now += queue.LEASE_SECONDS + 1
        retaken = self.b.claim(Lost)
        self.assertEqual(retaken["sk"], first["sk"])
        self.assertEqual(retaken["attempts"], 2)
        self.assertFalse(self.a.renew(first["sk"], Lost))
        self.a.complete(first, 1, {t: "FAIL" for t in first["tests"]}, {}, 0, 1, {}, Lost)
        self.b.complete(retaken, 2, {t: "PASS" for t in retaken["tests"]}, {}, 0, 1, {}, Lost)
        batches = {r["sk"]: r for r in self.b.batches()}
        self.assertEqual(batches[first["sk"]]["state"], "done")
        outcomes, flaky, problems = queue.verdict(first["tests"], self.b.batches(True), self.b.results())
        self.assertEqual(set(outcomes.values()), {"PASS"})
        self.assertEqual(sorted(flaky), sorted(first["tests"]))
        self.assertEqual(problems, [])

    def test_renewing_keeps_the_batch(self):
        claimed = self.a.claim(Lost)
        self.b.claim(Lost)
        self.clock.now += queue.LEASE_SECONDS - 5
        self.assertTrue(self.a.renew(claimed["sk"], Lost))
        self.clock.now += 10
        retaken = self.b.claim(Lost)  # b's own unrenewed lease has lapsed; a's has not
        self.assertNotEqual(retaken["sk"], claimed["sk"])
        self.assertIsNone(self.b.claim(Lost))

    def test_a_batch_that_keeps_losing_its_executor_is_marked_lost(self):
        sks = set()
        for _ in range(queue.MAX_ATTEMPTS):
            claimed = self.a.claim(Lost)
            other = self.b.claim(Lost)
            sks.add(claimed["sk"])
            self.clock.now += queue.LEASE_SECONDS + 1
        self.assertIsNone(self.a.claim(Lost))
        states = {r["sk"]: r["state"] for r in self.a.batches()}
        self.assertEqual(set(states.values()), {"lost"})
        planned = [t for r in self.a.batches(True) for t in r["tests"]]
        outcomes, flaky, problems = queue.verdict(planned, self.a.batches(True), self.a.results())
        self.assertEqual(set(outcomes.values()), {"FAIL"})
        self.assertEqual(problems, [])
        self.assertTrue(other)

    def test_progress_counts_states(self):
        self.a.claim(Lost)
        self.assertEqual(self.a.progress(), {"pending": 1, "leased": 1, "done": 0, "lost": 0})


class VerdictTest(unittest.TestCase):
    def test_missing_and_unplanned_results_are_problems(self):
        results = [{"outcomes": {"b x": "PASS", "b stray": "PASS"}}]
        outcomes, flaky, problems = queue.verdict(["b x", "b y"], [], results)
        self.assertEqual(outcomes, {"b x": "PASS"})
        self.assertEqual(len(problems), 2)


if __name__ == "__main__":
    unittest.main()
