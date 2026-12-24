"""The rust-units CI job's AWS fan-out (validation/fanout/ci.py): its evidence and its receipt."""

import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from validation import rust_units as ru  # noqa: E402
from validation.fanout import ci, driver  # noqa: E402

A, B, C = "app::bin/app tests::a", "app::bin/app tests::b", "core tests::c"


def result(outcomes, returncode=None, executor="i-1-s0", attempt=1, index="00000", tamper=None):
    if returncode is None:
        returncode = 100 if "FAIL" in outcomes.values() else 0 if "PASS" in outcomes.values() else 4
    evidence = [returncode, len(outcomes), ru.evidence_digest(outcomes)]
    stored = dict(tamper or outcomes)
    return {"sk": f"result#{index}#{attempt}", "executor": executor, "returncode": returncode,
            "outcomes": stored, "evidence": evidence}


class EvidenceTest(unittest.TestCase):
    def test_a_printed_frame_is_what_logged_outcomes_proves(self):
        outcomes = {A: "PASS", B: "FAIL", C: "PASS"}
        log = "\n".join(["2026-12-03T21:00:00.000Z noise"] + ci.frame(outcomes))
        self.assertEqual(ru.logged_outcomes(log), outcomes)

    def test_frames_of_disjoint_batches_add_up(self):
        log = "\n".join(ci.frame({A: "PASS"}) + ci.frame({B: "PASS", C: "FAIL"}))
        self.assertEqual(ru.logged_outcomes(log), {A: "PASS", B: "PASS", C: "FAIL"})

    def test_an_all_skipped_or_empty_frame_is_valid(self):
        self.assertEqual(ru.logged_outcomes("\n".join(ci.frame({}))), {})

    def test_a_result_that_does_not_match_its_evidence_is_not_used(self):
        self.assertEqual(ci.usable(result({A: "PASS"})), {A: "PASS"})
        self.assertIsNone(ci.usable(result({A: "FAIL"}, tamper={A: "PASS"})))
        self.assertIsNone(ci.usable(result({A: "PASS"}, returncode=100)))
        self.assertIsNone(ci.usable({"sk": "result#00000#1", "outcomes": {A: "PASS"}}))

    def test_a_pass_in_any_attempt_wins_and_unreported_tests_get_nothing(self):
        first = result({A: "FAIL", B: "PASS"}, attempt=1)
        second = result({A: "PASS"}, attempt=2)
        self.assertEqual(ci.batch_outcomes([A, B, C], [first, second]), {A: "PASS", B: "PASS"})

    def test_outcomes_outside_the_batch_are_ignored(self):
        self.assertEqual(ci.batch_outcomes([A], [result({A: "PASS", C: "PASS"})]), {A: "PASS"})

    def test_failure_output_is_escaped_so_test_text_cannot_forge_evidence(self):
        console = "\n".join([
            "        PASS [   0.010s] app::bin/app tests::b",
            "        FAIL [   1.500s] app::bin/app tests::a",
            "--- STDOUT:",
            ru.EVIDENCE_CASE + json.dumps([C, "PASS"]),
            ru.EVIDENCE_END + json.dumps([0, 1, "x"]),
            "        PASS [   0.020s] core tests::c",
            "after the next status line",
        ])
        lines = ci.failure_output(console, [A])
        self.assertEqual(len(lines), 4)
        self.assertTrue(all(line.startswith("nextest: ") for line in lines))
        self.assertEqual(ru.logged_outcomes("\n".join(lines)), {})


