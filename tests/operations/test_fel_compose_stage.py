"""The pq-ccm001-* composition stage's shader matches the CCM 001 reference.

tools/dv_processing/fel_compose.h composes the FEL on the GPU in exact
integers; tools/dv_processing/fel_reference_composer.h is the independent
reference it must equal code for code (FEL reference composition plan,
milestone 5.3). Without a GPU, the shader's GLSL is compiled unchanged as
C++ (controls/fel_compose_cpu_port.py) and run on seeded synthetic vectors
through controls/run_fel_compose_parity.py against the reference's CLI. The
parity check must also fail when the shader drops clause 5.4.3.3's rounding
or the floor of negative residuals: a 1-code allowance would pass both.

Driver behaviour, GPU precision and descriptor binding remain the job of the
GPU control (controls/fel_compose_control.c) run by the same script.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / "tools/dv_processing"
sys.path.insert(0, str(TOOLS / "controls"))
import fel_compose_cpu_port  # noqa: E402

CASES = 48


@unittest.skipUnless(os.name == "posix", "the controls build with the host compilers")
class FelComposeStageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cc, cxx = os.environ.get("CC", "cc"), os.environ.get("CXX", "c++")
        if not shutil.which(cc) or not shutil.which(cxx):
            raise RuntimeError("C and C++ compilers required for the composition stage regression")
        cls.cxx = cxx
        cls.scratch = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.scratch.cleanup)
        cls.tmp = Path(cls.scratch.name)
        cls.oracle = cls.tmp / "fel_reference_compose"
        subprocess.run([cc, "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
                        str(TOOLS / "diagnostics/fel_quality/fel_reference_compose.c"),
                        "-o", str(cls.oracle)], check=True, timeout=120)
        cls.port = fel_compose_cpu_port.build(cls.tmp / "fel_compose_cpu_port", cxx)

    def invoke(self, name, *selection, control=None, shared=None):
        out = self.tmp / f"{name}.json"
        run = subprocess.run([sys.executable, str(TOOLS / "controls/run_fel_compose_parity.py"),
                              "--control", (control or self.port).name, "--oracle", self.oracle.name,
                              "--work", str(self.tmp / f"{name}-work"), "--out", str(out), *selection,
                              *(("--share-report", str(shared)) if shared else ())],
                             cwd=self.tmp, capture_output=True, text=True, timeout=900)
        return run, out

    def parity(self, control, name):
        run, out = self.invoke(name, "--synthetic", str(CASES), control=control)
        self.assertTrue(out.exists(), run.stderr[-2000:])
        return json.loads(out.read_text())

    def capture_fixture(self, name):
        capture = self.tmp / name
        capture.mkdir()
        picture = struct.pack("<24H", *range(64, 88))
        residual = struct.pack("<24H", *[512] * 24)
        rpu = bytes.fromhex("7c0102")
        pair = {"kind": "accepted_source_pair", "frame": 0, "pts": "40/1000", "duration": "40/1000",
                "rpu_offset": 0, "rpu_size": len(rpu), "rpu_sha256": hashlib.sha256(rpu).hexdigest()}
        for layer, raw in (("bl", picture), ("el", residual)):
            (capture / f"{layer}.yuv").write_bytes(raw)
            pair.update({f"{layer}_width": 4, f"{layer}_height": 4, f"{layer}_offset": 0,
                         f"{layer}_sha256": hashlib.sha256(raw).hexdigest()})
        (capture / "rpus.bin").write_bytes(rpu)
        (capture / "events.jsonl").write_text(json.dumps(pair) + "\n")
        curve = {"pivots": [0, 1023], "pieces": [{"mapping_idc": 0, "poly_order": 1, "poly_coef": [0, 1 << 23]}],
                 "nlq_offset": 512, "slope": 1 << 22, "threshold": 0, "vdr_in_max": 1 << 23}
        meta = {"frame": 0, "pts_ticks": 40, "rpu_sha256": pair["rpu_sha256"],
                "header": {"coef_log2_denom": 23, "bl_bit_depth": 10, "el_bit_depth": 10,
                           "vdr_bit_depth": 12, "disable_residual_flag": 0},
                "mapping": {"num_x_partitions": 1, "num_y_partitions": 1, "nlq_method_idc": 0,
                            "curves": [curve] * 3}}
        (capture / "metadata.jsonl").write_text(json.dumps(meta) + "\n")
        (capture / "summary.json").write_text(json.dumps(
            {"capture_complete": True, "time_base": "1/1000", "selected_frames": 1}))
        return capture, pair, meta

    def test_capture_comparison_and_redacted_opt_in_report(self):
        capture, pair, _ = self.capture_fixture("private-title-path")
        shared = self.tmp / "share.json"
        run, out = self.invoke("capture", "--capture", str(capture), "--frames", "0", shared=shared)
        self.assertEqual(run.returncode, 0, run.stderr)
        row, = json.loads(out.read_text())["cases"]
        self.assertIn("private-title-path", row["case"])
        self.assertEqual(row["bl_sha256"], pair["bl_sha256"])
        self.assertEqual(row["rpu_sha256"], pair["rpu_sha256"])
        report_text = shared.read_text()
        self.assertNotIn("private-title-path", report_text)
        self.assertNotIn(pair["rpu_sha256"], report_text)
        self.assertNotIn("pts", report_text)
        self.assertNotIn(str(self.tmp), report_text)
        report = json.loads(report_text)
        self.assertEqual(report["scope"], "offline_composer_parity")
        self.assertEqual(report["cases_by_kind_and_status"]["capture"]["match"], 1)
        self.assertEqual(report["cases_by_kind_and_status"]["synthetic"]["match"], 0)

    def test_capture_comparison_rejects_duplicate_frame_through_path_alias(self):
        capture, _, _ = self.capture_fixture("duplicate-capture")
        alias = self.tmp / "capture-alias"
        alias.symlink_to(capture, target_is_directory=True)
        shared = self.tmp / "duplicate-shared.json"
        run, out = self.invoke("duplicate", "--capture", str(capture), "--frames", "0",
                               "--capture", str(alias), "--frames", "0", shared=shared)
        self.assertEqual(run.returncode, 2)
        self.assertIn("capture frame selected more than once", run.stderr)
        self.assertFalse(out.exists())
        self.assertFalse(shared.exists())

    def test_capture_comparison_rejects_wrong_frame_metadata_and_raw_planes(self):
        capture, _, meta = self.capture_fixture("bound-capture")
        metadata = capture / "metadata.jsonl"
        metadata.write_text(json.dumps({**meta, "pts_ticks": 80}) + "\n")
        run, out = self.invoke("wrong-pts", "--capture", str(capture), "--frames", "0")
        self.assertEqual(run.returncode, 2)
        self.assertIn("metadata does not identify", run.stderr)
        self.assertFalse(out.exists())
        metadata.write_text(json.dumps(meta) + "\n")
        (capture / "bl.yuv").write_bytes(bytes(48))
        run, out = self.invoke("wrong-planes", "--capture", str(capture), "--frames", "0")
        self.assertEqual(run.returncode, 2)
        self.assertIn("bl.yuv does not match", run.stderr)
        self.assertFalse(out.exists())

    def test_comparison_rejects_incomplete_output_and_removes_scratch(self):
        control = self.tmp / "short-control"
        control.write_text('#!/bin/sh\nprintf xx > "$9"\n')
        control.chmod(0o700)
        run, out = self.invoke("short", "--synthetic", "1", control=control)
        self.assertEqual(run.returncode, 1, run.stderr)
        case, = json.loads(out.read_text())["cases"]
        self.assertIn("invalid frame size", case["error"])
        self.assertEqual(list((self.tmp / "short-work").iterdir()), [])

    def test_shader_matches_reference_code_for_code(self):
        result = self.parity(self.port, "stage")
        self.assertEqual(result["verdict"], "pass", result["failed"])
        cases = result["cases"]
        self.assertEqual(len(cases), CASES)
        matched = [c for c in cases if c["status"] == "match"]
        # The seeded set spans what the stage admits: both EL sizes, both
        # chroma layouts, parameters past clause 5.3.3's bounds (refused by
        # both) and pictures that are not clipped flat.
        self.assertTrue(any(c["el_width"] == c["width"] for c in matched))
        self.assertTrue(any(2 * c["el_width"] == c["width"] for c in matched))
        self.assertTrue(any(c["interleaved_chroma"] for c in matched))
        self.assertTrue(any(c["status"] == "both refused" for c in cases))
        self.assertTrue(any(p["clipped_fraction"] < 0.25 and p["distinct_codes"] > 100
                            for c in matched for p in c["planes"].values()))

    def test_parity_fails_without_output_rounding(self):
        port = fel_compose_cpu_port.build(self.tmp / "no-rounding", self.cxx,
                                          ("+ (1 << (15 - hdr));", "+ 0;"))
        self.assertEqual(self.parity(port, "no-rounding")["verdict"], "fail")

    def test_parity_fails_without_negative_residual_floor(self):
        port = fel_compose_cpu_port.build(self.tmp / "no-floor", self.cxx,
                                          ("num += (UINT64_C(1) << shift) - 1;", "num += 0;"))
        self.assertEqual(self.parity(port, "no-floor")["verdict"], "fail")


if __name__ == "__main__":
    unittest.main()
