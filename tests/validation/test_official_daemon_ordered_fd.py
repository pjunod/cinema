import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from validation import official_daemon_ordered_fd as witness


FIXTURE = """
import os
from pathlib import Path
import signal
import sys
import time

read_end, write_end = os.pipe()
if os.fork() == 0:
    os.close(read_end)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    os.write(write_end, b"x")
    os.close(write_end)
    print("private fixture context", flush=True)
    time.sleep(30)
    os._exit(0)
os.close(write_end)
assert os.read(read_end, 1) == b"x"
os.close(read_end)
Path(sys.argv[1]).touch()
if sys.argv[2] == "exit":
    print("test fixture::selected ... ok", flush=True)
    os._exit(101)
time.sleep(30)
"""


def fixture_group_members(pgid):
    if sys.platform.startswith("linux"):
        return witness.owned_group_members(pgid)
    output = subprocess.check_output(["ps", "-axo", "pid=,pgid=,state="], text=True)
    return {int(pid) for pid, group, state in (row.split() for row in output.splitlines())
            if int(group) == pgid and not state.startswith(("Z", "X"))}


@unittest.skipUnless(hasattr(os, "waitid"), "requires POSIX nonreaping child observation")
class OrderedDaemonProcessGroupTests(unittest.TestCase):
    def run_fixture(self, mode, exercise):
        with tempfile.TemporaryDirectory(prefix="ordered-daemon-monitor-") as tmp:
            output = Path(tmp)
            ready = output / "descendant-ready"
            child = subprocess.Popen([sys.executable, "-c", FIXTURE, str(ready), mode],
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                     start_new_session=True)
            try:
                until = time.monotonic() + 3
                while not ready.exists() and time.monotonic() < until:
                    time.sleep(0.01)
                self.assertTrue(ready.exists())
                with patch.multiple(witness, OUTPUT=output, POST_EXIT_DRAIN=0.10,
                                    GROUP_TERM_GRACE=0.15, GROUP_KILL_GRACE=1,
                                    GROUP_POLL_INTERVAL=0.02), \
                        patch.object(witness, "sample", return_value={"counts": {}}), \
                        patch.object(witness, "owned_group_members", side_effect=fixture_group_members
                                     if not sys.platform.startswith("linux") else witness.owned_group_members):
                    exercise(child, output)
                self.assertFalse(fixture_group_members(child.pid))
            finally:
                if child.returncode is None or fixture_group_members(child.pid):
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    child.wait(timeout=3)
                child.stdout.close()

    def test_proc_scan_excludes_zombies_and_foreign_sessions(self):
        with tempfile.TemporaryDirectory(prefix="ordered-daemon-proc-") as tmp:
            proc = Path(tmp)
            for pid, suffix in ((110, "S 1 72 72"), (111, "Z 1 72 72"),
                                (112, "S 1 72 71"), (113, "S 1 71 72")):
                entry = proc / str(pid)
                entry.mkdir()
                (entry / "stat").write_text(f"{pid} (name with ) parentheses) {suffix} 0")
            with patch.object(witness, "Path", return_value=proc):
                self.assertEqual(witness.owned_group_members(72), {110})

    def test_exited_leader_cannot_leave_output_held_or_descendant_running(self):
        def check(child, output):
            started = time.monotonic()
            verdict = witness.observe(child, str(output), ["fixture::selected"])
            self.assertLess(time.monotonic() - started, 3)
            self.assertEqual(verdict["completed"], 1)
            self.assertTrue(verdict["output_held_after_exit"])
            self.assertIsNone(child.returncode)
            self.assertTrue(witness.leader_exited(child))
            self.assertEqual(witness.stop_probe(child), (101, 1))
            samples = (output / "observations.jsonl").read_text().splitlines()
            self.assertTrue(samples)
            for line in samples:
                fields = json.loads(line)
                self.assertIn(fields["last"], (None, "fixture::selected"))
                self.assertNotIn("private fixture context", line)
        self.run_fixture("exit", check)

    def test_term_exiting_leader_does_not_end_group_escalation(self):
        def check(child, _output):
            self.assertFalse(witness.leader_exited(child))
            self.assertEqual(witness.stop_probe(child), (-signal.SIGTERM, 1))
        self.run_fixture("term", check)
