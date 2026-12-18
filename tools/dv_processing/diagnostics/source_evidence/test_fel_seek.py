"""Offline P7 FEL seek control. Uses only the repository's authored 64x64 source."""
from fractions import Fraction
import hashlib
import json
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest

from tools.dv_processing.diagnostics.source_evidence import probe

CONTROL = Path(__file__).resolve().parents[3] / "dv_quality/backends/combined"
SOURCE_SHA = "f3d70fa8e07d7fce7d233bb910858904cab0483409d748f52ae8d851333c31cb"
DISPLAY_MS = (0, 42, 83, 125, 167, 208)
DURATION_MS = 41
SECOND_GOP = DISPLAY_MS[-1] + DURATION_MS


def command(*args, data=b""):
    result = subprocess.run(args, input=data, capture_output=True, timeout=20, check=True)
    if result.stderr:
        raise AssertionError(result.stderr.decode(errors="replace")[:500])
    return result.stdout


def digest_rows(data, *options):
    output = command("ffmpeg", "-v", "error", "-xerror", "-copyts", "-threads", "1",
                     "-err_detect", "crccheck+explode", "-i", "pipe:0", *options,
                     "-f", "framehash", "-hash", "sha256", "-", data=data)
    rows = {}
    for line in output.decode().splitlines():
        if line.startswith("#tb ") and not line.endswith(": 1/1000"):
            raise AssertionError("source clock changed")
        if line.startswith("#"):
            continue
        stream, _, pts, duration, size, digest = map(str.strip, line.split(","))
        key = int(stream), int(pts)
        if key in rows:
            raise AssertionError(f"duplicate picture {key}")
        rows[key] = (int(duration), int(size), digest)
    return rows


def decode(data):
    return digest_rows(data, "-map", "0:0", "-map", "0:1", "-c:v", "rawvideo",
                       "-threads", "1", "-pix_fmt", "yuv420p10le",
                       "-enc_time_base", "demux", "-fps_mode", "passthrough")


def decoded_tags(replay):
    """Read actual AVFrame payloads, including frames emitted during drain."""
    flags = command("pkg-config", "--cflags", "--libs", "libavformat", "libavcodec",
                    "libavutil").decode()
    with tempfile.TemporaryDirectory() as directory:
        reader = Path(directory) / "decoded-rpu"
        subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                        str(Path(__file__).with_name("decoded_rpu.c")), *shlex.split(flags),
                        "-o", str(reader)], timeout=30, check=True)
        lines = command(str(reader), data=replay).splitlines()
    result = []
    for line in lines:
        pts, duration, low, high, average, payload = line.split()
        result.append((int(pts), int(duration), int(low), int(high), int(average),
                       bytes.fromhex(payload.decode())))
    return result


class FelSeek(unittest.TestCase):
    def test_reordered_fel_matches_native_planes_and_fresh_rpus_after_seek(self):
        source = CONTROL / "source.mkv"
        self.assertEqual(hashlib.sha256(source.read_bytes()).hexdigest(), SOURCE_SHA)
        # Split the actual two coded layers without transcoding. Repeat the
        # six-frame closed group so the seek must skip earlier pictures.
        with tempfile.TemporaryDirectory() as directory:
            split = Path(directory) / "two-track.mkv"
            command("ffmpeg", "-v", "error", "-stream_loop", "1", "-i", str(source),
                    "-map", "0:v", "-map", "0:v", "-c", "copy", "-bsf:v:0", "dovi_split=el",
                    "-bsf:v:1", "dovi_split=bl_rpu", "-cluster_size_limit", "1",
                    "-live", "1", str(split))
            first = probe.inspect(split, 1, 0, Fraction(0), False)["seek"]["offset"]
            report = probe.inspect(split, 1, 0, Fraction("0.333"), False)
            data = split.read_bytes()
        for name, expected in (("base", (1, 0, 1)), ("enhancement", (0, 1, 0))):
            record, = (side for side in report[name]["stream"]["side_data_list"]
                       if side["side_data_type"] == "DOVI configuration record")
            self.assertEqual(record["dv_profile"], 7)
            self.assertEqual((record["bl_present_flag"], record["el_present_flag"],
                              record["rpu_present_flag"]), expected)

        plan = report["seek"]
        self.assertLess(first, plan["offset"])
        self.assertEqual(plan["offset"], plan["layers"][0]["cluster"])
        self.assertLess(plan["offset"], plan["layers"][1]["cluster"])
        self.assertEqual([plan["layers"][i]["pts"] for i in (0, 1)], [SECOND_GOP] * 2)
        header = data[:first]
        # Negative control. The BL-only offset omits the EL IDR. A strict
        # decoder must fail or the set of complete native pairs must differ.
        replay = header + data[plan["offset"]:]
        pictures = decode(replay)
        late_replay = header + data[plan["layers"][1]["cluster"]:]
        packets = json.loads(command(
            "ffprobe", "-v", "error", "-show_entries", "packet=stream_index,pts,flags",
            "-of", "json", "-i", "-", data=late_replay))["packets"]
        keys = [(p["stream_index"], p["pts"]) for p in packets if "K" in p["flags"]]
        self.assertEqual(keys, [(1, SECOND_GOP)])
        try:
            late = decode(late_replay)
        except subprocess.CalledProcessError as error:
            self.assertIn(b"Could not find ref with POC", error.stderr)
        else:
            self.assertNotEqual(late, pictures)

        # Independently authored native YUV420P10 hashes, before packaging.
        definitions = json.loads((CONTROL / "source-definition.json").read_text())
        expected = {}
        for item in definitions["frames"]:
            track = {"el": 0, "bl": 1}[item["layer"]]
            pts = SECOND_GOP + DISPLAY_MS[item["logical_source_frame"]]
            expected[track, pts] = (DURATION_MS, 64 * 64 * 3, item["source_sha256"])
        self.assertEqual(len(expected), 12)
        self.assertEqual(pictures, expected)

        # Match the raw RPU bytes by packet PTS, never by arrival order.
        rpus = digest_rows(replay, "-map", "0:1", "-c:v", "copy",
                           "-bsf:v", "filter_units=pass_types=62")
        self.assertNotEqual(list(rpus), sorted(rpus))
        wanted = {}
        decoded = []
        for number, timestamp in enumerate(DISPLAY_MS):
            nal = (CONTROL / f"rpu-tags/p7-frame{number}.nal").read_bytes()
            self.assertEqual(nal[:2], b"\x7c\x01")
            # AV_FRAME_DATA_DOVI_RPU_BUFFER omits the two-byte HEVC NAL header.
            # The authored L1 tags independently identify each display picture.
            decoded.append((SECOND_GOP + timestamp, DURATION_MS, 0, 4095 - number,
                            2048 - number, nal[2:]))
            annex_b = b"\x00\x00\x00\x01" + nal
            wanted[0, SECOND_GOP + timestamp] = (DURATION_MS, len(annex_b),
                                                hashlib.sha256(annex_b).hexdigest())
        self.assertEqual(rpus, wanted)

        self.assertEqual(decoded_tags(replay), decoded)
