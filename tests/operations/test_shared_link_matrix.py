"""Offline tests for the disposable netem recipe and playback verdicts."""
import importlib.machinery
import importlib.util
import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import MagicMock, Mock, call, patch


ROOT = Path(__file__).resolve().parents[2]
LOADER = importlib.machinery.SourceFileLoader("shared_link_matrix", str(ROOT / "scripts" / "shared-link-matrix"))
matrix = importlib.util.module_from_spec(importlib.util.spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(matrix)
ENDS = (("source", "peer-a"), ("receiver", "peer-b"))


class ReceiptTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.paths = [self.root / name for name in matrix.TITLES]
        self.output = self.root / "overall.jsonl"
        self.lab = self.root / "lab.json"
        self.reference = dict(import_id="i", server_id="s", catalogue_epoch="e", library_id="l", item_id="item")
        self.titles = {name: dict(file_id=str(i), reference=self.reference)
                       for i, name in enumerate(matrix.TITLES, 1)}
        self.shared = dict(origin="https://receiver.example", source=ENDS[0], receiver=ENDS[1], series="e" * 64)

    def run_lab(self, output, title=None):
        titles = self.titles if title is None else {title: self.titles[title]}
        self.lab.write_text(json.dumps(dict(self.shared, titles=titles)))
        args = ["matrix", "--lab", str(self.lab), "--head", "a" * 40, "--output", str(output)]
        if title:
            args.extend(["--title", title])
        api = MagicMock()
        browser = api.sync_playwright.return_value.__enter__.return_value.chromium.launch.return_value
        browser.version = "123"
        with patch.dict(sys.modules, {"playwright.sync_api": api}), patch.object(sys, "argv", args), \
                patch.dict(matrix.os.environ, PLURX_MATRIX_VIEWER_TOKEN="private"), \
                patch.object(matrix.os, "geteuid", return_value=1000), patch.object(matrix.signal, "signal"), \
                patch.object(matrix, "run_cell", side_effect=self.pass_cell), patch("sys.stdout"):
            self.assertEqual(matrix.main(), 0)

    @staticmethod
    def pass_cell(browser, config, token, title, rate, row):
        row.update(result="pass", stage="outage", wire=[dict(bytes=100), dict(bytes=200)],
                   first_s=2, played_s=600, seek_s=2, quality_s=2, outage_s=20,
                   outage_drops=1, recovery_s=3, advance_s=22)

    def stage(self):
        for title, path in zip(matrix.TITLES, self.paths):
            self.run_lab(path, title)

    def test_serial_and_default_cover_same_matrix_and_keep_private_lab_data_out(self):
        self.stage()
        full = self.root / "full"
        self.run_lab(full)
        with patch.object(sys, "argv", ["matrix", "--merge", *map(str, reversed(self.paths)),
                                        "--output", str(self.output)]):
            self.assertEqual(matrix.main(), 0)
        for path in [full, self.output]:
            data = path.read_text()
            rows = [json.loads(line) for line in data.splitlines()]
            self.assertEqual([(r["title"], r["mbps"]) for r in rows], list(matrix.CASES))
            self.assertEqual({r["config_sha256"] for r in rows}, {matrix.fingerprint(self.shared)})
            for private in ("private", "receiver.example", "file_id", "item_id", self.shared["series"]):
                self.assertNotIn(private, data)
        with self.assertRaises(FileExistsError):
            matrix.merge(self.paths, self.output)

    def test_one_title_requires_series_and_matching_catalogue(self):
        name = matrix.TITLES[0]
        with self.assertRaises(ValueError):
            matrix.selection(dict(titles={name: self.titles[name]}), name)
        with self.assertRaises(ValueError):
            matrix.selection(dict(self.shared, titles=self.titles), name)
        with self.assertRaises(ValueError):
            matrix.selection(dict(self.shared, titles={name: self.titles[name]}), None)

    def test_merge_rejects_missing_duplicate_and_mixed_receipts_before_writing(self):
        self.stage()
        for paths in (self.paths[:2], [*self.paths[:2], self.paths[0]], [*self.paths[:2], self.root / "absent"]):
            with self.assertRaises((ValueError, FileNotFoundError)):
                matrix.merge(paths, self.output)
        path = self.paths[1]
        lines = path.read_text().splitlines()
        for malformed in (lines[:2], lines + lines[:1], [lines[0], lines[0], lines[2]], [*lines[:2], "{"]):
            path.write_text("\n".join(malformed))
            with self.assertRaises(ValueError):
                matrix.merge(self.paths, self.output)
        for change in (dict(head="b" * 40), dict(config_sha256="b" * 64), dict(client="124"), dict(mbps=50.0),
                       dict(loss_percent=2), dict(delay_ms=0), dict(title="other"), dict(result="unknown"),
                       dict(wire=[]), dict(stage="play")):
            row = dict(json.loads(lines[1]), **change)
            path.write_text("\n".join([lines[0], json.dumps(row), lines[2]]))
            with self.assertRaises(ValueError):
                matrix.merge(self.paths, self.output)
        self.assertFalse(self.output.exists())

    def test_merge_retains_invalid_or_failed_verdicts(self):
        self.stage()
        for verdict in ("invalid", "fail"):
            path = self.paths[0]
            rows = [json.loads(line) for line in path.read_text().splitlines()]
            rows[1].update(result=verdict, reason="triage")
            path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            output = self.root / verdict
            self.assertEqual(matrix.merge(self.paths, output), 1)
            self.assertEqual(json.loads(output.read_text().splitlines()[1]), rows[1])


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

    def test_heartbeat_alone_cannot_qualify_steady_play_or_restoration(self):
        row = {}
        # 8 Mb/s rendition cached at the Receiver. The sender exchanged
        # heartbeats, lost a packet and sent a status reply after restore.
        self.assertFalse(matrix.media_evidence(row, "play", 200_000, 600_000_000, 600))
        self.assertFalse(matrix.media_evidence(row, "recovery", 800, 2_000_000, 2))
        self.assertEqual(row["play_min_bytes"], 300_000_000)
        self.assertEqual(row["recovery_min_bytes"], 1_000_000)
        self.assertFalse(matrix.media_evidence(row, "play", 600_000_000, 0, 600))
        self.assertTrue(matrix.media_evidence(row, "play", 620_000_000, 600_000_000, 600))

    def test_cache_hit_with_heartbeat_traffic_invalidates_the_cell(self):
        page = Mock()
        row = {}
        first = dict(frames=1, position=0, height=1080, fatal=False, method="encode",
                     duration=1800, age=10, gap=1500, decoded=1000)
        steady = dict(first, frames=14401, position=600, gap=42, decoded=600_001_000)
        page.evaluate.side_effect = [None, None, first]
        samples = iter([(first, 2), (steady, 600)])

        def check(page, seconds, predicate):
            sample, elapsed = next(samples)
            self.assertTrue(predicate(sample, elapsed))
            return sample, elapsed

        with patch.object(matrix, "observe", check), patch.object(matrix, "counters",
                side_effect=[dict(bytes=4000), dict(bytes=204000)]):
            matrix.exercise(page, {}, ENDS, 50, row)
        self.assertEqual(row["result"], "invalid")
        self.assertEqual(row["stage"], "play")
        self.assertEqual(row["play_source_bytes"], 200_000)
        self.assertEqual(row["play_video_kbps"], 8000)
        self.assertEqual(row["cold_gap_ms"], 1500)
        self.assertEqual(row["max_gap_ms"], 42)
        page.evaluate.assert_called_with(matrix.BEGIN_PLAY)

    def test_buffer_exhaustion_after_ten_seconds_is_a_recovery_failure(self):
        restored = dict(position=900, frames=10)
        stalled = dict(position=910, frames=250, age=10000, buffered=0, fatal=False)
        self.assertFalse(matrix.still_buffered(restored, stalled))
        playing = dict(position=920, frames=490, age=25, buffered=8, fatal=False)
        self.assertTrue(matrix.still_buffered(restored, playing))
        for key, value in [("fatal", True), ("buffered", 0), ("age", 2000), ("position", 901)]:
            with self.subTest(key=key):
                self.assertFalse(matrix.still_buffered(restored, {**playing, key: value}))

    def test_media_actions_and_recovery_require_a_real_session(self):
        page = Mock()
        row = {}
        cold = dict(frames=1, position=0, height=1080, fatal=False, method="encode",
                    duration=1800, age=10, gap=0, decoded=0)
        steady = dict(cold, frames=14401, position=600, gap=42, decoded=600_000_000)
        seek = dict(steady, frames=14500, position=1530)
        quality = dict(seek, frames=14510, position=1531, height=720)
        resumed = dict(quality, frames=14580, position=1534, decoded=604_000_000)
        page.evaluate.side_effect = [None, None, cold, None, "720", None, None, quality, False]

        def check(page, seconds, predicate):
            sample, elapsed = next(samples)
            self.assertTrue(predicate(sample, elapsed))
            return sample, elapsed

        samples = iter([(cold, 2), (steady, 600), (seek, 3), (quality, 1), (resumed, 3)])
        initial = dict(bytes=1_000_000, drops=0)
        playing = dict(bytes=610_000_000, drops=0)
        interrupted = dict(bytes=620_000_000, drops=1)
        replay = dict(bytes=624_000_000)
        reads = [initial, playing, playing, playing, playing, interrupted, interrupted, replay]
        with patch.object(matrix, "observe", check), patch.object(matrix, "interrupt", return_value=20), \
                patch.object(matrix, "counters", side_effect=reads):
            with self.assertRaisesRegex(ValueError, "session changed"):
                matrix.exercise(page, {}, ENDS, 50, row)
        self.assertEqual(row["stage"], "outage")
        self.assertEqual(row["seek_target_s"], 1530)
        self.assertEqual(row["cap"], 720)
        self.assertEqual(row["outage_drops"], 2)


if __name__ == "__main__":
    unittest.main()
