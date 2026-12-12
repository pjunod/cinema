"""FEL layer pairing: the offline test matrix keeps its outcomes, and its
model of the helper's strict rule still describes the helper.

tools/dv_processing/diagnostics/fel_pair_matrix runs pairing methods over
synthetic dual-layer streams whose picture identities are known: reordered
decode, absent timestamps, independent random access, leading pictures, late
layers, old frames after a seek, and drain. The helper's own rule (equal PTS
and duration at the head of each layer, a typed refusal otherwise) must come
out of every scenario with no wrong pair and no base picture output alone.
That rule lives in segment_decode_render.c, which needs decoders and a GPU to
run, so the matrix carries a model of it; the second test fails when the
helper's text stops matching the model.

The matrix also models the decoders. Where an ffmpeg with libx265 and the
libavcodec headers are installed, the last test encodes small real streams,
runs the same methods against libavcodec's HEVC decoder configured as the
helper configures it, and requires the model to predict every outcome.
"""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / "tools/dv_processing"
MATRIX = TOOLS / "diagnostics/fel_pair_matrix"
# Cinema's bounded pairing prototype, added by pull request #2455.
PROTOTYPE = TOOLS / "diagnostics/fel_pairing/pairing.h"

# The test matrix the Hades comparison proposal asks for (section 5.5).
REQUIRED_COVERAGE = {
    "reordered decode", "absent timestamps", "independent random access",
    "leading pictures", "late layer", "old frames after a seek", "drain",
}


def run(source, libraries=(), prepare=None):
    """Build one C test with the undefined-behaviour sanitizer, run it and
    return the JSON lines it prints. Its own checks decide its exit status.
    `prepare` makes the directory the test reads, named as its argument."""
    with tempfile.TemporaryDirectory() as directory:
        binary = Path(directory) / source.stem
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra",
                        "-Werror", "-fsanitize=undefined",
                        "-fno-sanitize-recover=undefined", str(source),
                        *libraries, "-o", str(binary)], check=True, timeout=60)
        arguments = []
        if prepare:
            arguments.append(str(Path(directory) / "input"))
            prepare(arguments[0])
        output = subprocess.run([str(binary), *arguments], check=True, timeout=120,
                                stdout=subprocess.PIPE, text=True).stdout
    return [json.loads(line) for line in output.splitlines()]


