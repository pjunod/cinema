"""Dual-track Dolby Vision: a cold seek returns the pairs a linear decode does.

tools/dv_processing/diagnostics/two_track_reader reads a Profile 7 source whose
base and enhancement layers are separate tracks. The authored source here has
keyframes at 0, 1 and 2 s in the base and at 0, 1.25 and 3 s in the enhancement,
and a different coded order in each. A seek to 2 s therefore needs an
enhancement keyframe three clusters before the base's own.

Each picture says which one it is in its pixels, and carries the RPU of its
presentation index, so a wrong pair or stale metadata shows without trusting
timestamps. The faults are authored too: the reader must refuse each with the
status and reason named here, never return a wrong pair.

Needs an ffmpeg with a 10-bit libx265 and libavformat 63 development files. A
host without them skips; PLURX_DV_TWO_TRACK=required fails instead. The
transport stream test alone skips on a libavformat without that format, such as
the one the helper ships with.
"""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
READER = ROOT / "tools/dv_processing/diagnostics/two_track_reader"
RPUS = ROOT / "tools/dv_quality/backends/combined/rpu-tags"
FFMPEG = os.environ.get("FFMPEG", "ffmpeg")
PICTURES, RATE, SIZE = 48, 12, 64
LUMA = {"bl": lambda n: 100 + 16 * n, "el": lambda n: 876 - 16 * n}
X265 = ("qp=12:pools=none:frame-threads=1:b-adapt=0:b-pyramid=0:scenecut=0:rc-lookahead=8:"
        "ref=2:repeat-headers=1:info=0:log-level=error:open-gop=0:keyint=250:min-keyint=1")
KEYS = {"bl": (0, 1, 2), "el": (0, 1.25, 3)}
B_FRAMES = {"bl": 3, "el": 2}
ASSOCIATION, PAIRING, SEEK, FAILED = 3, 4, 5, 6


def lacking():
    if not shutil.which(FFMPEG) or not shutil.which("pkg-config"):
        return "no ffmpeg or pkg-config"
    encoder = subprocess.run([FFMPEG, "-hide_banner", "-h", "encoder=libx265"],
                             capture_output=True, text=True).stdout
    if "yuv420p10le" not in encoder:
        return "no 10-bit libx265"
    if subprocess.run(["pkg-config", "--atleast-version=63", "libavformat"]).returncode:
        return "no libavformat 63 development files"
    return None


def mpeg_crc(data):
    crc = 0xffffffff
    for byte in data:
        crc ^= byte << 24
        for _ in range(8):
            crc = (crc << 1 ^ (0x04c11db7 if crc >> 31 else 0)) & 0xffffffff
    return crc


def tie_transport_layers(data, base, enhancement, reserved):
    """Adds the Dolby Vision descriptor, which FFmpeg's muxer leaves out, to the
    enhancement PID in every program map: profile 7, level 1, RPU and EL without
    a BL, the base's PID as the dependency, compatibility 6, then four bits that older
    writers reserve as ones and libavformat reads as compression."""
    descriptor = bytes.fromhex("b00701000e0e") + struct.pack(
        ">HB", base << 3 | 7, 6 << 4 | reserved)
    data, tables = bytearray(data), 0
    for at in range(0, len(data), 188):
        packet = data[at:at + 188]
        start = 5 + packet[4]  # behind the pointer field
        if packet[1] & 0x40 == 0 or packet[3] >> 4 & 3 != 1 or packet[start] != 2:
            continue
        length = struct.unpack_from(">H", packet, start + 1)[0] & 0xfff
        section = packet[start:start + 3 + length - 4]
        entry = 12 + (struct.unpack_from(">H", section, 10)[0] & 0xfff)
        while struct.unpack_from(">H", section, entry + 1)[0] & 0x1fff != enhancement:
            entry += 5 + (struct.unpack_from(">H", section, entry + 3)[0] & 0xfff)
        info = struct.unpack_from(">H", section, entry + 3)[0]
        struct.pack_into(">H", section, entry + 3, info + len(descriptor))
        end = entry + 5 + (info & 0xfff)
        section[end:end] = descriptor
        struct.pack_into(">H", section, 1, 0xb000 | length + len(descriptor))
        section += struct.pack(">I", mpeg_crc(section))
        packet[start:start + len(section)] = section
        assert len(packet) == 188, "program map outgrew its packet"
        data[at:at + 188] = packet
        tables += 1
    assert tables
    return bytes(data)


