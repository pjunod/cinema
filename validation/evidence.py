"""Per-test evidence a CI job's log carries, for any suite that runs under nextest.

A job proves its outcomes by printing them in its own log, which the forge
keeps and authenticates; nothing else a job hands over (artifacts, step
outputs) is trusted on its own. One suite's lines share a prefix
(``Frames(suite)``), so two suites never read each other's evidence:

``<suite> pass ["<test>"]``
    printed the moment nextest reports a test passed. A job killed before
    its report still leaves these behind; each is a pass on its own.
``<suite> case ["<test>","PASS"|"FAIL"|"SKIP"]``
    one per test of a completed invocation, from nextest's JUnit report.
``<suite> invocation [<exit>,<count>,"<sha256>"]``
    closes the cases printed since the previous summary. The count, the
    digest and nextest's documented exit for those cases must all agree,
    or the whole log is rejected.

A test is named ``<nextest binary id> <test name>``. `Frames.outcomes`
reads a log back; `run_nextest` runs nextest and prints it. The Rust unit
stage (validation/rust_units.py) reads its receipts and history through
these, and the fanned-out executors (validation/fanout) print the same
frames, so every reader accepts exactly what every writer prints.
"""

import hashlib
import json
import os
import re
import subprocess
import threading
import xml.etree.ElementTree as ET


# nextest's per-test event stream. Experimental upstream, so the format
# version is pinned and every completed invocation checks it against the report.
STREAM_ARGUMENTS = ("--message-format", "libtest-json-plus", "--message-format-version", "0.1")
STREAM_ENVIRONMENT = {"NEXTEST_EXPERIMENTAL_LIBTEST_JSON": "1"}
JUNIT_MAX_BYTES = 32 * 1024 * 1024
# Forgejo prefixes each log line with an RFC 3339 timestamp.
TIMESTAMP = re.compile(r"^\d{4}-\d\d-\d\dT[0-9:.]+Z ")


class EvidenceError(RuntimeError):
    """Evidence is malformed, or a run's own report disagrees with itself."""


def require(condition, message):
    if not condition:
        raise EvidenceError(message)


def digest_lines(lines):
    hasher = hashlib.sha256()
    for line in lines:
        hasher.update(line.encode("utf-8"))
        hasher.update(b"\n")
    return hasher.hexdigest()


def digest(outcomes):
    """The digest an invocation summary carries for its cases."""
    return digest_lines(f"{status} {test}" for test, status in sorted(outcomes.items()))


def merge_outcomes(outcomes, incoming):
    repeated = outcomes.keys() & incoming.keys()
    require(not repeated, f"duplicate test outcomes: {sorted(repeated)[:5]}")
    outcomes.update(incoming)


def expected_exit(outcomes):
    """nextest's documented exit for these cases: 100 failed, 0 passed, 4 none ran."""
    if "FAIL" in outcomes.values():
        return 100
    if "PASS" in outcomes.values():
        return 0
    return 4


def verify_exit(returncode, outcomes):
    """Require nextest's documented exit to agree with the completed cases."""
    expected = expected_exit(outcomes)
    require(type(returncode) is int and returncode == expected,
            f"nextest exit {returncode} disagrees with its case outcomes (expected {expected})")


def _test_name(value):
    return isinstance(value, str) and value.isprintable() and " " in value


