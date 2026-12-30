"""Keep a native backtrace when a test program dies by a signal.

A test program that dies by SIGSEGV leaves one line in the job's log and
nothing that says where it died. The runners of compiled test programs
(`rust_units shard`, `store_shard run`, the coverage campaign's
`workspace_rust_partitions`, the fan-out executor) wrap their run in
`CrashEvidence`: it raises the core-dump limit the programs inherit and,
when one of them was killed by a signal, turns every core into text
(`core_unwind`) with the test program's own symbols. The text goes into the job's log and into
`DIRECTORY`, which the job uploads.

This is evidence and never a verdict: nothing here raises, changes an exit
status or repeats a test. docs/ci/TEST-CRASH-EVIDENCE.md is the guide.
"""

from __future__ import annotations

import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import time
import xml.etree.ElementTree as ET

from validation import core_unwind

DIRECTORY = Path("target/crash-evidence")
CORE_PATTERN = Path("/proc/sys/kernel/core_pattern")
# Some tests crash a child on purpose, so one bad run can leave several cores.
MAX_REPORTS = 6
MAX_REPORT_BYTES = 2 << 20
MAX_LOG_LINES = 400
# For one runner's whole life: the job still has its receipt to write after
# this, inside its own time limit.
BUDGET_SECONDS = 300
SKIPPED_DIRECTORIES = {".git", "target", "node_modules"}


def say(message):
    print(f"crash-evidence: {message}", flush=True)


def core_notes(path):
    """(signal, executable) of a 64-bit little-endian core file, or None when it is not one.

    The executable is the mapped file that holds the program's entry point, so
    it names the program that died even when that was another program's child.
    """
    with open(path, "rb") as core:
        found = core_unwind.notes(core)
    if found is None:
        return None
    signal = entry = None
    files = []
    for kind, body in found:
        if kind == core_unwind.NT_PRSTATUS and signal is None and len(body) >= 4:
            signal = struct.unpack_from("<i", body)[0]  # the first thread is the one that died
        elif kind == core_unwind.NT_AUXV:
            entry = core_unwind.auxiliary(body).get(core_unwind.AT_ENTRY, entry)
        elif kind == core_unwind.NT_FILE:
            files = core_unwind.mapped_files(body)
    executable = next((name for first, last, _offset, name in files if entry is not None and first <= entry < last), None)
    return signal, executable


def core_name(pattern, uses_pid=False):
    """The regular expression that file names written under a kernel core pattern match."""
    name = pattern.rsplit("/", 1)[-1]
    parts = re.split(r"(%.)", name)
    text = "".join("%" if part == "%%" else ".*" if re.fullmatch(r"%.", part) else re.escape(part)
                   for part in parts)
    return re.compile(text + (r"(\.\d+)?" if uses_pid and "%p" not in pattern else ""))


def aborted_tests(report):
    """{test: signal} for the tests that nextest's JUnit report says a signal ended.

    The type decides ("test abort", or "test abort (leaked handles)"): a plain
    failure's message holds the panic's file and test name, which may well say
    "signal". The signal is None when the message does not give its number.
    """
    try:
        cases = ET.parse(report).getroot().iter("testcase")
        found = {}
        for case in cases:
            for failure in case.iter("failure"):
                if (failure.get("type") or "").startswith("test abort"):
                    number = re.search(r"\bsignal (\d+)", failure.get("message") or "")
                    found[f"{case.get('classname')} {case.get('name')}"] = int(number[1]) if number else None
        return found
    except (OSError, ET.ParseError):
        return {}


