"""The strict FFmpeg decoder and the Rust parser agree on real RPU padding.

The Rust half is `rpu_padding_samples_parse_as_recorded` in plurx-core. The
decoder half needs a built Cinema FFmpeg:

    PLURX_TEST_MANAGED_FFMPEG=/path/to/ffmpeg \\
        python3 -m unittest tests.operations.test_dovi_rpu_padding
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dovi_rpu_samples  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
CLIP = ROOT / "crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4"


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
                source.write_bytes(dovi_rpu_samples.with_rpu(clip, bytes.fromhex(sample["nal"])))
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