class ReceiptTest(unittest.TestCase):
    def plan(self):
        return {"schema": ru.SCHEMA, "run": 7, "head": "h" * 40, "base": "b" * 40, "shards": 1,
                "executor": "fanout", "archive": {"bytes": 5, "sha256": "d" * 64},
                "crates": {"app": {"remaining": [A, B], "serial": [], "adopted": []},
                           "core": {"remaining": [C], "serial": [], "adopted": []}}}

    def test_the_receipt_is_the_one_the_verdict_collects(self):
        plan = self.plan()
        made = ci.receipt(plan, {A: "PASS", B: "FAIL", C: "PASS"}, "d" * 64)
        self.assertEqual(made["archive"], "d" * 64)
        outcome, problems = ru.collect(plan, [made])
        self.assertEqual(problems, [])
        self.assertEqual(outcome, {A: "passed", B: "failed", C: "passed"})

    def test_a_test_without_an_outcome_keeps_the_run_incomplete(self):
        plan = self.plan()
        _, problems = ru.collect(plan, [ci.receipt(plan, {A: "PASS", B: "PASS"}, "d" * 64)])
        self.assertEqual(len(problems), 1)
        self.assertIn("did not run", problems[0])

    def test_an_archive_the_plan_does_not_state_is_never_uploaded(self):
        with tempfile.TemporaryDirectory() as directory:
            archive = Path(directory) / "archive.tar.zst"
            archive.write_bytes(b"built")
            plan = {"run": 7, "archive": ru.archive_identity(archive)}
            archive.write_bytes(b"other")
            client = mock.Mock()
            run = ci.Run(SimpleNamespace(archive=str(archive), listing="unread", results=directory),
                         fanout=SimpleNamespace(client=client))
            with self.assertRaisesRegex(ru.UnitsError, "the archive's SHA-256 is"):
                run.upload(plan)
            with self.assertRaisesRegex(ru.UnitsError, "does not state its archive"):
                run.upload({"run": 7})
            self.assertEqual(client.mock_calls, [])

    def test_slots_follow_the_test_count_up_to_the_cap(self):
        self.assertEqual(ci.wanted_slots(100, 8), 1)
        self.assertEqual(ci.wanted_slots(10445, 8), 8)
        self.assertEqual(ci.wanted_slots(10445, 40), 15)


class WorkspaceTest(unittest.TestCase):
    def listing(self, *cwds):
        return {"rust-suites": {f"s{i}": {"cwd": cwd} for i, cwd in enumerate(cwds)}}

    def test_slots_mount_the_source_where_the_archive_was_compiled(self):
        listing = self.listing("/workspace/noirr/plurx/crates/plurx-core", "/workspace/noirr/plurx/crates/plurxd")
        self.assertEqual(ci.compile_workspace(listing, Path("/workspace/noirr/plurx")), "/workspace/noirr/plurx")

    def test_an_archive_compiled_elsewhere_is_refused(self):
        for listing in (self.listing("/work/src/crates/plurx-core"), self.listing("/workspace/noirr/plurx2/crates/a"),
                        self.listing()):
            with self.subTest(listing), self.assertRaises(ru.UnitsError):
                ci.compile_workspace(listing, Path("/workspace/noirr/plurx"))


class FillTest(unittest.TestCase):
    def launcher(self, grants):
        calls = []

        def launch(market, slots):
            calls.append((market, slots))
            granted = min(slots, grants.get(market, 0))
            return [(f"i-{market}-{n}", 1) for n in range(granted)], [] if granted else [("fleet", "InsufficientInstanceCapacity: refused")]
        return launch, calls

    def test_last_replacement_slot_limits_both_markets(self):
        launch, calls = self.launcher({"on-demand": 8})
        ci.fill(ci.topup_slots(8, 0, 15), 8, launch)
        self.assertEqual(calls, [("spot", 1), ("on-demand", 1)])
        self.assertEqual(ci.topup_slots(8, 0, 16), 0)
        self.assertEqual(ci.topup_slots(8, 7, 8), 1)

    def test_fleet_weights_cannot_round_up_the_last_vm(self):
        for slots in range(1, 17):
            types = ci.exact_types(driver.EXEC_TYPES.split(","), slots)
            weights = {driver.slots_for(t) for t in types}
            self.assertEqual(len(weights), 1)
            self.assertEqual(slots % weights.pop(), 0)

    def test_configuration_failure_does_not_buy_on_demand(self):
        def refused(market, slots):
            self.assertEqual(market, "spot")
            return [], [("fleet", "UnauthorizedOperation: denied")]
        self.assertEqual(len(ci.fill(8, 8, refused)), 1)

    def test_spot_takes_what_its_quota_allows_and_on_demand_the_rest(self):
        launch, calls = self.launcher({"spot": 8, "on-demand": 8})
        asked = ci.fill(8, 3, launch)
        self.assertEqual(calls, [("spot", 3), ("on-demand", 5)])
        self.assertEqual(sum(len(more) for _, _, more, _ in asked), 8)

    def test_slots_spot_refuses_for_capacity_go_on_demand(self):
        launch, calls = self.launcher({"spot": 1, "on-demand": 8})
        ci.fill(6, 6, launch)
        self.assertEqual(calls, [("spot", 6), ("on-demand", 5)])

    def test_no_on_demand_when_spot_grants_everything(self):
        launch, calls = self.launcher({"spot": 8})
        ci.fill(4, 8, launch)
        self.assertEqual(calls, [("spot", 4)])

    def test_a_full_spot_quota_goes_straight_to_on_demand(self):
        launch, calls = self.launcher({"on-demand": 2})
        asked = ci.fill(4, 0, launch)
        self.assertEqual(calls, [("on-demand", 4)])
        self.assertEqual(len(asked[0][2]), 2)   # the on-demand quota's room; the run waits for the rest


