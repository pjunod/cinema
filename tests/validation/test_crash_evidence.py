"""A test program killed by a signal leaves a native backtrace (validation/crash_evidence.py)."""
import contextlib
import io
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from validation import crash_evidence as ce

ROOT = Path(__file__).resolve().parents[2]


def note(kind, body):
    return struct.pack("<III", 5, len(body), kind) + b"CORE\0\0\0\0" + body + b"\0" * (-len(body) % 4)


def core_file(executable, signal=11, elf_type=ce.ET_CORE):
    names = b"/lib/libc.so.6\0" + os.fsencode(executable) + b"\0"
    mapped = struct.pack("<QQ", 2, 4096) + struct.pack("<QQQ", 0x7000, 0x8000, 0)
    mapped += struct.pack("<QQQ", 0x1000, 0x3000, 0) + names
    notes = note(ce.NT_PRSTATUS, struct.pack("<iii", signal, 1, 0)) + note(ce.NT_PRSTATUS, struct.pack("<iii", 0, 0, 0))
    notes += note(ce.NT_AUXV, struct.pack("<QQQQ", 6, 4096, ce.AT_ENTRY, 0x2040)) + note(ce.NT_FILE, mapped)
    header = ce.ELF_HEADER.pack(b"\x7fELF\x02\x01\x01" + b"\0" * 9, elf_type, 62, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    return header + ce.PROGRAM_HEADER.pack(ce.PT_NOTE, 0, 120, 0, 0, len(notes), 0, 4) + notes


class CrashEvidenceTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.crate = self.root / "crates" / "plurx-core"
        self.crate.mkdir(parents=True)
        self.program = self.root / "target" / "debug" / "deps" / "store_contract-1a"
        scratch = mock.patch.dict(os.environ, {"TMPDIR": str(self.crate)})
        scratch.start()
        self.addCleanup(scratch.stop)

    def evidence(self, pattern="core", uses_pid="0"):
        (self.root / "core_pattern").write_text(pattern + "\n")
        (self.root / "core_uses_pid").write_text(uses_pid + "\n")
        with mock.patch("resource.setrlimit") as limit, contextlib.redirect_stdout(io.StringIO()):
            made = ce.CrashEvidence(self.root, pattern_file=self.root / "core_pattern")
        self.assertEqual(limit.call_count, 1)
        return made

    def finish(self, evidence, signals, gdb=None):
        output = io.StringIO()
        with mock.patch.object(ce, "debugger", return_value=gdb), contextlib.redirect_stdout(output):
            evidence.finish(signals, "store")
        return output.getvalue()

    def test_a_core_names_its_signal_and_the_program_that_died(self):
        core = self.crate / "core"
        core.write_bytes(core_file(self.program))
        self.assertEqual(ce.core_notes(core), (11, str(self.program)))
        for other in (b"", b"core notes", core_file(self.program, elf_type=2)):
            core.write_bytes(other)
            self.assertIsNone(ce.core_notes(core))

    def test_a_crash_is_reported_with_the_dead_programs_symbols_and_its_core_removed(self):
        evidence = self.evidence()
        core = self.crate / "core"
        core.write_bytes(core_file(self.program))
        with mock.patch.object(ce, "backtrace", return_value="#0 sqlite3BtreeClose\n") as gdb:
            output = self.finish(evidence, {11}, gdb="/usr/bin/gdb")
        gdb.assert_called_once_with("/usr/bin/gdb", str(self.program), core, mock.ANY)
        self.assertIn("#0 sqlite3BtreeClose", output)
        [report] = (self.root / ce.DIRECTORY).iterdir()
        self.assertEqual(report.name, "1-store_contract-1a.txt")
        self.assertIn("signal 11", report.read_text())
        self.assertFalse(core.exists())

    def test_a_deliberate_child_crash_in_a_passing_run_is_only_cleaned_up(self):
        evidence = self.evidence()
        core, source = self.crate / "core", self.crate / "core.rs"
        core.write_bytes(core_file("/bin/sh"))
        source.write_text("mod core;")
        self.assertEqual(self.finish(evidence, ()), "")
        self.assertFalse(core.exists())
        self.assertTrue(source.exists())
        self.assertFalse((self.root / ce.DIRECTORY).exists())

    def test_files_that_are_not_this_runs_cores_are_left_alone(self):
        old = self.crate / "core"
        old.write_bytes(core_file(self.program))
        os.utime(old, (1, 1))
        named = self.root / "crates" / "core"
        named.write_text("a file that happens to be called core")
        self.finish(self.evidence(), {11})
        self.assertTrue(old.exists() and named.exists())
        self.assertIn("no core file", (self.root / ce.DIRECTORY / "no-core.txt").read_text())

    def test_a_shared_core_directory_yields_only_this_checkouts_programs(self):
        shared = self.root / "cores"
        shared.mkdir()
        evidence = self.evidence(f"{shared}/core.%e.%p")
        mine, other = shared / "core.store_contract.7", shared / "core.nginx.8"
        mine.write_bytes(core_file(self.program))
        other.write_bytes(core_file("/usr/sbin/nginx"))
        self.finish(evidence, {11})
        self.assertFalse(mine.exists())
        self.assertTrue(other.exists())

    def test_a_piped_pattern_says_why_there_is_no_backtrace(self):
        self.finish(self.evidence("|/usr/share/apport/apport %p"), {11})
        self.assertIn("own handler", (self.root / ce.DIRECTORY / "no-core.txt").read_text())

    def test_core_names_follow_the_kernels_pattern(self):
        for pattern, uses_pid, name in (("core", False, "core"), ("core", True, "core.42"), ("core.%p", True, "core.42"),
                                        ("/var/c/%e-%s%%.core", False, "store-11%.core")):
            self.assertTrue(ce.core_name(pattern, uses_pid).fullmatch(name), pattern)
        self.assertIsNone(ce.core_name("core").fullmatch("core.rs"))

    def test_a_failure_to_collect_never_replaces_the_runs_result(self):
        evidence = self.evidence()
        with mock.patch.object(evidence, "cores", side_effect=RuntimeError("odd")):
            self.assertIn("could not collect", self.finish(evidence, {11}))

    def test_only_a_signal_counts_as_an_aborted_test(self):
        report = self.root / "junit.xml"
        report.write_text(
            '<testsuites><testsuite name="plurxd-http">'
            '<testcase name="a" classname="plurxd-http"><failure type="test abort" message="process aborted with signal 11 (SIGSEGV)"/></testcase>'
            '<testcase name="b" classname="plurxd-http"><failure type="test failure" message="thread \'watch_signal\' panicked at watch_signal.rs"/></testcase>'
            '<testcase name="c" classname="plurxd-http"/>'
            '<testcase name="d" classname="plurxd-http"><failure type="test abort (leaked handles)" '
            'message="2 errors occurred executing test"/></testcase></testsuite></testsuites>')
        self.assertEqual(ce.aborted_tests(report), {"plurxd-http a": 11, "plurxd-http d": None})
        self.assertEqual(ce.aborted_tests(self.root / "absent.xml"), {})

    def test_a_deliberate_childs_core_is_not_passed_off_as_the_crash(self):
        evidence = self.evidence()
        (self.crate / "core").write_bytes(core_file(self.program, signal=6))
        output = self.finish(evidence, {11})
        self.assertIn("NOT the signal that killed the test", output)
        self.assertIn("none of the 1 cores", output)

    def test_a_second_run_keeps_the_first_runs_report(self):
        evidence = self.evidence()
        for _ in range(2):
            (self.crate / "core").write_bytes(core_file(self.program))
            self.finish(evidence, {11})
        self.assertEqual(len(list((self.root / ce.DIRECTORY).iterdir())), 2)

    def test_collecting_has_one_time_budget(self):
        evidence = self.evidence()
        clock = iter([100.0, 100.0 + 280, 500.0, 500.0])
        with mock.patch.object(ce.time, "monotonic", side_effect=lambda: next(clock)), \
                mock.patch.object(evidence, "report") as report:
            evidence.finish({11}, "first")
            evidence.finish({11}, "second")
        self.assertEqual([call.args[3] for call in report.call_args_list], [100.0 + 300, 500.0 + 20])

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("cc") and shutil.which("gdb"), "needs Linux, cc and gdb")
    def test_a_real_crash_yields_a_symbolised_backtrace(self):
        pattern = ce.CORE_PATTERN.read_text().strip()
        if pattern.startswith(("|", "/")):
            self.skipTest("cores do not land beside the program here")
        source, program = self.crate / "crash.c", self.root / "target" / "crash"
        program.parent.mkdir()
        source.write_text("__attribute__((noinline)) int the_faulting_function(volatile int *p) { return *p; }\n"
                          "int main(void) { return the_faulting_function((int *)8); }\n")
        subprocess.run(["cc", "-O0", str(source), "-o", str(program)], check=True)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            evidence = ce.CrashEvidence(self.root)
            status = subprocess.run([str(program)], cwd=self.crate).returncode
            evidence.finish({-status}, "real")
        self.assertEqual(status, -11)
        self.assertIn("the_faulting_function", output.getvalue())


