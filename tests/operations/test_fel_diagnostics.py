"""Exercise the offline tools without requiring FFmpeg or a media library."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


DIAGNOSTICS = Path(__file__).resolve().parents[2] / "tools/dv_processing/diagnostics"


class FelDiagnostics(unittest.TestCase):
    def test_census(self):
        subprocess.run(
            [sys.executable, "-B", "-m", "unittest", "discover", "-s",
             str(DIAGNOSTICS / "fel_census")], check=True,
        )

    def test_pairing_oracle(self):
        self.run_control(DIAGNOSTICS / "fel_pairing/test_pairing.c")

    def test_missing_el_requires_a_base_picture(self):
        self.run_control(DIAGNOSTICS.parent / "controls/test_refit_picture.c")

    def run_control(self, source):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "test_pairing"
            subprocess.run(
                ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                 str(source), "-o", str(binary), "-lm"],
                check=True,
            )
            subprocess.run([str(binary)], check=True)
