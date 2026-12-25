"""Keep a native backtrace when a test program dies by a signal.

A test program that dies by SIGSEGV leaves one line in the job's log and
nothing that says where it died. The three runners of compiled test programs
(`rust_units shard`, `workspace_rust_partitions`, `store_shard run`) wrap their
run in `CrashEvidence`: it raises the core-dump limit the programs inherit and,
when one of them was killed by a signal, turns every core into text with gdb
and the test program's own symbols. The text goes into the job's log and into
`DIRECTORY`, which the job uploads.

This is evidence and never a verdict: nothing here raises, changes an exit
status or repeats a test. docs/ci/TEST-CRASH-EVIDENCE.md is the guide.
"""

from __future__ import annotations

import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import time
import xml.etree.ElementTree as ET

DIRECTORY = Path("target/crash-evidence")
CORE_PATTERN = Path("/proc/sys/kernel/core_pattern")
# Some tests crash a child on purpose, so one bad run can leave several cores.
MAX_REPORTS = 6
MAX_REPORT_BYTES = 2 << 20
MAX_LOG_LINES = 400
GDB_SECONDS = 300
INSTALL_SECONDS = 240
SKIPPED_DIRECTORIES = {".git", "target", "node_modules"}

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
NOTE_HEADER = struct.Struct("<III")
ET_CORE, PT_NOTE = 4, 4
NT_PRSTATUS, NT_AUXV, NT_FILE = 1, 6, 0x46494C45
AT_ENTRY = 9
MAX_NOTES_BYTES = 64 << 20


def say(message):
    print(f"crash-evidence: {message}", flush=True)