class CrashEvidence:
    """Turns on core dumps for the test programs started after it, and reports them."""

    def __init__(self, checkout=None, directory=None, pattern_file=CORE_PATTERN):
        self.checkout = Path(checkout or Path.cwd()).resolve()
        self.directory = self.checkout / (directory or DIRECTORY)
        # A file's time comes from the kernel's coarse clock, which can read slightly early.
        self.started = time.time() - 1
        self.pattern = None
        self.reports = 0
        self.budget = BUDGET_SECONDS
        try:
            import resource

            self.pattern = pattern_file.read_text().strip()
            uses_pid = pattern_file.with_name("core_uses_pid")
            self.uses_pid = uses_pid.is_file() and uses_pid.read_text().strip() == "1"
            hard = resource.getrlimit(resource.RLIMIT_CORE)[1]
            resource.setrlimit(resource.RLIMIT_CORE, (hard, hard))
            limit = "unlimited" if hard == resource.RLIM_INFINITY else f"{hard} bytes"
            say(f"core dumps on (limit {limit}, pattern {self.pattern!r})")
        except (ImportError, OSError, ValueError) as error:
            say(f"no core dumps here: {error}")

    def cores(self):
        """Core files written since the start: (path, signal, executable), newest first."""
        if not self.pattern or self.pattern.startswith("|"):
            return []
        wanted, found = core_name(self.pattern, self.uses_pid), {}
        if self.pattern.startswith("/"):
            # A directory other programs may share: only this checkout's programs are ours.
            directories = [(self.pattern.rsplit("/", 1)[0] or "/", None)]
        else:
            # A relative pattern is the dying program's working directory: a
            # crate's directory, the checkout, or a test's own scratch.
            scratch = os.environ.get("TMPDIR")
            directories = [(self.checkout, SKIPPED_DIRECTORIES)] + ([(scratch, set())] if scratch else [])
        for directory, skipped in directories:
            for parent, children, names in os.walk(directory):
                children[:] = [] if skipped is None else [c for c in children if c not in skipped]
                for name in names:
                    path = Path(parent, name)
                    try:
                        if not wanted.fullmatch(name) or path.is_symlink() or not path.is_file():
                            continue
                        written, notes = path.stat().st_mtime, core_notes(path)
                    except OSError:
                        continue
                    if written >= self.started and notes is not None and (skipped is not None or self.owns(notes[1])):
                        found[path.resolve()] = (written, path, *notes)  # the scratch can be inside the checkout
        return [row[1:] for row in sorted(found.values(), key=lambda row: row[0], reverse=True)]

    def owns(self, executable):
        roots = [self.checkout, *(Path(root) for root in [os.environ.get("CARGO_TARGET_DIR")] if root)]
        return executable is not None and any(Path(executable).is_relative_to(root) for root in roots)

    def finish(self, signals, label):
        """Report the run's cores if `signals` killed test programs, and delete them either way.

        `signals` holds the numbers of those signals, None for an unknown one;
        it is empty when no test program was killed.
        """
        started = time.monotonic()
        try:
            cores = self.cores()
            try:
                if signals:
                    self.report(cores, set(signals), label, started + self.budget)
            finally:
                for core, _signal, _executable in cores:
                    core.unlink(missing_ok=True)
        except Exception as error:  # noqa: BLE001 - evidence must not replace the run's own result
            say(f"could not collect the crash evidence: {type(error).__name__}: {error}")
        finally:
            if signals:
                self.budget = max(0, self.budget - (time.monotonic() - started))

    def report(self, cores, signals, label, deadline):
        self.directory.mkdir(parents=True, exist_ok=True)
        if not cores:
            reason = ("the host pipes cores to its own handler, out of this container's reach"
                      if (self.pattern or "").startswith("|") else "no core file was found")
            text = f"{label} was killed by a signal, but {reason} (core pattern {self.pattern!r})."
            say(text)
            (self.directory / "no-core.txt").write_text(text + "\n")
            return
        # Some tests crash a child on purpose, and its core looks like any
        # other: the signal is what tells it from the crash being explained.
        expected = [core for core in cores if None in signals or core[1] in signals]
        if not expected:
            say(f"{label}: none of the {len(cores)} cores has the signal that killed the test "
                f"({', '.join(map(str, sorted(signals)))}); a later crash in the same directory replaces a core")
        for core, signal, executable in (expected + [core for core in cores if core not in expected])[:MAX_REPORTS]:
            title = f"signal {signal} in {executable or 'an unknown program'} ({core})"
            if (core, signal, executable) in expected:
                title += f"\nkilled by a signal in this run: {label}"
            else:
                title += "\nNOT the signal that killed the test: probably a child that a test crashes on purpose"
            text = backtrace(core, deadline)
            self.reports += 1
            name = re.sub(r"[^A-Za-z0-9_.-]", "_", Path(executable or "unknown").name)
            report = self.directory / f"{self.reports}-{name}.txt"
            report.write_text(f"{title}\n\n{text}", errors="replace")
            print(f"::group::native backtrace: {title.splitlines()[0]}")
            print(title.splitlines()[1])
            lines = text.splitlines()
            print("\n".join(line[:400] for line in lines[:MAX_LOG_LINES]))
            if len(lines) > MAX_LOG_LINES:
                print(f"... {len(lines) - MAX_LOG_LINES} more lines in the {report.name} artifact")
            print("::endgroup::", flush=True)
        if len(cores) > MAX_REPORTS:
            say(f"{len(cores) - MAX_REPORTS} older cores were not read")


def backtrace(core, deadline):
    """The core's threads as text, read in a process of its own so that a bad core cannot take this one along."""
    command = [sys.executable, core_unwind.__file__, str(core)]
    try:
        done = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, timeout=max(1, deadline - time.monotonic()))
        output = done.stdout
    except subprocess.TimeoutExpired as error:
        output = (error.stdout or b"") + b"\nreading the core was stopped at its time limit\n"
    return output[:MAX_REPORT_BYTES].decode(errors="replace")
