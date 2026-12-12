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
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "test_pairing"
            subprocess.run(
                ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                 str(DIAGNOSTICS / "fel_pairing/test_pairing.c"), "-o", str(binary), "-lm"],
                check=True,
            )
            subprocess.run([str(binary)], check=True)