class CrashEvidenceWiringTests(unittest.TestCase):
    def test_each_runner_wraps_its_test_programs(self):
        for runner in ("rust_units.py", "workspace_rust_partitions.py", "store_shard.py", "fanout/executor.py"):
            text = (ROOT / "validation" / runner).read_text()
            made, done = text.index("CrashEvidence("), text.index("crashes.finish(")
            self.assertLess(made, done, runner)

    def test_the_wrapped_jobs_upload_the_backtraces(self):
        for workflow, runner in (("rust-units.yml", "validation.rust_units shard"),
                                 ("compile.yml", "validation.rust_units shard"),
                                 ("ci.yml", "validation.workspace_rust_partitions --run"),
                                 ("store-shards.yml", "validation.store_shard run")):
            text = (ROOT / ".forgejo/workflows" / workflow).read_text()
            step = text.index("Keep the native backtraces of crashed test programs")
            self.assertLess(text.index(runner), step, workflow)
            block = re.split(r"\n      - ", text[step:], maxsplit=1)[0]
            self.assertIn("always() && hashFiles('target/crash-evidence/*')", block, workflow)
            self.assertIn("continue-on-error: true", block, workflow)
            self.assertIn(f"path: {ce.DIRECTORY}/", block, workflow)


if __name__ == "__main__":
    unittest.main()
