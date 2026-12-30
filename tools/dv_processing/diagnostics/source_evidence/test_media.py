"""Source evidence and two-track random access, with local synthetic clips only."""
from fractions import Fraction
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools.dv_processing.diagnostics.source_evidence import probe as dv

ROOT = Path(__file__).resolve().parents[4]
VECTORS = ROOT / "crates/plurx-core/tests/fixtures/dv-synthetic"
P81 = VECTORS / "SYNTHETIC-cm4plus-p81.hevc"
P7 = VECTORS / "SYNTHETIC-cm4plus-p7-fel.hevc"


class LocalMedia(unittest.TestCase):
    def test_missing_records_verified_from_packets_and_declared_unchanged(self):
        for vector, profile in ((P7, 7), (P81, 8)):
            source = dv.inspect(vector, 0, None, None, False)["base"]
            self.assertEqual(source["basis"], "packet_sample")
            self.assertEqual(source["sample"]["verified_profile"], profile)
            self.assertFalse(any(side.get("side_data_type") == "DOVI configuration record"
                                 for side in source["stream"].get("side_data_list", [])))
            declared = dv.inspect(vector.with_suffix(".mp4"), 0, None, None, False)["base"]
            self.assertEqual(declared["basis"], "container")
            self.assertNotIn("sample", declared)
            record = next(s for s in declared["stream"]["side_data_list"]
                          if s["side_data_type"] == "DOVI configuration record")
            self.assertEqual(record["dv_profile"], profile)
            self.assertIn("dv_bl_signal_compatibility_id", record)

    def test_crc_error_cannot_be_hidden_by_later_good_frames(self):
        data = bytearray(P81.read_bytes())
        start = data.index(bytes.fromhex("0000017c01"))
        end = data.index(bytes.fromhex("000001"), start + 5)
        while data[end - 1] == 0:
            end -= 1
        self.assertEqual(data[end - 1], 0x80)
        data[end - 2] ^= 1
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "bad-crc.hevc"
            path.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "media error"):
                dv.inspect(path, 0, None, None, False)

    def test_packet_and_output_limits(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "repeat.hevc"
            path.write_bytes(P81.read_bytes() * 8)
            sample = dv.inspect(path, 0, None, None, False)["base"]["sample"]
            self.assertEqual(sample["packets"], dv.SAMPLE_PACKETS)
            with patch.object(dv, "MAX_REPORT", 32), self.assertRaisesRegex(ValueError, "large"):
                dv.inspect(path, 0, None, None, False)

    def test_preceding_matroska_cluster_replays_both_layer_keys(self):
        # The two independent synthetic tracks model only random access.
        # Live muxing leaves segment size unknown for replay from a cluster.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "two.mkv"
            subprocess.run([
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=64x64:r=4:d=40",
                "-map", "0:v", "-map", "0:v", "-c:v", "libx265", "-threads", "1",
                "-x265-params", "log-level=error:pools=none:frame-threads=1:bframes=0:scenecut=0",
                "-g:v:0", "8", "-g:v:1", "6", "-cluster_time_limit", "400", "-live", "1",
                str(path)], check=True, timeout=30)
            report = dv.inspect(path, 0, 1, Fraction(2), False)
            self.assertEqual(report["base"]["basis"], "unverified")
            plan = report["seek"]
            base = plan["layers"][0]["cluster"]
            self.assertLess(plan["offset"], base)
            later = dv.inspect(path, 0, 1, Fraction(38), False)["seek"]
            self.assertEqual(later["layers"][0]["pts"], 38000)
            self.assertEqual(later["layers"][1]["pts"], 37500)
            self.assertLess(later["offset"], later["layers"][0]["cluster"])
            inside = dv.inspect(path, 0, 1, Fraction("39.99"), False)["seek"]
            self.assertEqual(inside["layers"][0]["pts"], 38000)
            with self.assertRaisesRegex(ValueError, "target past"):
                dv.inspect(path, 0, 1, Fraction(40), False)
            data = path.read_bytes()
            header = data[:data.index(dv.CLUSTER.to_bytes(4, "big"))]

            def replay(offset):
                read = subprocess.run([
                    "ffprobe", "-v", "error", "-show_entries", "packet=stream_index,pts,flags",
                    "-of", "json", "-i", "-"], input=header + data[offset:],
                    capture_output=True, check=True, timeout=10)
                self.assertFalse(read.stderr, read.stderr)
                return {(p["stream_index"], p["pts"]) for p in json.loads(read.stdout)["packets"]
                        if "K" in p["flags"] and p["pts"] <= 2000}

            self.assertEqual(replay(base), {(0, 2000)})
            self.assertEqual(replay(plan["offset"]), {(0, 2000), (1, 1500)})


if __name__ == "__main__":
    unittest.main()
