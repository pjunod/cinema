"""FEL layer pairing: the offline test matrix keeps its outcomes, and its
model of the helper's strict rule still describes the helper.

tools/dv_processing/diagnostics/fel_pair_matrix runs pairing methods over
synthetic dual-layer streams whose picture identities are known: reordered
decode, absent timestamps, independent random access, leading pictures, late
layers, old frames after a seek, and drain. The helper's own rule (equal PTS
and duration at the head of each layer, a typed refusal otherwise) must
reject or pair correctly on intact inputs. The drift control counts wrong
pairs when the layers lose different pictures. The rule lives in
segment_decode_render.c, which needs decoders and a GPU to run, so the matrix
carries a model of it. A source check catches changes to that rule.

The matrix also models the decoders. Where an ffmpeg with a 10-bit libx265
and a recent enough libavcodec are installed, a third test encodes small real
streams, runs the same methods against libavcodec's HEVC decoder configured as
the helper configures it, and requires the model to predict every outcome. A
host without them skips that test and says what it lacks; with
PLURX_FEL_PAIR_REAL_DECODERS=required it fails the test instead.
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
from unittest import mock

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


# Set to "required" where the real-decoder test has to count: a host that
# cannot run it then fails the test instead of skipping it.
REAL_DECODERS = "PLURX_FEL_PAIR_REAL_DECODERS"
REAL_DECODER_TEST = "test_real_decoders_behave_as_the_matrix_models_them"


def build(source, binary, libraries=()):
    """The command that builds one C test with the undefined-behaviour
    sanitizer."""
    return [os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra", "-Werror",
            "-fsanitize=undefined", "-fno-sanitize-recover=undefined", str(source),
            *libraries, "-o", str(binary)]


def run(source, libraries=(), prepare=None):
    """Build one C test, run it and return the JSON lines it prints. Its own
    checks decide its exit status. `prepare` makes the directory the test
    reads, named as its argument."""
    with tempfile.TemporaryDirectory() as directory:
        binary = Path(directory) / source.stem
        subprocess.run(build(source, binary, libraries), check=True, timeout=60)
        arguments = []
        if prepare:
            arguments.append(str(Path(directory) / "input"))
            prepare(arguments[0])
        output = subprocess.run([str(binary), *arguments], check=True, timeout=120,
                                stdout=subprocess.PIPE, text=True).stdout
    return [json.loads(line) for line in output.splitlines()]


def decoder_support():
    """Compiler arguments for a libavcodec the real-decoder test can use, then
    None; or None, then what the installed one lacks. Its headers are named as
    system headers: they are not this test's to warn about."""
    if not shutil.which("pkg-config"):
        return None, "there is no pkg-config to find libavcodec with"
    found = subprocess.run(["pkg-config", "--cflags-only-I", "--libs",
                            "libavcodec", "libavutil"],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    if found.returncode:
        return None, "pkg-config finds no libavcodec and libavutil"
    libraries = [re.sub(r"^-I", "-isystem", argument) for argument in found.stdout.split()]
    with tempfile.TemporaryDirectory() as directory:
        probe = Path(directory) / "probe"
        built = subprocess.run(build(MATRIX / "probe_libavcodec.c", probe, libraries),
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               text=True, timeout=60)
        if built.returncode:
            said = [line for line in built.stdout.splitlines() if "error" in line]
            return None, ("the installed libavcodec does not build the probe"
                          + (f": {said[0].strip()}" if said else ""))
        ran = subprocess.run([str(probe)], stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True, timeout=60)
        if ran.returncode:
            return None, (ran.stdout.strip().splitlines() or
                          ["the libavcodec probe does not run"])[-1]
    return libraries, None


def encoder_support():
    """None where make_real_streams.py can encode its streams, or what the
    host lacks. A failure of the script itself is an error, not a reason."""
    probed = subprocess.run([sys.executable, "-B", str(MATRIX / "make_real_streams.py"),
                             "--probe"], stdout=subprocess.PIPE, text=True, timeout=120)
    if probed.returncode == 0:
        return None
    if probed.returncode != 3 or not probed.stdout.strip():
        raise subprocess.CalledProcessError(probed.returncode, probed.args, probed.stdout)
    return probed.stdout.strip()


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
                # A full window refuses after recording decoder evidence (#2513).
                'if (layer->count >= PAIR_WINDOW) { av_frame_free(&frame); '
                'finish_decoder_evidence("refused"); if (base_only) '
                'need(0, "pair window capacity"); else '
                'need_pairing(0, "pair window capacity"); }',
                'CODED_NEED_CLASS(base_only || picture.el == 1, '
                '"one enhancement-layer picture per coded AU", DV_EXIT_PAIRING);',
                'need(last_pts == AV_NOPTS_VALUE || bl->pts > last_pts, '
                '"duplicate/out-of-order paired frame");',
                'need_decoder(out->pts != AV_NOPTS_VALUE, "actual split PTS and decoder send");',
                'int sent = avcodec_send_packet(layer->decoder, out);',
                'need_decoder(sent >= 0, "actual split PTS and decoder send");',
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
                'need_decoder(window_done || result == AVERROR(EAGAIN) || result == AVERROR_EOF, '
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

    def test_real_decoders_behave_as_the_matrix_models_them(self):
        libraries, lacking = decoder_support()
        lacking = lacking or encoder_support()
        if lacking and os.environ.get(REAL_DECODERS) == "required":
            self.fail(f"{REAL_DECODERS}=required, but {lacking}")
        if lacking:
            self.skipTest(lacking)

        def encode(directory):
            subprocess.run([sys.executable, "-B", str(MATRIX / "make_real_streams.py"),
                            directory], check=True, timeout=120)
        rows = run(MATRIX / "test_real_decoders.c", libraries, encode)
        covered = set()
        drift_workers = set()
        for row in rows:
            where = f'{row["case"]} / {row["workers"]} workers / {row["policy"]}'
            covered.update(part.strip() for part in row["covers"].split(";"))
            # The decoder returned each picture with what its packet carried,
            # and nothing from before a flush.
            self.assertEqual((0, 0), (row["mislabelled_frames"],
                                      row["frames_from_before_a_flush"]), where)
            self.assertTrue(row["model_agrees"], where)
            if row["case"] == "layer_drift" and row["policy"] == "strict":
                drift_workers.add(row["workers"])
                self.assertEqual((15, 8, 0), (row["exact_pairs"], row["wrong_pairs"],
                                              row["base_only"]), where)
            elif row["policy"] in ("strict", "identity"):
                self.assertEqual((0, 0), (row["wrong_pairs"], row["base_only"]), where)
        self.assertEqual({1, 4}, drift_workers)
        self.assertLessEqual(REQUIRED_COVERAGE, covered)
        self.assertEqual({1, 4}, {row["workers"] for row in rows})
        self.assertGreater(sum(row["wrong_pairs"] for row in rows
                               if row["policy"] == "lenient_control"), 0)


# libavcodec's public names as FFmpeg 5.1 has them, cut down to what
# probe_libavcodec.c touches: no AV_CODEC_FLAG_COPY_OPAQUE, no
# AV_FRAME_FLAG_KEY, and a frame's duration under its old name.
OLD_AVCODEC_H = """
typedef struct AVBufferRef AVBufferRef;
typedef struct AVPacket { AVBufferRef *opaque_ref; } AVPacket;
typedef struct AVCodecParserContext AVCodecParserContext;
typedef struct AVCodec AVCodec;
enum AVCodecID { AV_CODEC_ID_HEVC = 173 };
AVPacket *av_packet_alloc(void);
void av_packet_free(AVPacket **packet);
AVCodecParserContext *av_parser_init(int codec_id);
void av_parser_close(AVCodecParserContext *parser);
const AVCodec *avcodec_find_decoder(enum AVCodecID id);
"""
OLD_FRAME_H = """
typedef struct AVFrame { struct AVBufferRef *opaque_ref; long long pkt_duration; } AVFrame;
AVFrame *av_frame_alloc(void);
void av_frame_free(AVFrame **frame);
"""


@unittest.skipUnless(os.name == "posix", "the stand-in tools are shell scripts")
class RealDecoderHostTests(unittest.TestCase):
    """A host that cannot run the real-decoder test skips it and says why, or
    fails it where the run is required. Each host here is a stand-in tool."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)

    def tool(self, name, script):
        path = self.directory / name
        path.write_text("#!/bin/sh\n" + script)
        path.chmod(0o755)
        return path

    def host(self, **environment):
        """This host with the stand-in tools ahead of its own."""
        return mock.patch.dict(os.environ, {
            "PATH": f'{self.directory}{os.pathsep}{os.environ["PATH"]}', **environment})

    def test_libavcodec_of_ffmpeg_5_1_is_a_reason_not_a_build_failure(self):
        for header, text in (("libavcodec/avcodec.h", OLD_AVCODEC_H),
                             ("libavutil/frame.h", OLD_FRAME_H)):
            (self.directory / "include" / header).parent.mkdir(parents=True)
            (self.directory / "include" / header).write_text(text)
        self.tool("pkg-config", f'echo "-I{self.directory}/include"\n')
        with self.host():
            libraries, lacking = decoder_support()
        self.assertIsNone(libraries)
        self.assertIn("does not build the probe", lacking)
        self.assertIn("AV_CODEC_FLAG_COPY_OPAQUE", lacking)

    def test_absent_libavcodec_is_a_reason(self):
        self.tool("pkg-config", "exit 1\n")
        with self.host():
            self.assertEqual((None, "pkg-config finds no libavcodec and libavutil"),
                             decoder_support())

    def test_encoder_without_10_bit_pictures_is_a_reason(self):
        ffmpeg = self.tool("ffmpeg", 'echo "Encoder libx265 [libx265 H.265 / HEVC]:"\n'
                           'echo "    Supported pixel formats: yuv420p yuvj420p yuv444p"\n')
        with self.host(FFMPEG=str(ffmpeg)):
            self.assertIn("does not encode 10-bit pictures", encoder_support())

    def test_ffmpeg_without_libx265_is_a_reason(self):
        ffmpeg = self.tool("ffmpeg", "echo \"Codec 'libx265' is not recognized by FFmpeg.\"\n")
        with self.host(FFMPEG=str(ffmpeg)):
            self.assertIn("has no libx265 encoder", encoder_support())
        with self.host(FFMPEG=str(self.directory / "absent")):
            self.assertIn("to encode with", encoder_support())

    def test_encoder_that_rejects_a_stream_is_a_reason(self):
        ffmpeg = self.tool("ffmpeg", 'case "$*" in *encoder=libx265*)\n'
                           '  echo "    Supported pixel formats: yuv420p yuv420p10le";;\n'
                           '*) cat >/dev/null; echo "unknown param radl" >&2; exit 1;; esac\n')
        with self.host(FFMPEG=str(ffmpeg)):
            lacking = encoder_support()
        self.assertIn("does not encode closed_b3_k8", lacking)
        self.assertIn("unknown param radl", lacking)

    def outcome(self, required):
        """The real-decoder test's result on a host without libavcodec."""
        self.tool("pkg-config", "exit 1\n")
        result = unittest.TestResult()
        with self.host():
            os.environ.pop(REAL_DECODERS, None)
            if required:
                os.environ[REAL_DECODERS] = "required"
            FelPairMatrixTests(REAL_DECODER_TEST).run(result)
        self.assertEqual((1, []), (result.testsRun, result.errors))
        return result

    def test_host_that_cannot_run_the_real_decoders_skips_and_says_why(self):
        result = self.outcome(required=False)
        self.assertEqual([], result.failures)
        self.assertEqual(["pkg-config finds no libavcodec and libavutil"],
                         [reason for _, reason in result.skipped])

    def test_required_run_fails_where_it_would_have_skipped(self):
        result = self.outcome(required=True)
        self.assertEqual([], result.skipped)
        self.assertEqual(1, len(result.failures))
        self.assertIn(f"{REAL_DECODERS}=required, but pkg-config finds no libavcodec",
                      result.failures[0][1])


if __name__ == "__main__":
    unittest.main()