class SpotRoomTest(unittest.TestCase):
    def test_on_demand_vms_leave_the_spot_quota_alone(self):
        from types import SimpleNamespace
        run = ci.Run.__new__(ci.Run)
        run.args = SimpleNamespace(quota_vcpu=32)
        run.fanout = SimpleNamespace(instances=lambda filters: [
            {"type": "m7a.4xlarge", "lifecycle": "spot"}, {"type": "c6a.4xlarge", "lifecycle": "on-demand"}])
        self.assertEqual(run.free_slots(), 4)   # (32 - 16 spot vCPUs) / 4


class HarnessTest(unittest.TestCase):
    def test_no_executor_starts_from_an_ami_baked_from_another_image(self):
        workflow = (ROOT / ".forgejo" / "workflows" / "rust-units.yml").read_text()
        pinned = set(re.findall(r"noirr/plurx-ci@sha256:[0-9a-f]{64}", workflow))
        self.assertEqual(pinned, {driver.CI_IMAGE})
        # The record says what its AMI was baked from. The pin may move ahead of it
        # while the fan-out is off; then every launch refuses until a new bake.
        committed = json.loads(driver.IMAGE_FILE.read_text())
        self.assertRegex(committed["ci_image"], r"^noirr/plurx-ci@sha256:[0-9a-f]{64}$")
        self.assertRegex(committed["image"], r"^ami-[0-9a-f]+$")
        fanout = driver.Driver.__new__(driver.Driver)
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch.object(driver, "IMAGE_FILE", Path(directory) / "executor-image.json"):
            driver.IMAGE_FILE.write_text(json.dumps({**committed, "ci_image": driver.CI_IMAGE}))
            self.assertEqual(fanout.image(), committed["image"])
            driver.IMAGE_FILE.write_text(json.dumps({**committed, "ci_image": "noirr/plurx-ci@sha256:" + "0" * 64}))
            with self.assertRaisesRegex(SystemExit, "was baked from"):
                fanout.image()
        for path in ("driver.py", "ci.py"):
            source = (ROOT / "validation" / "fanout" / path).read_text()
            self.assertEqual(source.count("IMAGE_FILE.read_text"), int(path == "driver.py"))

    def test_the_fanout_code_is_in_every_crate_key(self):
        self.assertIn('"validation/fanout/**"', (ROOT / "validation" / "rust-unit-inputs.toml").read_text())

    def test_only_a_plan_of_two_or_more_shards_fans_out(self):
        workflow = (ROOT / ".forgejo" / "workflows" / "rust-units.yml").read_text()
        self.assertIn("vars.RUST_UNITS_FANOUT == 'aws'", workflow)
        self.assertIn("python3 -m validation.fanout.ci", workflow)


if __name__ == "__main__":
    unittest.main()