class Frames:
    """The evidence lines of one suite: how to print them and how to read a log of them."""

    def __init__(self, suite):
        require(isinstance(suite, str) and re.fullmatch(r"[a-z][a-z0-9-]*", suite) is not None,
                f"invalid evidence suite {suite!r}")
        self.suite = suite
        self.case = f"{suite} case "
        self.end = f"{suite} invocation "
        self.passed = f"{suite} pass "

    @staticmethod
    def _record(value):
        return json.dumps(value, separators=(",", ":"))

    def pass_line(self, test):
        return self.passed + self._record([test])

    def frame(self, outcomes, returncode=None):
        """The lines that prove one completed invocation: every case, then its summary.

        ``returncode`` defaults to the exit nextest documents for these cases.
        """
        if returncode is None:
            returncode = expected_exit(outcomes)
        lines = [self.case + self._record([test, status]) for test, status in sorted(outcomes.items())]
        lines.append(self.end + self._record([returncode, len(outcomes), digest(outcomes)]))
        return lines

    def broken(self, returncode):
        """A summary no reader accepts: closes an invocation whose report cannot be trusted."""
        return self.end + self._record([returncode, -1, ""])

    def outcomes(self, log, standalone=True):
        """Outcomes a job's log proves: complete report frames, then checkpoints.

        A frame is authoritative for its invocation: its count, digest and exit
        agreement bind every case, and each checkpoint printed before it must be
        one of its passes, or the log is rejected (a checkpoint the report does
        not confirm means the stream and the report disagree). Checkpoints after
        the last complete frame belong to an invocation that never finished: each
        is a pass on its own. Case records that no summary closes prove nothing.
        With ``standalone`` false those trailing checkpoints are not passes:
        only complete frames count (a development check's evidence).
        """
        outcomes, invocation, checkpoints = {}, {}, set()
        for line in log.split("\n"):
            line = TIMESTAMP.sub("", line, count=1)
            if line.startswith(self.passed):
                try:
                    record = json.loads(line[len(self.passed):])
                except ValueError:
                    continue  # cut off while being written: it proves nothing
                require(isinstance(record, list) and len(record) == 1 and _test_name(record[0]),
                        f"malformed {self.suite} checkpoint")
                require(record[0] not in checkpoints, f"duplicate {self.suite} checkpoint: {record[0]}")
                checkpoints.add(record[0])
            elif line.startswith(self.case):
                record = json.loads(line[len(self.case):])
                require(isinstance(record, list) and len(record) == 2, f"malformed {self.suite} case record")
                test, status = record
                require(_test_name(test) and status in ("PASS", "FAIL", "SKIP"),
                        f"malformed {self.suite} case evidence")
                merge_outcomes(invocation, {test: status})
            elif line.startswith(self.end):
                record = json.loads(line[len(self.end):])
                require(isinstance(record, list) and len(record) == 3, f"malformed {self.suite} invocation summary")
                returncode, count, sha256 = record
                require(type(count) is int and count == len(invocation) and sha256 == digest(invocation),
                        f"incomplete or corrupt {self.suite} invocation evidence")
                verify_exit(returncode, invocation)
                unconfirmed = sorted(test for test in checkpoints if invocation.get(test) != "PASS")
                require(not unconfirmed, f"{self.suite} checkpoints the report does not confirm: {unconfirmed[:5]}")
                merge_outcomes(outcomes, invocation)
                invocation, checkpoints = {}, set()
        # Whatever follows the last summary is an invocation that did not finish.
        # Its case records are not a frame, but one that denies a checkpoint
        # still means the report and the stream disagreed.
        denied = sorted(test for test in checkpoints if invocation.get(test, "PASS") != "PASS")
        require(not denied, f"{self.suite} checkpoints the report does not confirm: {denied[:5]}")
        if standalone:
            merge_outcomes(outcomes, dict.fromkeys(checkpoints, "PASS"))
        return outcomes


# --------------------------------------------------------------------------
# nextest's report and event stream


def require_junit_totals(element, tests, failures, errors):
    for name, count in (("tests", tests), ("failures", failures), ("errors", errors)):
        require(element.get(name) == str(count), f"nextest JUnit {element.tag} {name} count disagrees with cases")


def junit_outcomes(report):
    """Read final cases from pinned nextest's JUnit report, never case output."""
    with report.open("rb") as stream:
        data = stream.read(JUNIT_MAX_BYTES + 1)
    require(len(data) <= JUNIT_MAX_BYTES, "nextest JUnit report exceeds its bound")
    require(b"<!DOCTYPE" not in data, "unexpected nextest JUnit document type")
    try:
        root = ET.fromstring(data)
    except ET.ParseError as error:
        raise EvidenceError(f"invalid nextest JUnit report: {error}") from error
    require(root.tag == "testsuites", "invalid nextest JUnit report root")
    outcomes = {}
    failures = errors = 0
    seen_suites = set()
    for suite in root:
        binary = suite.get("name", "")
        require(suite.tag == "testsuite" and binary and binary.isprintable() and " " not in binary
                and binary not in seen_suites, "invalid or duplicate nextest JUnit suite")
        seen_suites.add(binary)
        cases = {}
        suite_failures = suite_errors = 0
        for case in suite:
            name = case.get("name", "")
            require(case.tag == "testcase" and case.get("classname") == binary and name and name.isprintable(),
                    f"{binary}: invalid nextest JUnit case")
            tags = [child.tag for child in case if child.tag not in ("system-out", "system-err")]
            require(not tags or tags in (["failure"], ["error"], ["skipped"]),
                    f"{binary} {name}: invalid or repeated nextest JUnit outcome")
            tag = tags[0] if tags else None
            suite_failures += tag == "failure"
            suite_errors += tag == "error"
            status = {None: "PASS", "failure": "FAIL", "error": "FAIL", "skipped": "SKIP"}[tag]
            merge_outcomes(cases, {f"{binary} {name}": status})
        require_junit_totals(suite, len(cases), suite_failures, suite_errors)
        failures += suite_failures
        errors += suite_errors
        merge_outcomes(outcomes, cases)
    require_junit_totals(root, len(outcomes), failures, errors)
    return outcomes


