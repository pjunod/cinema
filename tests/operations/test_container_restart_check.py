"""The opt-in restart lane fails unless every selected test ran and passed."""

from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
LOADER = importlib.machinery.SourceFileLoader(
    "container_restart_check", str(ROOT / "scripts/container-restart-check")
)
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
assert SPEC is not None
check = importlib.util.module_from_spec(SPEC)
sys.modules[LOADER.name] = check
LOADER.exec_module(check)

FAKE = """#!/usr/bin/env python3
import os, sys
if "--list" in sys.argv:
    print("\\n".join(name + ": test" for name in os.environ["FAKE_PRESENT"].split(",")))
    sys.exit()
name = sys.argv[sys.argv.index("--exact") + 1]
# A daemon of the test passes in every case.
print("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out")
if name == os.environ.get("FAKE_FAILS"):
    print("the host refused a namespace")
    print("test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 9 filtered out")
    sys.exit(101)
passed = 0 if name == os.environ.get("FAKE_IDLE") else 1
print(f"test result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 9 filtered out")
"""


class ContainerRestartCheckTests(unittest.TestCase):
    def run_check(self, *arguments, system="Linux", **environment):
        every = check.NAMESPACE_TESTS + check.CONTAINED_TESTS
        environment = {"FAKE_PRESENT": ",".join(every), **environment}
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "plurx_core"
            binary.write_text(FAKE)
            binary.chmod(0o755)
            output, errors = io.StringIO(), io.StringIO()
            with (
                mock.patch.dict("os.environ", environment),
                mock.patch.object(check.platform, "system", return_value=system),
                contextlib.redirect_stdout(output),
                contextlib.redirect_stderr(errors),
            ):
                if check.DELEGATED not in environment:
                    check.os.environ.pop(check.DELEGATED, None)
                status = check.main([str(binary), *arguments])
        return status, output.getvalue().splitlines(), errors.getvalue()

    def test_each_selected_test_gets_one_line(self):
        status, lines, _ = self.run_check()
        self.assertEqual(status, 0)
        for test in check.NAMESPACE_TESTS:
            self.assertEqual(sum(line.startswith("ok ") and test in line for line in lines), 1)
        for test in check.CONTAINED_TESTS:
            self.assertEqual(sum(line.startswith("not selected") and test in line for line in lines), 1)
        self.assertEqual(lines[-1], "9 of 9 selected tests passed")

    def test_a_delegated_root_selects_the_contained_tests(self):
        status, lines, _ = self.run_check(**{check.DELEGATED: "/delegated"})
        self.assertEqual((status, lines[-1]), (0, "13 of 13 selected tests passed"))

    def test_a_failed_absent_or_idle_test_fails_the_lane(self):
        test = check.NAMESPACE_TESTS[3]
        status, lines, errors = self.run_check(FAKE_FAILS=test)
        self.assertEqual((status, lines[-1]), (1, "8 of 9 selected tests passed"))
        self.assertIn("the host refused a namespace", errors)
        self.assertEqual(self.run_check(FAKE_IDLE=test)[0], 1)
        status, lines, _ = self.run_check(FAKE_PRESENT=",".join(check.NAMESPACE_TESTS[1:]))
        self.assertEqual(status, 1)
        self.assertTrue(any(line.startswith("did not run") for line in lines))

    def test_nothing_selected_or_another_system_fails(self):
        self.assertEqual(self.run_check("--only", "no_such_test")[0], 1)
        self.assertEqual(self.run_check("--only", "a_contained_")[0], 1)
        self.assertEqual(self.run_check(system="Darwin")[0], 1)
        status, lines, _ = self.run_check("--only", "a_second_kill_during")
        self.assertEqual((status, lines[-1]), (0, "1 of 1 selected tests passed"))


if __name__ == "__main__":
    unittest.main()
