import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
from textwrap import dedent
import time
import unittest
from unittest.mock import patch

from validation import official_daemon_ordered_fd as witness


class OrderedDaemonSourceScopeTests(unittest.TestCase):
    def test_exact_landed_paired_mount_roots_and_rejections(self):
        workflow = (witness.ROOT / witness.WORKFLOW).read_text()
        start = workflow.index("          def ephemeral_workspace(")
        end = workflow.index('          with open("/proc/self/mountinfo"', start)
        scope = {"re": re}
        exec(dedent(workflow[start:end]), scope)
        check = scope["ephemeral_workspace"]
        flags = {"ACT": "true", "FORGEJO_ACTIONS": "true"}
        uuid = "a" * 32
        work = "/workspace/noirr/plurx"
        act = "/run/act"

        def pair(work_root, act_root, *, env_uuid=uuid, env_flags=flags,
                 device="8:1", mount="102", access="rw", storage="ext4", source="/dev/sda"):
            info = (
                f"101 8 8:1 {work_root}/volumes/{uuid}/_data {work} rw - ext4 /dev/sda rw\n"
                f"{mount} 8 {device} {act_root}/volumes/{env_uuid}-env/_data "
                f"{act} {access} - {storage} {source} rw\n"
            )
            return check(work, act, info, env_flags)

        default, dedicated = "/var/lib/docker", "/docker"
        self.assertTrue(pair(default, default))
        self.assertTrue(pair(dedicated, dedicated))
        checks = (
            ("mixed roots", default, dedicated, {}),
            ("persistent", "/srv/worktree", "/srv/worktree", {}),
            ("lookalike", "/mnt/docker", "/mnt/docker", {}),
            ("wrong token", dedicated, dedicated, {"env_uuid": "b" * 32}),
            ("wrong actor", dedicated, dedicated, {"env_flags": {"ACT": "true"}}),
            ("wrong device", dedicated, dedicated, {"device": "8:2"}),
            ("same mount id", dedicated, dedicated, {"mount": "101"}),
            ("read-only pair", dedicated, dedicated, {"access": "ro"}),
            ("different filesystem", dedicated, dedicated, {"storage": "xfs"}),
            ("different source", dedicated, dedicated, {"source": "/dev/sdb"}),
        )
        for title, first, second, options in checks:
            with self.subTest(title=title):
                self.assertFalse(pair(first, second, **options))

    def test_reviewed_scope_requires_both_parent_links_and_only_diagnostic_files(self):
        commit = "a" * 40
        allowed = "\n".join([witness.WORKFLOW, witness.MONITOR, witness.MONITOR_TEST])
        lineage = frozenset((witness.REFERENCE, witness.PUBLISHED_DIAGNOSTIC))
        with patch.dict(os.environ, EXPECTED_SHA=commit, GITHUB_SHA=commit):
            exact = f"{commit}\n{witness.PUBLISHED_DIAGNOSTIC}\n{witness.REFERENCE}\n"
            with patch.object(witness.subprocess, "check_output",
                              side_effect=[exact, allowed, allowed]) as git:
                self.assertEqual(witness.reviewed_commit(), commit)
                self.assertEqual(frozenset(call.args[0][3] for call in git.call_args_list[1:]),
                                 lineage)
            rejections = (
                [f"{commit}\n{'b' * 40}\n{witness.REFERENCE}\n"],
                [f"{commit}\n{witness.PUBLISHED_DIAGNOSTIC}\n{'b' * 40}\n"],
                [exact, allowed + "\ncrates/plurxd/src/main.rs"],
                [exact, allowed, allowed + "\nCargo.lock"],
            )
            for outputs in rejections:
                with self.subTest(outputs=outputs), patch.object(
                    witness.subprocess, "check_output", side_effect=outputs,
                ):
                    with self.assertRaises(RuntimeError):
                        witness.reviewed_commit()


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