def stream_index(planned):
    """{(crate, target, test name): planned test id} for nextest's event names.

    The stream names a test `<crate>::<target>$<test>`; a binary id is
    `<crate>` for a lib, whose target is the crate's own name, and
    `<crate>::<target>`, `<crate>::bin/<target>` and so on for the others,
    with `-` and `_` not told apart here. A name that fits two planned tests
    (a lib and a binary of the crate's name with the same test) maps to
    neither.
    """
    index = {}
    for test_id in planned:
        binary_id, name = test_id.split(" ", 1)
        crate, _, target = binary_id.partition("::")
        crate = crate.replace("-", "_")
        key = (crate, target.rsplit("/", 1)[-1].replace("-", "_") if target else crate, name)
        index[key] = None if key in index else test_id
    return index


def stream_pass(line, index):
    """The planned test one stream line reports as passed, or None.

    Only nextest's own `ok` event for exactly one planned test counts. A
    `failed` event is never evidence: nextest reports the tests its own
    cancellation killed as failed.
    """
    try:
        event = json.loads(line)
    except ValueError:
        return None
    if not (isinstance(event, dict) and event.get("type") == "test" and event.get("event") == "ok"
            and isinstance(event.get("name"), str) and "$" in event["name"]):
        return None
    prefix, name = event["name"].split("$", 1)
    crate, _, target = prefix.partition("::")
    return index.get((crate.replace("-", "_"), target.rsplit("/", 1)[-1].replace("-", "_"), name))


def run_nextest(command, frames, report, planned=()):
    """Run nextest, checkpoint each pass as it reports it, then print its validated report.

    ``report`` is the JUnit file nextest's profile writes. stdout is nextest's
    event stream and stderr its console. A stream line becomes a checkpoint
    only through `stream_pass`; every other line of either pipe is diagnostic
    and printed in an escaped field, so captured test text cannot inject a
    case, a summary or a checkpoint. Returns (exit, {test: status}).
    """
    report.unlink(missing_ok=True)
    index, checkpointed, output = stream_index(planned), set(), threading.Lock()

    def console(stream):
        for line in stream:
            with output:
                print("nextest: " + json.dumps(line.rstrip("\n")), flush=True)

    # The stream's arguments and the variable that enables it belong together:
    # nextest refuses the format without the variable.
    with subprocess.Popen([*command, *STREAM_ARGUMENTS], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, errors="replace", bufsize=1,
                          env={**os.environ, **STREAM_ENVIRONMENT}) as process:
        reader = threading.Thread(target=console, args=(process.stderr,), daemon=True)
        reader.start()
        for line in process.stdout:
            test = stream_pass(line, index)
            with output:
                if test is None:
                    if not line.lstrip().startswith("{"):
                        print("nextest: " + json.dumps(line.rstrip("\n")), flush=True)
                elif test not in checkpointed:
                    checkpointed.add(test)
                    # Flushed: the line must leave this process before the next test ends.
                    print(frames.pass_line(test), flush=True)
        returncode = process.wait()
        reader.join()
    try:
        require(returncode in (0, 4, 100), f"nextest could not run (exit {returncode})")
        # Nextest can exit before its reporter starts for an empty partition.
        require(report.is_file() or returncode == 4, "nextest did not publish its JUnit report")
        outcomes = junit_outcomes(report) if report.is_file() else {}
        verify_exit(returncode, outcomes)
    except EvidenceError:
        # This invocation ended and its report cannot be trusted. Close it with
        # a summary no reader accepts, so its checkpoints are not taken for
        # those of an invocation that was killed.
        print(frames.broken(returncode), flush=True)
        raise
    print("\n".join(frames.frame(outcomes, returncode)), flush=True)
    # After the frame, so a reader of this log rejects it for the same reason.
    unconfirmed = sorted(test for test in checkpointed if outcomes.get(test) != "PASS")
    require(not unconfirmed, f"nextest's event stream passed tests its report does not: {unconfirmed[:5]}")
    silent = sum(status == "PASS" for status in outcomes.values()) - len(checkpointed)
    if silent:
        print(f"::warning::{silent} passed tests had no checkpoint: a shard killed here would repeat them")
    return returncode, outcomes
