"""A test program killed by a signal leaves a native backtrace (validation/crash_evidence.py)."""
import contextlib
import io
import os
from pathlib import Path
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from validation import core_unwind as cu
from validation import crash_evidence as ce

ROOT = Path(__file__).resolve().parents[2]


def note(kind, body):
    return struct.pack("<III", 5, len(body), kind) + b"CORE\0\0\0\0" + body + b"\0" * (-len(body) % 4)


def core_file(executable, signal=11, elf_type=cu.ET_CORE):
    names = b"/lib/libc.so.6\0" + os.fsencode(executable) + b"\0"
    mapped = struct.pack("<QQ", 2, 4096) + struct.pack("<QQQ", 0x7000, 0x8000, 0)
    mapped += struct.pack("<QQQ", 0x1000, 0x3000, 0) + names
    notes = note(cu.NT_PRSTATUS, struct.pack("<iii", signal, 1, 0)) + note(cu.NT_PRSTATUS, struct.pack("<iii", 0, 0, 0))
    notes += note(cu.NT_AUXV, struct.pack("<QQQQ", 6, 4096, cu.AT_ENTRY, 0x2040)) + note(cu.NT_FILE, mapped)
    header = cu.ELF_HEADER.pack(b"\x7fELF\x02\x01\x01" + b"\0" * 9, elf_type, 62, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    return header + cu.PROGRAM_HEADER.pack(cu.PT_NOTE, 0, 120, 0, 0, len(notes), 0, 4) + notes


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

    def finish(self, evidence, signals):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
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
        with mock.patch.object(ce, "backtrace", return_value="#0 sqlite3BtreeClose\n") as read:
            output = self.finish(evidence, {11})
        read.assert_called_once_with(core, mock.ANY)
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

    @unittest.skipUnless(sys.platform == "linux" and platform.machine() == "x86_64" and shutil.which("cc"),
                         "needs x86-64 Linux and cc")
    def test_a_real_crash_yields_every_frame_of_every_thread(self):
        pattern = ce.CORE_PATTERN.read_text().strip()
        if pattern.startswith(("|", "/")):
            self.skipTest("cores do not land beside the program here")
        source, program = self.crate / "crash.c", self.root / "target" / "crash"
        program.parent.mkdir()
        source.write_text(CRASH_C)
        # No frame pointers: only the call frame information leads from one frame to the next.
        subprocess.run(["cc", "-O1", "-fomit-frame-pointer", "-fno-optimize-sibling-calls", "-pthread",
                        str(source), "-o", str(program)], check=True)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            evidence = ce.CrashEvidence(self.root)
            status = subprocess.run([str(program)], cwd=self.crate).returncode
            evidence.finish({-status}, "real")
        self.assertEqual(status, -11)
        died, *others = output.getvalue().split("\nthread ")[1:]
        self.assertIn("(the one that died)", died)
        frames = re.findall(r"^  #\d+ .*", died, re.M)
        self.assertFalse([frame for frame in frames if "[cfi," not in frame and "[registers" not in frame], frames)
        chain = [name for frame in frames for name in re.findall(r" (\w+)\+0x", frame)]
        # glibc has `raise` under a second name, and either can be the one that is shown.
        ours = [name.replace("gsignal", "raise") for name in chain if name in CRASH_C or name == "gsignal"]
        self.assertEqual(ours, ["fault", "in_handler", "raise", "send_signal", "worker"], died)
        self.assertIn("end: the outermost frame", died)
        self.assertTrue(any("other_thread" in other for other in others), output.getvalue())


CRASH_C = """
#include <pthread.h>
#include <signal.h>
#include <unistd.h>
__attribute__((noinline)) int fault(volatile int *p) { return *p + 1; }
__attribute__((noinline)) void in_handler(int s) { volatile int kept = fault((int *)8) + s; (void)kept; }
__attribute__((noinline)) int send_signal(void) { return raise(SIGUSR1) + 1; }
static void *worker(void *unused) { (void)unused; signal(SIGUSR1, in_handler); return (void *)(long)send_signal(); }
__attribute__((noinline)) static void *other_thread(void *unused) { for (;;) sleep(100); return unused; }
int main(void) {
    pthread_t thread;
    pthread_create(&thread, 0, other_thread, 0);
    usleep(50000);
    pthread_create(&thread, 0, worker, 0);
    pthread_join(thread, 0);
}
"""


class CoreUnwindTests(unittest.TestCase):
    """The parts that need no core. validation/core_unwind.py was compared with gdb, frame by frame, when written."""

    def run_frame(self, program, address):
        entry = cu.FrameEntry.__new__(cu.FrameEntry)
        entry.code, entry.data, entry.encoding = 1, -8, 0x1B
        state = {"cfa": (cu.RSP, 8), "rules": {cu.RIP: ("offset", -8)}}
        entry.run((cu.Reader(program), 0, len(program)), state, dict(state["rules"]), address, 0x100)
        return state["cfa"], state["rules"]

    def test_the_row_is_the_one_that_holds_the_address(self):
        # push rbp; 16-byte frame after 4 more bytes; both undone at 0x120, remembered for the code after it.
        program = bytes([0x41, 0x0E, 16, 0x86, 2, 0x44, 0x0E, 32, 0x0A, 0x02, 0x1B, 0x0E, 8, 0xC6, 0x41, 0x0B])
        saved = {cu.RIP: ("offset", -8), cu.RBP: ("offset", -16)}
        self.assertEqual(self.run_frame(program, 0x100), ((cu.RSP, 8), {cu.RIP: ("offset", -8)}))
        self.assertEqual(self.run_frame(program, 0x104), ((cu.RSP, 16), saved))
        self.assertEqual(self.run_frame(program, 0x11F), ((cu.RSP, 32), saved))
        self.assertEqual(self.run_frame(program, 0x120), ((cu.RSP, 8), {cu.RIP: ("offset", -8)}))
        self.assertEqual(self.run_frame(program, 0x121), ((cu.RSP, 32), saved))

    def test_the_linkers_expression_for_a_plt_entry(self):
        # rsp + 8 + ((rip & 15) >= 11) * 8, as every x86-64 linker writes it.
        expression = bytes([0x77, 8, 0x80, 0, 0x3F, 0x1A, 0x3B, 0x2A, 0x33, 0x24, 0x22])
        registers = [0] * 17
        registers[cu.RSP] = 0x7000
        for rip, cfa in ((0x1020, 0x7008), (0x102B, 0x7010)):
            registers[cu.RIP] = rip
            self.assertEqual(cu.evaluate(expression, registers, None), cfa)

    def core(self, files, code=((0x1000, 0x2000),)):
        core = cu.Core.__new__(cu.Core)
        core.files, core.code, core.modules, core.missing, core.loads = files, list(code), [], [], []
        return core

    def library(self):
        """A shared object with one executable segment: file offset and address 0x1000."""
        header = cu.ELF_HEADER.pack(b"\x7fELF\x02\x01\x01" + b"\0" * 9, 3, cu.EM_X86_64, 1, 0, 64, 0, 0, 64, 56, 2, 64, 0, 0)
        loads = [cu.PROGRAM_HEADER.pack(cu.PT_LOAD, flags, at, at, at, 0x1000, 0x1000, 0x1000)
                 for flags, at in ((4, 0), (5, 0x1000))]
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = Path(directory.name, "lib.so")
        path.write_bytes((header + b"".join(loads)).ljust(0x2000, b"\0"))
        return str(path)

    def test_a_library_that_is_also_mapped_as_data_keeps_its_load_address(self):
        # Rust's own backtrace printer maps each library whole, usually below the running copy.
        name = self.library()
        core = self.core([(0x10000, 0x12000, 0, name), (0x50000, 0x51000, 0, name), (0x51000, 0x52000, 0x1000, name)],
                         code=[(0x51000, 0x52000)])
        core.load_modules(None)
        self.assertEqual([module.bias for module in core.modules], [0x50000], core.missing)

    def test_frames_below_a_guess_are_not_called_exact(self):
        core = self.core([])
        steps = iter([([0] * 16 + [2], "scan", False), ([0] * 16 + [3], "cfi", False), None])
        with mock.patch.object(core, "step", side_effect=lambda *_: next(steps)):
            rows = list(core.frames(dict.fromkeys(cu.USER_REGISTERS, 1)))
        self.assertEqual([row[2] for row in rows[:3]], ["registers", "scan", "cfi after a guess"])
        self.assertIn("not the whole stack", rows[-1][2])

    def test_a_stack_word_that_is_no_code_address_is_not_printed(self):
        self.assertNotIn("73337263", self.core([]).line(2, (0x2121777073337263, 0x7000, "scan", False)))

    def test_signed_and_unsigned_leb128(self):
        self.assertEqual(cu.Reader(b"\xe5\x8e\x26").uleb(), 624485)
        self.assertEqual(cu.Reader(b"\x80\x7f").sleb(), -128)
        self.assertEqual(cu.Reader(b"\x78").sleb(), -8)


def remote_actions(text):
    """The remote actions these steps use, with those inside the repository's own actions."""
    nested = re.findall(r"uses: \./(\.github/actions/[\w-]+)", text)
    return len(re.findall(r"uses: https?://", text)) + sum(
        remote_actions((ROOT / action / "action.yml").read_text()) for action in nested)


class CrashEvidenceWiringTests(unittest.TestCase):
    def test_each_runner_wraps_its_test_programs(self):
        for runner in ("rust_units.py", "workspace_rust_partitions.py", "store_shard.py", "fanout/executor.py"):
            text = (ROOT / "validation" / runner).read_text()
            made, done = text.index("CrashEvidence("), text.index("crashes.finish(")
            self.assertLess(made, done, runner)

    def test_compile_has_no_room_for_another_upload_step(self):
        # The runner checks out one copy of an action per step that uses it, on a
        # small disk. The 24th copy failed every compile on 2026-12-26, and then
        # the Rust units verdict of run 21349.
        for path in sorted((ROOT / ".forgejo/workflows").glob("*.yml")):
            jobs = path.read_text().partition("\njobs:\n")[2]
            for job in re.split(r"(?m)^(?=  [A-Za-z_][\w-]*:\s*$)", jobs):
                with self.subTest(workflow=path.name, job=job.partition(":")[0].strip()):
                    self.assertLessEqual(job.count("/upload-artifact@"), 23)
                    # Every remote action shares the guest's 256 MB /run. 26 copies
                    # fit in the verdict; its 27th did not.
                    self.assertLessEqual(remote_actions(job), 26)

    def test_an_action_inside_a_local_action_is_counted(self):
        step = "      - uses: ./.github/actions/cargo-cache\n"
        self.assertEqual(remote_actions(step), 1)
        self.assertEqual(remote_actions(step + "      - uses: https://example.invalid/a@b\n"), 2)

    def test_the_wrapped_jobs_upload_the_backtraces(self):
        for workflow, runner in (("rust-units.yml", "validation.rust_units shard"),
                                 ("store-shards.yml", "validation.store_shard run")):
            text = (ROOT / ".forgejo/workflows" / workflow).read_text()
            step = text.index("Keep the native backtraces of crashed test programs")
            self.assertLess(text.index(runner), step, workflow)
            block = re.split(r"\n      - ", text[step:], maxsplit=1)[0]
            self.assertIn("if: always()", block, workflow)
            self.assertIn("continue-on-error: true", block, workflow)
            self.assertIn(f"path: {ce.DIRECTORY}/", block, workflow)


if __name__ == "__main__":
    unittest.main()