def libavcodec():
    """Compiler arguments for the installed libavcodec, or None. Its headers
    are named as system headers: they are not this test's to warn about."""
    if not shutil.which("pkg-config"):
        return None
    found = subprocess.run(["pkg-config", "--cflags-only-I", "--libs",
                            "libavcodec", "libavutil"],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    if found.returncode:
        return None
    return [re.sub(r"^-I", "-isystem", argument) for argument in found.stdout.split()]


def hevc_encoder():
    ffmpeg = shutil.which(os.environ.get("FFMPEG", "ffmpeg"))
    if not ffmpeg:
        return False
    listed = subprocess.run([ffmpeg, "-hide_banner", "-encoders"],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    return listed.returncode == 0 and "libx265" in listed.stdout


@unittest.skipUnless(os.name == "posix", "the matrix builds with the host C compiler")
class FelPairMatrixTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.lines = run(MATRIX / "test_pair_matrix.c")
        cls.runs = [line for line in cls.lines if line["kind"] == "run"]

    def test_strict_pairing_never_pairs_wrongly_or_outputs_a_base_picture_alone(self):
        covered = set()
        for row in self.runs:
            covered.update(part.strip() for part in row["covers"].split(";"))
            if row["policy"] in ("strict", "identity"):
                self.assertEqual((0, 0), (row["wrong_pairs"], row["base_only"]),
                                 f'{row["scenario"]} / {row["policy"]}')
        self.assertLessEqual(REQUIRED_COVERAGE, covered)
        # The matrix must be able to see a wrong pair: its negative control
        # makes some.
        self.assertGreater(sum(row["wrong_pairs"] for row in self.runs
                               if row["policy"] == "lenient_control"), 0)

    def test_strict_model_is_the_rule_the_helper_ships(self):
        helper = re.sub(r"\s+", " ", (TOOLS / "segment_decode_render.c").read_text())
        model = (MATRIX / "policies.h").read_text()
        window = re.search(r"#define PAIR_WINDOW (\d+)", helper).group(1)
        self.assertTrue(f"enum {{ FPM_WINDOW = {window} }};" in model,
                        f"the helper's pair window is {window}; the model's differs")
        self.assertTrue("#define DV_EXIT_PAIRING 4" in helper,
                        "a pairing refusal is no longer exit status 4")
        for pinned in (
                'need_pairing(bl->pts == el->pts && bl->duration == el->duration, '
                '"unmatched or ambiguous BL/EL PTS/duration");',
                'need_pairing(layer->count < PAIR_WINDOW, "pair window capacity");',
                'CODED_NEED_CLASS(base_only || picture.el == 1, '
                '"one enhancement-layer picture per coded AU", DV_EXIT_PAIRING);',
                'need(last_pts == AV_NOPTS_VALUE || bl->pts > last_pts, '
                '"duplicate/out-of-order paired frame");',
                'need(out->pts != AV_NOPTS_VALUE && '
                'avcodec_send_packet(layer->decoder, out) >= 0, '
                '"actual split PTS and decoder send");',
                'need(packet->pts != AV_NOPTS_VALUE && packet->duration > 0, '
                '"coded AU needs original PTS/positive duration");',
        ):
            # Not assertIn: its message would print the whole helper.
            self.assertTrue(pinned in helper, f"the helper no longer contains: {pinned}")
        # What the decoder model assumes about the helper's decoders: frame
        # workers only, four in software and one behind a GPU decoder, and an
        # error for anything they cannot decode.
        for pinned in (
                "out.decoder->thread_count = window_mode && !hw_device ? 4 : "
                "refit_mode && !hw_device ? refit_threads : 1;",
                "out.decoder->thread_type = FF_THREAD_FRAME;",
                "out.decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;",
                'need(window_done || result == AVERROR(EAGAIN) || result == AVERROR_EOF, '
                '"decoder receive");',
        ):
            self.assertTrue(pinned in helper, f"the helper no longer contains: {pinned}")
        self.assertTrue('"strict", true,' in re.sub(r"\s+", " ", model),
                        "the strict model's decoders no longer explode")
        real = (MATRIX / "test_real_decoders.c").read_text()
        for mirrored in ("decoder->thread_type = FF_THREAD_FRAME;",
                         "decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;",
                         "worker_counts[2] = {1, 4};",
                         '#define REAL_DECODER_RECEIVE "decoder receive"'):
            self.assertTrue(mirrored in real,
                            f"the real-decoder test no longer contains: {mirrored}")
        reasons = [line for line in self.lines if line["kind"] == "strict_reason"]
        self.assertEqual(12, len(reasons))
        for line in reasons:
            quoted = f'"{line["reason"]}"'
            self.assertTrue(quoted in helper, f"the helper no longer says {quoted}")
            typed = re.search(r"(need_pairing|CODED_NEED_CLASS)\([^;]*" + re.escape(quoted),
                              helper)
            self.assertEqual(line["refusal"] == "pairing", bool(typed), line["reason"])

    @unittest.skipUnless(PROTOTYPE.exists(),
                         "the pairing prototype (pull request #2455) is not in this tree")
    def test_prototype_and_identity_candidate_compare_as_recorded(self):
        rows = run(MATRIX / "test_prototype_parity.c")
        self.assertEqual({row["scenario"] for row in self.runs},
                         {row["scenario"] for row in rows})
        self.assertEqual(0, sum(row["prototype_wrong_pairs"] for row in rows))

    @unittest.skipUnless(libavcodec() and hevc_encoder(),
                         "needs an ffmpeg with libx265 and the libavcodec headers")
    def test_real_decoders_behave_as_the_matrix_models_them(self):
        def encode(directory):
            subprocess.run([sys.executable, "-B", str(MATRIX / "make_real_streams.py"),
                            directory], check=True, timeout=120)
        rows = run(MATRIX / "test_real_decoders.c", libavcodec(), encode)
        covered = set()
        for row in rows:
            where = f'{row["case"]} / {row["workers"]} workers / {row["policy"]}'
            covered.update(part.strip() for part in row["covers"].split(";"))
            # The decoder returned each picture with what its packet carried,
            # and nothing from before a flush.
            self.assertEqual((0, 0), (row["mislabelled_frames"],
                                      row["frames_from_before_a_flush"]), where)
            self.assertTrue(row["model_agrees"], where)
            if row["policy"] in ("strict", "identity"):
                self.assertEqual((0, 0), (row["wrong_pairs"], row["base_only"]), where)
        self.assertLessEqual(REQUIRED_COVERAGE, covered)
        self.assertEqual({1, 4}, {row["workers"] for row in rows})
        self.assertGreater(sum(row["wrong_pairs"] for row in rows
                               if row["policy"] == "lenient_control"), 0)


if __name__ == "__main__":
    unittest.main()