def picture_time(n):
    """Matroska's millisecond clock."""
    return round(1000 * n / RATE)


class TwoTrackReader(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        reason = lacking()
        if reason:
            if os.environ.get("PLURX_DV_TWO_TRACK") == "required":
                raise AssertionError(reason)
            raise unittest.SkipTest(reason)
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        cls.work = Path(directory.name)
        flags = subprocess.run(["pkg-config", "--cflags-only-I", "--libs", "libavformat",
                                "libavcodec", "libavutil"], capture_output=True, text=True,
                               check=True).stdout.split()
        flags = [re.sub("^-I", "-isystem", flag) for flag in flags]

        def compile_tool(name):
            subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-D_POSIX_C_SOURCE=200809L",
                            "-Wall", "-Wextra", "-Werror", "-fsanitize=undefined",
                            "-fno-sanitize-recover=undefined", str(READER / f"{name}.c"), *flags,
                            "-o", str(cls.work / name)], check=True, timeout=60)

        def encode(layer, shape=None):
            name, shape = ("paired" if shape else layer), shape or layer
            plane = SIZE * SIZE
            raw = b"".join(struct.pack("<H", LUMA[layer](n)) * plane
                           + struct.pack("<H", 512) * (plane // 2) for n in range(PICTURES))
            subprocess.run([FFMPEG, "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt",
                            "yuv420p10le", "-s", f"{SIZE}x{SIZE}", "-r", str(RATE), "-i", "pipe:0",
                            "-c:v", "libx265", "-threads", "1", "-force_key_frames",
                            ",".join(map(str, KEYS[shape])), "-x265-params",
                            f"{X265}:bframes={B_FRAMES[shape]}", str(cls.work / f"{name}.mkv")],
                           input=raw, check=True, timeout=60)

        with ThreadPoolExecutor() as pool:
            jobs = [pool.submit(compile_tool, name) for name in ("read_pairs", "mux_two_track", "join_pairs")]
            jobs += [pool.submit(encode, layer) for layer in KEYS]
            # The enhancement pictures in the base's own coded order, as films have them.
            jobs.append(pool.submit(encode, "el", "bl"))
            for job in jobs:
                job.result()

    def source(self, name, *options, enhancement="el"):
        path = self.work / name
        subprocess.run([str(self.work / "mux_two_track"), str(self.work / "bl.mkv"),
                        str(self.work / f"{enhancement}.mkv"), str(RPUS), str(path), *options],
                       check=True, timeout=30)
        return path

    def staggered(self, name="staggered.mkv", *options):
        return self.source(name, "cluster_time_limit=240", *options)

    def read(self, source, *operations, threads=1):
        """(pairs per operation, summary per operation)"""
        done = subprocess.run([str(self.work / "read_pairs"), str(source), str(threads),
                               *operations], capture_output=True, text=True, timeout=60)
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        rows = [json.loads(line) for line in done.stdout.splitlines()]
        pairs = [[] for _ in operations]
        for row in rows:
            if "done" not in row:
                pairs[row.pop("op")].append(row)
        return pairs, [row for row in rows if "done" in row]

    def refused(self, source, operation, status, reason):
        done = subprocess.run([str(self.work / "read_pairs"), str(source), "1", operation],
                              capture_output=True, text=True, timeout=60)
        self.assertEqual((done.returncode, done.stderr.strip()), (status, reason))
        for row in map(json.loads, done.stdout.splitlines()):
            self.check_identity(row)

    def check_identity(self, row):
        """The two pictures and the RPU are one presentation index."""
        n = round((row["bl_luma"] - LUMA["bl"](0)) / 16)
        self.assertLessEqual(abs(row["bl_luma"] - LUMA["bl"](n)), 4)
        self.assertLessEqual(abs(row["el_luma"] - LUMA["el"](n)), 4)
        # The decoder's side data omits the NAL's two-byte header.
        self.assertEqual(row["rpu"], (RPUS / f"p7-frame{n % 6}.nal").read_bytes()[2:].hex())
        return n

    def linear(self, source):
        (pairs,), _ = self.read(source, "all")
        self.assertEqual([self.check_identity(row) for row in pairs], list(range(PICTURES)))
        return pairs

    def test_seek_starts_at_the_earlier_clusters_enhancement_keyframe(self):
        source = self.staggered()
        linear = self.linear(source)
        (pairs,), (summary,) = self.read(source, "seek:2/1:0")
        self.assertEqual(pairs, linear[24:])
        # The base cue alone does not show a usable enhancement keyframe.
        self.assertEqual((summary["bl_start"], summary["el_start"]), (2000, 1250))
        self.assertLess(summary["el_pos"], summary["bl_pos"])
        self.assertGreater(summary["attempts"], 1)
        # And the inverse: the base's keyframe is the earlier one at 3 s.
        (pairs,), (summary,) = self.read(source, "seek:3/1:0")
        self.assertEqual(pairs, linear[36:])
        self.assertEqual((summary["bl_start"], summary["el_start"]), (2000, 3000))
        self.assertLess(summary["bl_pos"], summary["el_pos"])

    def test_a_seeked_matroska_copy_keeps_the_metadata_before_the_enhancement_keyframe(self):
        # What `copy_video_args` adds for a separate enhancement track.
        source = self.staggered()

        def cut(at, *options):
            path = self.work / f"cut-{at}-{len(options)}.mkv"
            subprocess.run([FFMPEG, "-nostdin", "-v", "quiet", "-y", "-noaccurate_seek", "-ss",
                            str(at), "-copyts", "-i", str(source), "-map", "0:0", "-map", "0:1",
                            "-c", "copy", "-bsf:v:1", "filter_units=pass_types=62", *options,
                            str(path)], check=True, timeout=30)
            found = subprocess.run(["ffprobe", "-v", "error", "-of", "json", "-show_data_hash",
                                    "md5", "-show_entries", "packet=stream_index,pts,data_hash",
                                    str(path)], capture_output=True, text=True, check=True)
            tracks = ({}, {})
            for packet in json.loads(found.stdout)["packets"]:
                tracks[packet["stream_index"]][packet["pts"]] = packet["data_hash"]
            return tracks

        _, every = cut(0)
        self.assertEqual(len(every), PICTURES)
        targets = [.5, 1.1, 1.3, 1.9, 2.1, 2.9, 3.1, 3.9]
        with ThreadPoolExecutor(4) as pool:
            kept = list(pool.map(lambda at: cut(at, "-copyinkf:v:1"), targets))
        for at, (pictures, metadata) in zip(targets, kept):
            self.assertTrue(pictures, at)
            self.assertEqual({time: metadata.get(time) for time in pictures},
                             {time: every[time] for time in pictures}, at)
        # Without the option FFmpeg drops the first pictures' metadata.
        pictures, metadata = cut(2.1)
        self.assertTrue(set(pictures) - set(metadata))

    def test_enhancement_track_without_cues(self):
        """Cues that list only the base leave no index to the enhancement's
        keyframes, so the reader has to step back until one shows."""
        source = self.staggered()
        linear = self.linear(source)
        data = bytearray(source.read_bytes())
        cues = data.rindex(bytes.fromhex("1c53bb6b"))
        entries = bytes(data[cues:])
        self.assertEqual(entries.count(b"\xf7\x81\x02"), len(KEYS["el"]))
        data[cues:] = entries.replace(b"\xf7\x81\x02", b"\xf7\x81\x09")  # no such track
        source = self.work / "base-cues.mkv"
        source.write_bytes(data)
        # The enhancement's own seek now lands at 0 s, as it would at the
        # start of a whole film. Far before the look-back, that is no start.
        for operation in ("seek:2/1:0", "seek:2/1:0:4/5"):
            (pairs,), (summary,) = self.read(source, operation)
            self.assertEqual(pairs, linear[24:])
            self.assertEqual((summary["bl_start"], summary["el_start"]), (2000, 1250))
        self.assertEqual(summary["attempts"], 3)
        self.refused(source, "seek:2/1:0:1/2", SEEK,
                     "no random-access picture at or before the target in both layers")

    def test_mp4_layers_are_tied_by_the_track_reference(self):
        source = self.source("tied.mp4", "strict=unofficial", "el_tag=dvh1",
                             f"rate={RATE}")
        self.refused(source, "all", ASSOCIATION,
                     "container ties no single base to the enhancement stream")
        # libavformat reads the reference and does not write it.
        data = source.read_bytes()
        boxes = [match.start() - 4 for match in re.finditer(b"trak", data)]
        moov = data.index(b"moov") - 4
        self.assertEqual(len(boxes), 2)
        self.assertGreater(moov, data.index(b"mdat"))  # so no chunk offset moves
        reference = struct.pack(">I4sI4sI", 20, b"tref", 12, b"vdep", 1)
        grown = bytearray(data)
        for at in (moov, boxes[1]):
            struct.pack_into(">I", grown, at, struct.unpack_from(">I", data, at)[0] + 20)
        at = boxes[1] + 8 + struct.unpack_from(">I", data, boxes[1] + 8)[0]  # after tkhd
        grown[at:at] = reference
        source.write_bytes(grown)
        linear = self.linear(source)
        (inverse, pairs), _ = self.read(source, "seek:3/1:0", "seek:2/1:0")
        self.assertEqual((inverse, pairs), (linear[36:], linear[24:]))

    def test_transport_stream(self):
        try:
            source = self.source("tied.ts", f"rate={RATE}")
        except subprocess.CalledProcessError as failure:
            if failure.returncode != 2:
                raise
            self.skipTest("this libavformat has no transport streams")
        untied = source.read_bytes()
        source.write_bytes(tie_transport_layers(untied, 0x100, 0x101, 0))
        linear = self.linear(source)
        source.write_bytes(tie_transport_layers(untied, 0x100, 0x101, 15))
        self.assertEqual(self.linear(source), linear)
        start = linear[0]["pts"]
        ticks = 90000 // RATE
        self.assertEqual([row["pts"] - start for row in linear],
                         [n * ticks for n in range(PICTURES)])
        # The demuxer's own seek to the first keyframes lands behind them.
        targets = [(n, start + n * ticks + late) for n in reversed(range(PICTURES))
                   for late in (0, ticks - 1)]
        pairs, summaries = self.read(source, *(f"seek:{at}/90000:3" for _, at in targets))
        for (n, at), got, summary in zip(targets, pairs, summaries):
            with self.subTest(at=at):
                self.assertEqual(got, linear[n:n + 3])
                self.assertEqual(summary["bl_start"] - start, max(
                    90000 * key for key in KEYS["bl"] if key * RATE <= n))
                self.assertEqual(summary["el_start"] - start, max(
                    90000 * key for key in KEYS["el"] if key * RATE <= n))
        # Here the start of the file is too far back to be read from, as it is
        # for most of a film. The demuxer seeks by decode time and lands on any
        # packet, so the reader has to step back to the keyframes.
        operations = [f"seek:{start + n * ticks + late}/90000:3:13/12"
                      for n, late in ((27, ticks - 1), (28, 0), (36, ticks - 1), (37, 0))]
        pairs, _ = self.read(source, *operations)
        self.assertEqual(pairs, [linear[n:n + 3] for n in (27, 28, 36, 37)])
        # One lost packet: the decoder conceals it, so the pixels would be wrong.
        whole = source.read_bytes()
        lost = [at for at in range(0, len(whole), 188)
                if whole[at + 1] & 0x5f == 1 and whole[at + 2] == 1]  # EL, inside a picture
        damaged = self.work / "damaged.ts"
        at = lost[len(lost) // 2]
        damaged.write_bytes(whole[:at] + whole[at + 188:])
        self.refused(damaged, "all", FAILED, "damaged packet")
        # Outside the look-back the start of the file is no candidate.
        self.refused(source, f"seek:{start + 11 * ticks}/90000:0:1/2", SEEK,
                     "no random-access picture at or before the target in both layers")

    def test_every_target_matches_the_linear_decode(self):
        source = self.staggered()
        linear = self.linear(source)
        self.assertEqual([row["pts"] for row in linear], [picture_time(n) for n in range(PICTURES)])
        # On each picture's own time, and just before the next. In one
        # process, so each seek also replaces one that is still in flight.
        targets = [(n, picture_time(n) + late) for n in reversed(range(PICTURES))
                   for late in (0, 82)]
        operations = [f"seek:{at}/1000:3" for _, at in targets]
        for threads in (1, 4):
            pairs, summaries = self.read(source, *operations, threads=threads)
            for (n, at), got, summary in zip(targets, pairs, summaries):
                with self.subTest(threads=threads, at=at):
                    self.assertEqual(got, linear[n:n + 3])
                    self.assertLessEqual(summary["peak_frames"], 32)
        # More threads than the window has room for are not used.
        (got,), _ = self.read(source, "all", threads=32)
        self.assertEqual(got, linear)
        # A fresh process has no earlier state to hide behind.
        for n in (0, 14, 15, 23, 24, 35, 36, 47):
            (got,), _ = self.read(source, f"seek:{picture_time(n)}/1000:0")
            self.assertEqual(got, linear[n:])

    def test_layouts(self):
        targets = (0, 14, 15, 23, 24, 30, 35, 36, 47)
        operations = [f"seek:{picture_time(n)}/1000:0" for n in targets]
        for name, *options in (
                ("el-first.mkv", "order=el", "cluster_time_limit=240"),
                ("rpu-on-base.mkv", "rpu=bl", "cluster_time_limit=240"),
                # Real files' enhancement records often claim a base layer too.
                ("claims-base.mkv", "el_claims_base=1", "cluster_time_limit=240"),
                ("one-cluster.mkv",),
                # Unknown-size clusters and no cues.
                ("live.mkv", "live=1", "cluster_time_limit=240")):
            with self.subTest(name):
                source = self.source(name, *options)
                linear = self.linear(source)
                pairs, _ = self.read(source, *operations)
                for n, got in zip(targets, pairs):
                    self.assertEqual(got, linear[n:])

    def join(self, source, base, enhancement, *seek):
        """Joined to single-track access units, then split and decoded again."""
        return subprocess.run([str(self.work / "join_pairs"), str(source), str(base),
                               str(enhancement), *map(str, seek)],
                              capture_output=True, text=True, timeout=60)

    def test_joined_access_units_hold_both_layers_of_one_picture(self):
        for name, layers, *options in (("joined.mkv", (0, 1)),
                                       ("joined-el-first.mkv", (1, 0), "order=el"),
                                       ("joined.mp4", (0, 1), "rate=12")):
            source = self.source(name, *options, enhancement="paired")
            # Keyframes are at 0, 1 and 2 s.
            for seek, first in (((), 0), ((0.5,), 0), ((1.5,), 12), ((2,), 24), ((3.9,), 24)):
                with self.subTest(name, seek=seek):
                    done = self.join(source, *layers, *seek)
                    self.assertEqual((done.returncode, done.stderr), (0, ""))
                    rows = [json.loads(line) for line in done.stdout.splitlines()]
                    self.assertEqual([self.check_identity(row) for row in rows],
                                     list(range(first, PICTURES)))

    def test_tracks_that_do_not_correspond_are_not_joined(self):
        for name, enhancement, options, seek, reason in (
                ("other-order.mkv", "el", (), (), "layers decode in different orders"),
                ("other-start.mkv", "el", (), (1,), "both layers must start at one random-access picture"),
                ("lost.mkv", "paired", ("el_drop=31",), (), "base picture without an enhancement"),
                ("late.mkv", "paired", ("el_first=3",), (), None)):
            with self.subTest(name):
                done = self.join(self.source(name, *options, enhancement=enhancement), 0, 1, *seek)
                self.assertEqual(done.returncode, 4, done.stderr)
                if reason:
                    self.assertEqual(done.stderr.strip(), reason)

    def test_association_is_refused_unless_unambiguous(self):
        self.refused(self.staggered("undeclared.mkv", "config=0"), "all", ASSOCIATION,
                     "no stream declares a separate enhancement layer")
        self.refused(self.staggered("third.mkv", "extra=1"), "all", ASSOCIATION,
                     "more than one candidate base stream")
        # A single-track source, alone and beside an unrelated video track.
        single = ROOT / "tools/dv_quality/backends/combined/source.mkv"
        self.refused(single, "all", ASSOCIATION, "no base stream beside the enhancement stream")
        beside = self.work / "beside.mkv"
        subprocess.run([FFMPEG, "-nostdin", "-v", "error", "-i", str(self.work / "bl.mkv"),
                        "-i", str(single), "-map", "0:v", "-map", "1:v", "-c", "copy", str(beside)],
                       check=True, timeout=30)
        self.refused(beside, "all", ASSOCIATION, "a layer's access units carry both layers")
        self.refused(self.work / "bl.mkv", "all", ASSOCIATION,
                     "no stream declares a separate enhancement layer")

    def test_layers_that_do_not_correspond_are_refused(self):
        alone = "a picture has no partner at its presentation time"
        for name, option, operation, reason in (
                ("drop.mkv", "el_drop=31", "all", alone),
                ("drop.mkv", "el_drop=31", "seek:2/1:0", alone),
                # Every time still has a picture, one content step late.
                ("slip.mkv", "el_slip=31", "all", "layers advance by different picture counts"),
                ("slip.mkv", "el_slip=31", "seek:2/1:0", "layers advance by different picture counts"),
                ("swap.mkv", "el_swap=31", "seek:2/1:0", alone),
                # The layers agree with each other and not with their coding.
                ("both-swap.mkv", "swap=31", "seek:2/1:0",
                 "presentation times contradict picture order"),
                ("damaged.mkv", "rpu_damage=31", "seek:2/1:0",
                 "the decoder rejected a picture's metadata"),
                ("both.mkv", "rpu=both", "all", "a pair needs exactly one picture's metadata")):
            with self.subTest(name, operation=operation):
                self.refused(self.staggered(name, option), operation, PAIRING, reason)

    def test_a_refusal_keeps_the_pair_before_it(self):
        source = self.staggered("drop.mkv", "el_drop=31")
        done = subprocess.run([str(self.work / "read_pairs"), str(source), "1",
                               f"seek:{picture_time(30)}/1000:0"],
                              capture_output=True, text=True, timeout=60)
        self.assertEqual((done.returncode, done.stderr.strip()),
                         (PAIRING, "a picture has no partner at its presentation time"))
        self.assertEqual([self.check_identity(json.loads(line))
                          for line in done.stdout.splitlines()], [30])
        # The picture asked for is the missing one: 30 is not an answer.
        done = subprocess.run([str(self.work / "read_pairs"), str(source), "1",
                               f"seek:{picture_time(31)}/1000:0"],
                              capture_output=True, text=True, timeout=60)
        self.assertEqual((done.returncode, done.stdout), (PAIRING, ""))

    def test_a_gap_closed_before_the_start_is_not_seen(self):
        """A limit, not a feature: once times are closed up, only the picture
        order across the gap shows it. A seek past the gap never reads that."""
        source = self.staggered("slip.mkv", "el_slip=31")
        done = subprocess.run([str(self.work / "read_pairs"), str(source), "1", "seek:3/1:3"],
                              capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0)
        first = json.loads(done.stdout.splitlines()[0])
        self.assertEqual(round((first["bl_luma"] - LUMA["bl"](0)) / 16), 36)
        self.assertEqual(round((first["el_luma"] - LUMA["el"](0)) / -16), 37)

    def test_seeks_without_a_start_for_both_layers_are_refused(self):
        # The enhancement track begins after its first keyframe.
        source = self.staggered("headless.mkv", "el_first=3")
        self.refused(source, "seek:1/2:0", SEEK,
                     "no random-access picture at or before the target in both layers")
        (pairs,), (summary,) = self.read(source, "seek:2/1:0")
        self.assertEqual([self.check_identity(row) for row in pairs], list(range(24, PICTURES)))
        self.assertEqual(summary["el_start"], 1250)
        self.refused(self.staggered(), "seek:5/1:0", SEEK, "target past the last picture")


if __name__ == "__main__":
    unittest.main()
