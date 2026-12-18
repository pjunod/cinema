"""Offline census checks using locally generated, original HEVC test frames."""

import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts/hevc-sps-census"
CENSUS = runpy.run_path(str(SCRIPT))

# Type-33 NALs extracted from single black frames generated for this test:
# ffmpeg -f lavfi -i color=black:s=<size>:r=1 -frames:v 1 -c:v libx265
#   -preset ultrafast -x265-params
#   pools=none:frame-threads=1:repeat-headers=1:scaling-list=<mode> -f hevc out.hevc
# FFmpeg trace_headers saw only scaling_list_enabled_flag and the conditional
# presence flag change between the two 64x64 SPSs. Changing the raster to
# 96x64 with list mode off changed only pic_width_in_luma_samples.
BASE = bytes.fromhex(
    "42010101600000030090000003000003001ea0208105965654a4c2f016808000000300800000030084"
)
SCALING = bytes.fromhex(
    "42010101600000030090000003000003001ea0208105965654a4e1780b404000000300400000030042"
)
WIDER = bytes.fromhex(
    "42010101600000030090000003000003001ea0308105965654a4c2f016808000000300800000030084"
)
START = b"\x00\x00\x01"
AUD = b"\x46\x01\x10"


def digest(nal):
    return hashlib.sha256(nal[2:]).hexdigest()


class HevcSpsCensusTests(unittest.TestCase):
    def test_exact_variants_repeats_and_switches_across_chunk_boundaries(self):
        data = (
            b"\x00" + START + BASE + b"\x00\x00\x00"
            + START + AUD + START + SCALING + START + SCALING
            + b"\x00" + START + BASE + START + WIDER + b"\x00\x00"
        )
        for chunk_size in range(1, 2 * len(BASE)):
            with self.subTest(chunk_size=chunk_size):
                chunks = (data[i:i + chunk_size] for i in range(0, len(data), chunk_size))
                report = CENSUS["measure"](chunks, at_eof=True)
                self.assertEqual(report["status"], "complete")
                self.assertEqual(report["distinct_payloads"], 3)
                self.assertEqual(report["counted_sps"], 5)
                self.assertEqual(report["payload_changes_by_layer"], [{"layer_id": 0, "changes": 3}])
                self.assertEqual(
                    [(v["sha256"], v["occurrences"]) for v in report["variants"]],
                    [(digest(BASE), 2), (digest(SCALING), 2), (digest(WIDER), 1)],
                )
                self.assertEqual(
                    [v["first_header_offset"] for v in report["variants"]],
                    [data.index(nal) for nal in (BASE, SCALING, WIDER)],
                )

    def test_same_payload_in_two_layer_headers_is_one_global_variant(self):
        layer_1 = bytes((BASE[0], 0x09)) + BASE[2:]
        report = CENSUS["measure"]([START + BASE + START + layer_1 + START + BASE], at_eof=True)
        self.assertEqual(report["distinct_payloads"], 1)
        self.assertEqual(report["counted_sps"], 3)
        self.assertEqual(
            report["payload_changes_by_layer"],
            [{"layer_id": 0, "changes": 0}, {"layer_id": 1, "changes": 0}],
        )
        self.assertEqual([(v["layer_id"], v["occurrences"]) for v in report["variants"]], [(0, 2), (1, 1)])

    def test_malformed_and_oversized_nals_do_not_hide_later_observations(self):
        oversized = BASE[:2] + b"\x80" * (CENSUS["MAX_SPS_BYTES"] + 1)
        # The long non-SPS NAL and zero padding must be skipped with bounded retention.
        data = START + oversized + START + AUD + b"\x55" * len(oversized) + b"\x00" * len(oversized)
        data += START + BASE[:2] + START + b"\xc2\x01\x80" + START + START + BASE
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "sample.hevc"
            path.write_bytes(data)
            report = CENSUS["census"](path, len(data))
        self.assertEqual(report["status"], "partial")
        self.assertFalse(report["byte_limit_reached"])
        self.assertEqual(report["distinct_payloads"], 1)
        self.assertEqual(report["issues"], {"malformed_nals": 3, "oversized_sps": 1, "untracked_sps": 0})

    def test_variant_cap_keeps_repeats_of_known_payloads(self):
        limit = CENSUS["MAX_VARIANTS"]
        nals = [BASE + (index + 1).to_bytes(2, "big") + b"\x80" for index in range(limit + 1)]
        # The suffix distinguishes these deliberately syntax-unchecked payloads.
        report = CENSUS["measure"]([START + START.join(nals + [nals[0]])], at_eof=True)
        self.assertEqual(report["status"], "partial")
        self.assertEqual(report["distinct_payloads"], limit)
        self.assertEqual(report["counted_sps"], limit + 1)
        self.assertEqual(report["issues"]["untracked_sps"], 1)
        self.assertEqual(report["variants"][0]["occurrences"], 2)
        self.assertEqual(report["payload_changes_by_layer"], [{"layer_id": 0, "changes": limit - 1}])

    def test_cli_byte_cap_does_not_count_unclosed_nal(self):
        first, second = START + BASE, START + SCALING
        data = first + second + START + AUD
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "sample.hevc"
            path.write_bytes(data)
            for budget, distinct in [(1, 0), (len(first) + len(second), 1), (len(data), 2)]:
                with self.subTest(budget=budget):
                    result = subprocess.run(
                        [SCRIPT, "--max-bytes", str(budget), path],
                        capture_output=True, text=True, timeout=5,
                    )
                    expected_limit = budget < len(data)
                    self.assertEqual(result.returncode, 2 if expected_limit else 0, result.stderr)
                    report = json.loads(result.stdout)
                    self.assertEqual(report["byte_limit_reached"], expected_limit)
                    self.assertEqual(report["bytes_examined"], budget)
                    self.assertEqual(report["distinct_payloads"], distinct)

    def test_recognizable_stream_with_no_sps_is_a_zero_count(self):
        report = CENSUS["measure"]([START + AUD], at_eof=True)
        self.assertEqual(report["status"], "complete")
        self.assertEqual(report["distinct_payloads"], 0)

    def test_cli_refuses_wrong_format_and_fifos_without_waiting(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / "other.mp4"
            path.write_bytes(b"\x00\x00\x00\x18ftyp" + START + BASE)
            fifo = root / "fifo"
            os.mkfifo(fifo)
            for bad_input, diagnostic in [(path, "start code"), (fifo, "regular file")]:
                result = subprocess.run([SCRIPT, bad_input], capture_output=True, text=True, timeout=5)
                self.assertEqual(result.returncode, 1)
                self.assertIn(diagnostic, result.stderr)
                self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
