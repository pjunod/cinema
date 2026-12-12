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
"""
import json
import os
from pathlib import Path
import re
import subprocess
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


def run(source):
    """Build one C test with the undefined-behaviour sanitizer, run it and
    return the JSON lines it prints. Its own checks decide its exit status."""
    with tempfile.TemporaryDirectory() as directory:
        binary = Path(directory) / source.stem
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra",
                        "-Werror", "-fsanitize=undefined",
                        "-fno-sanitize-recover=undefined", str(source),
                        "-o", str(binary)], check=True, timeout=60)
        output = subprocess.run([str(binary)], check=True, timeout=30,
                                stdout=subprocess.PIPE, text=True).stdout
    return [json.loads(line) for line in output.splitlines()]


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


if __name__ == "__main__":
    unittest.main()
