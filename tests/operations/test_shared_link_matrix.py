"""Offline tests for the disposable netem recipe and playback verdicts."""
import importlib.machinery
import importlib.util
import json
from pathlib import Path
import unittest
from unittest.mock import Mock, call, patch


ROOT = Path(__file__).resolve().parents[2]
LOADER = importlib.machinery.SourceFileLoader("shared_link_matrix", str(ROOT / "scripts" / "shared-link-matrix"))
matrix = importlib.util.module_from_spec(importlib.util.spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(matrix)
ENDS = (("source", "peer-a"), ("receiver", "peer-b"))


class LinkTests(unittest.TestCase):
    def test_matrix_covers_all_titles_and_rates(self):
        self.assertEqual(len(matrix.CASES), 9)
        for title in ("dv80", "hdr50", "sdr9"):
            self.assertEqual([rate for name, rate in matrix.CASES if name == title], [20, 50, 100])

    def test_existing_queue_and_host_namespace_are_rejected_before_add(self):
        with patch.object(matrix.os, "stat", side_effect=[Mock(st_ino=1), Mock(st_ino=1)]), \
                patch.object(matrix, "namespace_command") as command:
            with self.assertRaises(ValueError), matrix.shaped(ENDS, 20):
                self.fail("host namespace accepted")
            command.assert_not_called()

        with patch.object(matrix.os, "stat", side_effect=[Mock(st_ino=1), Mock(st_ino=2)]), \
                patch.object(matrix, "namespace_command") as command:
            command.return_value = json.dumps([dict(linkinfo={"info_kind": "veth"}, qdisc="fq")])
            with self.assertRaises(ValueError), matrix.shaped(ENDS, 20):
                self.fail("existing queue replaced")
            self.assertEqual(command.call_count, 1)

    def test_partial_setup_removes_only_first_queue(self):
        with patch.object(matrix, "inspect_pair"), patch.object(matrix, "tc") as tc:
            tc.side_effect = [None, RuntimeError("second queue busy"), None]
            with self.assertRaisesRegex(RuntimeError, "second queue busy"), matrix.shaped(ENDS, 50):
                self.fail("incomplete setup")
            self.assertEqual(tc.call_args_list, [
                call(ENDS[0], "add", *matrix.profile(50)),
                call(ENDS[1], "add", *matrix.profile(50)),
                call(ENDS[0], "del"),
            ])

    def test_outage_restores_rate_and_unwinds_both_queues_on_interrupt(self):
        with patch.object(matrix, "inspect_pair"), patch.object(matrix, "tc") as tc, \
                patch.object(matrix.time, "sleep") as sleep:
            with self.assertRaises(KeyboardInterrupt), matrix.shaped(ENDS, 100):
                matrix.interrupt(ENDS, 100)
                raise KeyboardInterrupt
            sleep.assert_called_once_with(20)
            self.assertEqual(tc.call_args_list, [
                call(end, op, *matrix.profile(100, loss))
                for op, loss in (("add", 1), ("change", 100), ("change", 1))
                for end in ENDS
            ] + [call(end, "del") for end in reversed(ENDS)])

    def test_no_playback_evidence_from_a_clock_without_frames(self):
        page = Mock()
        page.evaluate.return_value = {"frames": 0, "position": 42, "fatal": False}
        with patch.object(matrix.time, "monotonic", side_effect=[0, 1, 2, 21]):
            with self.assertRaises(TimeoutError):
                matrix.exercise(page, {}, ENDS, 100, {})
        page.wait_for_timeout.assert_called_once_with(200)

    def test_media_actions_and_recovery_require_a_real_session(self):
        page = Mock()
        row = {}
        cold = dict(frames=1, position=0, height=1080, fatal=False, method="encode",
                    duration=1800, age=10, gap=0)
        steady = dict(cold, frames=14401, position=600, gap=42)
        seek = dict(steady, frames=14500, position=1530)
        quality = dict(seek, frames=14510, position=1531, height=720)
        resumed = dict(quality, frames=14580, position=1534)
        page.evaluate.side_effect = [None, None, None, "720", None, None, quality, False]

        def check(page, seconds, predicate):
            sample, elapsed = next(samples)
            self.assertTrue(predicate(sample, elapsed))
            return sample, elapsed

        samples = iter([(cold, 2), (steady, 600), (seek, 3), (quality, 1), (resumed, 3)])
        wire = [dict(bytes=10, drops=0), dict(bytes=50, drops=1), dict(bytes=90)]
        with patch.object(matrix, "observe", check), patch.object(matrix, "interrupt", return_value=20), \
                patch.object(matrix, "counters", side_effect=[wire[0]]*2 + [wire[1]]*2 + [wire[2]]):
            with self.assertRaisesRegex(ValueError, "session changed"):
                matrix.exercise(page, {}, ENDS, 50, row)
        self.assertEqual(row["stage"], "outage")
        self.assertEqual(row["seek_target_s"], 1530)
        self.assertEqual(row["cap"], 720)
        self.assertEqual(row["outage_drops"], 2)


if __name__ == "__main__":
    unittest.main()
