"""Source preparation contracts; hardware/backend qualification is separate."""
import importlib.machinery
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def preparer():
    path = ROOT / "scripts/prepare-linux-dolby-ffmpeg"
    loader = importlib.machinery.SourceFileLoader("linux_dolby_source", str(path))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class LinuxDolbySourceCase(unittest.TestCase):
    def test_pinned_dovi_patches_are_identical_on_both_platforms(self):
        recipe = preparer()
        for name, expected in ((recipe.DOVI_FLAGS_PATCH, recipe.DOVI_FLAGS_PATCH_SHA256),
                               (recipe.DOVI_ALIGNMENT_PATCH, recipe.DOVI_ALIGNMENT_PATCH_SHA256)):
            with self.subTest(patch=name):
                linux = ROOT / "scripts/linux-video-ffmpeg-patches" / name
                macos = ROOT / "scripts/macos-video-ffmpeg-patches" / name
                self.assertEqual(recipe.digest(linux), expected)
                self.assertEqual(linux.read_bytes(), macos.read_bytes())

    @unittest.skipUnless(os.environ.get("PLURX_TEST_MANAGED_FFMPEG"),
                         "set PLURX_TEST_MANAGED_FFMPEG to the built Cinema FFmpeg")
    def test_dovi_feature_flags_survive_managed_copy(self):
        # Check the wire bytes. A Level 15 RPU can still give a DV2 label even
        # after the muxer silently zeroes the feature field.
        ffmpeg = os.environ["PLURX_TEST_MANAGED_FFMPEG"]
        fixture = ROOT / "crates/plurx-core/tests/fixtures/dv-synthetic/SYNTHETIC-cm4plus-p81.mp4"
        original = fixture.read_bytes()
        marker = b"\x00\x00\x00\x20dvvC"
        self.assertEqual(original.count(marker), 1)
        offset = original.index(marker) + len(marker)

        def copy(source, output, *options):
            subprocess.run([ffmpeg, "-v", "error", "-nostdin", "-y", "-i", str(source),
                            "-map", "0:v:0", "-c:v", "copy", "-strict", "unofficial",
                            *options, str(output)], check=True, timeout=15)
            return output.read_bytes()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "in.mp4"
            mkv = root / "via.mkv"
            for flags in (0, 0x200, 0x155, 0x3ff):
                with self.subTest(flags=flags):
                    sample = bytearray(original)
                    sample[offset + 4:offset + 6] = (0x1000 | flags).to_bytes(2, "big")
                    source.write_bytes(sample)
                    expected = sample[offset:offset + 24]
                    copy(source, mkv)
                    for input_path in (source, mkv):
                        output = copy(input_path, root / "out.mp4", "-movflags", "frag_keyframe+empty_moov")
                        self.assertEqual(output.count(marker), 1)
                        start = output.index(marker) + len(marker)
                        self.assertEqual(output[start:start + 24], expected)
            stripped = copy(source, root / "stripped.mp4", "-bsf:v", "dovi_rpu=strip=1")
            self.assertNotIn(marker, stripped)

    def test_wrong_source_archive_cannot_create_a_candidate(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "wrong.tar.gz"
            source.write_bytes(b"unbound source")
            output = Path(directory) / "candidate"
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                preparer().prepare(source, output)
            self.assertFalse(output.exists())

    def test_linux_strict_patch_preserves_reviewed_decoder_and_cpu_renderer(self):
        upstream = (ROOT / "scripts/macos-video-ffmpeg-patches/"
                    "0001-require-effective-dolby-and-hardware-decode.patch").read_text()
        retained = {"libavcodec/hevc/hevcdec.c", "libavcodec/hevc/hevcdec.h",
                    "libavfilter/vf_tonemapx.c"}
        expected = "".join("--- a/" + block for block in upstream.split("--- a/")[1:]
                           if block.splitlines()[0] in retained)
        actual = (ROOT / "scripts/linux-video-ffmpeg-patches/"
                  "0001-require-current-dolby-state.patch").read_text()
        self.assertEqual(actual, expected)
        self.assertNotIn("VideoToolbox", actual)
        self.assertNotIn("tonemap_videotoolbox", actual)
        self.assertIn("Required current-access-unit Dolby state missing", actual)
        self.assertIn("HEVC_NAL_EOB_NUT", actual)
        self.assertIn("signal_eotf", actual)


if __name__ == "__main__":
    unittest.main()