def core_notes(path):
    """(signal, executable) of a 64-bit little-endian core file, or None when it is not one.

    The executable is the mapped file that holds the program's entry point, so
    it names the program that died even when that was another program's child.
    """
    with open(path, "rb") as core:
        header = core.read(ELF_HEADER.size)
        if len(header) < ELF_HEADER.size:
            return None
        fields = ELF_HEADER.unpack(header)
        if fields[0][:6] != b"\x7fELF\x02\x01" or fields[1] != ET_CORE:
            return None
        table, count = fields[5], fields[10]
        core.seek(table)
        rows = core.read(PROGRAM_HEADER.size * count)
        signal = entry = None
        files = []
        for row in PROGRAM_HEADER.iter_unpack(rows[:len(rows) // PROGRAM_HEADER.size * PROGRAM_HEADER.size]):
            kind, offset, size = row[0], row[2], row[5]
            if kind != PT_NOTE:
                continue
            core.seek(offset)
            data = core.read(min(size, MAX_NOTES_BYTES))
            at = 0
            while at + NOTE_HEADER.size <= len(data):
                name, length, note = NOTE_HEADER.unpack_from(data, at)
                start = at + NOTE_HEADER.size + (name + 3 & ~3)
                body = data[start:start + length]
                at = start + (length + 3 & ~3)
                if note == NT_PRSTATUS and signal is None and len(body) >= 4:
                    signal = struct.unpack_from("<i", body)[0]  # the first thread is the one that died
                elif note == NT_AUXV:
                    pairs = struct.iter_unpack("<QQ", body[:len(body) // 16 * 16])
                    entry = next((value for key, value in pairs if key == AT_ENTRY), entry)
                elif note == NT_FILE and len(body) >= 16:
                    files = mapped_files(body)
    executable = next((name for first, last, name in files if entry is not None and first <= entry < last), None)
    return signal, executable


def mapped_files(body):
    count = struct.unpack_from("<Q", body)[0]
    end = 16 + 24 * count
    if end > len(body):
        return []
    names = body[end:].split(b"\0")
    return [(*struct.unpack_from("<QQ", body, 16 + 24 * index), os.fsdecode(name))
            for index, name in zip(range(count), names)]


def core_name(pattern, uses_pid=False):
    """The regular expression that file names written under a kernel core pattern match."""
    name = pattern.rsplit("/", 1)[-1]
    parts = re.split(r"(%.)", name)
    text = "".join("%" if part == "%%" else ".*" if re.fullmatch(r"%.", part) else re.escape(part)
                   for part in parts)
    return re.compile(text + (r"(\.\d+)?" if uses_pid and "%p" not in pattern else ""))


def aborted_tests(report):
    """Tests that nextest's JUnit report says a signal ended, a timeout's own kill aside."""
    try:
        cases = ET.parse(report).getroot().iter("testcase")
        return [f"{case.get('classname')} {case.get('name')}" for case in cases
                for failure in case.iter("failure")
                if failure.get("type") == "test abort" or "signal" in (failure.get("message") or "")]
    except (OSError, ET.ParseError):
        return []


class CrashEvidence:
    """Turns on core dumps for the test programs started after it, and reports them."""

    def __init__(self, checkout=None, directory=None, pattern_file=CORE_PATTERN):
        self.checkout = Path(checkout or Path.cwd()).resolve()
        self.directory = self.checkout / (directory or DIRECTORY)
        # A file's time comes from the kernel's coarse clock, which can read slightly early.
        self.started = time.time() - 1
        self.pattern = None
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

    def finish(self, crashed, label):
        """Report the run's cores if a test program `crashed`, and delete them either way."""
        try:
            cores = self.cores()
            try:
                if crashed:
                    self.report(cores, label)
            finally:
                for core, _signal, _executable in cores:
                    core.unlink(missing_ok=True)
        except Exception as error:  # noqa: BLE001 - evidence must not replace the run's own result
            say(f"could not collect the crash evidence: {type(error).__name__}: {error}")

    def report(self, cores, label):
        self.directory.mkdir(parents=True, exist_ok=True)
        if not cores:
            reason = ("the host pipes cores to its own handler, out of this container's reach"
                      if (self.pattern or "").startswith("|") else "no core file was found")
            text = f"{label} was killed by a signal, but {reason} (core pattern {self.pattern!r})."
            say(text)
            (self.directory / "no-core.txt").write_text(text + "\n")
            return
        gdb = debugger()
        for index, (core, signal, executable) in enumerate(cores[:MAX_REPORTS], 1):
            title = f"{label}: signal {signal} in {executable or 'an unknown program'} ({core.name})"
            text = backtrace(gdb, executable, core) if gdb else "gdb is not available and could not be installed\n"
            name = re.sub(r"[^A-Za-z0-9_.-]", "_", Path(executable or "unknown").name)
            report = self.directory / f"{index}-{name}.txt"
            report.write_text(f"{title}\n\n{text}", errors="replace")
            print(f"::group::native backtrace: {title}")
            lines = text.splitlines()
            print("\n".join(line[:400] for line in lines[:MAX_LOG_LINES]))
            if len(lines) > MAX_LOG_LINES:
                print(f"... {len(lines) - MAX_LOG_LINES} more lines in the {report.name} artifact")
            print("::endgroup::", flush=True)
        if len(cores) > MAX_REPORTS:
            say(f"{len(cores) - MAX_REPORTS} older cores were not read")


def debugger():
    """gdb, installed now if the image lacks it: only a job that has a crash to read pays for it."""
    if shutil.which("gdb") is None and shutil.which("apt-get") and os.geteuid() == 0:
        environment = {**os.environ, "DEBIAN_FRONTEND": "noninteractive"}
        for command in (["update"], ["install", "-y", "--no-install-recommends", "gdb"]):
            try:
                done = subprocess.run(["apt-get", "-o", "Acquire::Retries=3", *command], env=environment,
                                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                      errors="replace", timeout=INSTALL_SECONDS)
            except (OSError, subprocess.TimeoutExpired) as error:
                say(f"apt-get {command[0]}: {error}")
                break
            if done.returncode:
                say(f"apt-get {command[0]} exited {done.returncode}: {done.stdout[-600:]}")
    return shutil.which("gdb")


def backtrace(gdb, executable, core):
    commands = ["set pagination off", "set width 0", "bt 100", "info registers", "x/8i $pc",
                "info sharedlibrary", "thread apply all bt 60"]
    command = [gdb, "-q", "-nx", "-batch"]
    for each in commands:
        command += ["-ex", each]
    command += [executable, str(core)] if executable and os.path.isfile(executable) else ["-c", str(core)]
    try:
        done = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, timeout=GDB_SECONDS)
        output = done.stdout
    except subprocess.TimeoutExpired as error:
        output = (error.stdout or b"") + b"\ngdb was stopped at its time limit\n"
    return output[:MAX_REPORT_BYTES].decode(errors="replace")
