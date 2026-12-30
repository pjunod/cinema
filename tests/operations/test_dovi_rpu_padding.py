"""The strict FFmpeg decoder and the Rust parser agree on real RPU padding.

The Rust half is `rpu_padding_samples_parse_as_recorded` in plurx-core. The
decoder half needs a built Cinema FFmpeg:

    PLURX_TEST_MANAGED_FFMPEG=/path/to/ffmpeg \\
        python3 -m unittest tests.operations.test_dovi_rpu_padding
"""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dovi_rpu_samples  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
CLIP = ROOT / "crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4"
RPU_NAL_TYPE = 62


def box(data, path, start=0, end=None):
    """(payload start, box end) of the first box at `path`."""
    end = len(data) if end is None else end
    at = start
    while at < end:
        size, kind = struct.unpack_from(">I4s", data, at)
        if kind == path[0]:
            return (at + 8, at + size) if len(path) == 1 else box(data, path[1:], at + 8, at + size)
        at += size
    raise AssertionError(f"no {path[0]} box")


def with_rpu(clip, rpu):
    """The clip with every access unit's RPU replaced, in a new trailing mdat."""
    out = bytearray(clip)
    table = [b"moov", b"trak", b"mdia", b"minf", b"stbl"]
    stsz = box(clip, table + [b"stsz"])[0]
    stsc = box(clip, table + [b"stsc"])[0]
    stco = box(clip, table + [b"stco"])[0]
    fixed, count = struct.unpack_from(">II", clip, stsz + 4)
    assert fixed == 0
    sizes = struct.unpack_from(f">{count}I", clip, stsz + 12)
    runs = [struct.unpack_from(">III", clip, stsc + 8 + 12 * n)
            for n in range(struct.unpack_from(">I", clip, stsc + 4)[0])]
    chunks = struct.unpack_from(">I", clip, stco + 4)[0]
    mdat = bytearray()
    base = len(clip) + 8
    sample = replaced = 0
    for chunk in range(chunks):
        at = struct.unpack_from(">I", clip, stco + 8 + 4 * chunk)[0]
        struct.pack_into(">I", out, stco + 8 + 4 * chunk, base + len(mdat))
        for _ in range([run[1] for run in runs if run[0] <= chunk + 1][-1]):
            start = len(mdat)
            end = at + sizes[sample]
            while at < end:
                length = struct.unpack_from(">I", clip, at)[0]
                unit = clip[at + 4:at + 4 + length]
                if (unit[0] >> 1) & 0x3F == RPU_NAL_TYPE:
                    unit = rpu
                    replaced += 1
                mdat += struct.pack(">I", len(unit)) + unit
                at += 4 + length
            struct.pack_into(">I", out, stsz + 12 + 4 * sample, len(mdat) - start)
            sample += 1
    assert sample == replaced == count
    return bytes(out) + struct.pack(">I4s", len(mdat) + 8, b"mdat") + bytes(mdat)


class DoviRpuPaddingCase(unittest.TestCase):
    def test_recorded_samples_match_their_generator(self):
        self.assertEqual(json.loads(dovi_rpu_samples.SAMPLES.read_text()),
                         dovi_rpu_samples.document())

    @unittest.skipUnless(os.environ.get("PLURX_TEST_MANAGED_FFMPEG"),
                         "set PLURX_TEST_MANAGED_FFMPEG to the built Cinema FFmpeg")
    def test_strict_decoder_accepts_padding_and_refuses_malformed_rpus(self):
        ffmpeg = os.environ["PLURX_TEST_MANAGED_FFMPEG"]
        capsule = Path(ffmpeg).parent / "provenance/linux-dolby-package.json"
        if (capsule.is_file()
                and "dovi_alignment_patch_sha256" not in json.loads(capsule.read_text())["source"]):
            self.skipTest("this published media runtime predates the alignment patch")
        clip = CLIP.read_bytes()
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "in.mp4"
            output = Path(directory) / "out.framehash"
            for sample in dovi_rpu_samples.document()["samples"]:
                source.write_bytes(with_rpu(clip, bytes.fromhex(sample["nal"])))
                # Production's `explode`, and the scanner's `crccheck+explode`.
                for detect in ("explode", "crccheck+explode"):
                    if detect == "explode" and sample["name"].endswith("bad-crc"):
                        continue  # CRC checking is what `crccheck` selects
                    with self.subTest(sample=sample["name"], err_detect=detect):
                        run = subprocess.run(
                            [ffmpeg, "-v", "error", "-nostdin", "-y", "-xerror",
                             "-c:v", "hevc", "-strict_dovi", "1", "-err_detect", detect,
                             "-i", str(source), "-map", "0:v:0", "-frames:v", "2",
                             "-f", "framehash", str(output)],
                            capture_output=True, text=True, timeout=60)
                        self.assertEqual(run.returncode == 0, sample["ffmpeg_accepts"],
                                         f"{sample['why']}: {run.stderr[-600:]}")


if __name__ == "__main__":
    unittest.main()
