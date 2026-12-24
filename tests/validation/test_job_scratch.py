import contextlib
import io
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

from validation import job_scratch

ROOT = Path(__file__).resolve().parents[2]
WRITE_A_DATABASE = 'import os, pathlib; pathlib.Path(os.environ["TMPDIR"], "db").write_text("x")'


class JobScratchCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name).resolve() / '_work'
        self.first = self.workspace('0123')
        self.second = self.workspace('4567')
        # The test's own temporary directory may be a tmpfs or an overlay.
        patch = mock.patch.object(job_scratch, 'require_custody_filesystem')
        self.filesystem_check = patch.start()
        self.addCleanup(patch.stop)

    def workspace(self, name):
        path = self.work / name / 'hostexecutor'
        path.mkdir(parents=True)
        return path

    def scratch(self, workspace):
        return sorted(path.name for path in workspace.glob('.plurx-cluster-scratch*'))

    def run_quietly(self, *arguments):
        with contextlib.redirect_stderr(io.StringIO()):
            return job_scratch.run(*arguments)

    def sweep(self, workspace):
        with contextlib.redirect_stderr(io.StringIO()):
            return job_scratch.sweep(workspace)

    def start(self, workspace, script):
        """Start the real wrapper in its own process group and wait for its command."""
        started = workspace / 'started'
        launcher = ('import sys; from unittest import mock; from validation import job_scratch; '
                    'job_scratch.require_custody_filesystem = mock.Mock(); '
                    'sys.exit(job_scratch.main(sys.argv[1:]))')
        process = subprocess.Popen(
            [sys.executable, '-c', launcher, 'run', '--', sys.executable, '-c',
             f'{script}; import time; pathlib.Path({str(started)!r}).write_text(str(os.getpid())); time.sleep(60)'],
            cwd=ROOT, env={**os.environ, 'GITHUB_WORKSPACE': str(workspace)},
            stderr=subprocess.DEVNULL, start_new_session=True)
        self.addCleanup(process.wait)
        self.addCleanup(self.kill_group, process.pid)
        self.wait_for(lambda: started.exists() and started.read_text())
        return process, int(started.read_text())

    @staticmethod
    def kill_group(group):
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(group, signal.SIGKILL)

    def wait_for(self, condition):
        deadline = time.monotonic() + 20
        while not condition():
            self.assertLess(time.monotonic(), deadline, 'timed out')
            time.sleep(0.02)

    def test_the_command_writes_inside_the_workspace_and_nothing_is_left(self):
        seen = self.first / 'seen'
        script = f'import os; open({str(seen)!r}, "w").write(os.environ["TMPDIR"]); {WRITE_A_DATABASE}'
        for ending, status in (('', 0), ('; raise SystemExit(7)', 7),
                               ('; os.kill(os.getpid(), 9)', 137)):
            with self.subTest(status=status):
                self.assertEqual(self.run_quietly([sys.executable, '-c', script + ending], self.first), status)
                self.assertTrue(Path(seen.read_text()).is_relative_to(self.first))
                self.assertEqual(self.scratch(self.first), [])

    def test_a_filesystem_that_is_not_a_disk_is_refused_before_the_command_runs(self):
        self.filesystem_check.side_effect = RuntimeError('tmpfs')
        with self.assertRaisesRegex(RuntimeError, 'tmpfs'):
            self.run_quietly([sys.executable, '-c', f'open({str(self.first / "ran")!r}, "w")'], self.first)
        self.assertFalse((self.first / 'ran').exists())
        self.assertEqual(self.scratch(self.first), [])

    def test_a_later_job_clears_what_a_killed_job_left(self):
        process, _command = self.start(self.first, f'import os; {WRITE_A_DATABASE}')
        self.kill_group(process.pid)
        process.wait()
        self.assertEqual(len(self.scratch(self.first)), 1)
        # The killed processes' locks are gone once the kernel has reaped them.
        self.wait_for(lambda: self.sweep(self.second) or not self.scratch(self.first))
        self.assertEqual(self.scratch(self.first), [])
        self.assertTrue((self.first / 'started').exists())

    def test_a_job_with_any_process_left_keeps_its_scratch(self):
        process, command = self.start(self.first, f'import os; {WRITE_A_DATABASE}')
        self.assertEqual(self.sweep(self.second), [])
        # Only the wrapper dies: the command still owns the databases.
        process.kill()
        process.wait()
        self.assertEqual(self.sweep(self.second), [])
        (directory,) = self.first.glob('.plurx-cluster-scratch.*')
        self.assertTrue((directory / 'tmp/db').exists())
        os.kill(command, signal.SIGKILL)
        self.wait_for(lambda: self.sweep(self.second) or not self.scratch(self.first))
        self.assertEqual(self.scratch(self.first), [])

    def test_a_polite_stop_reaches_the_command_before_the_scratch_goes(self):
        script = ('import os, signal, sys, pathlib; '
                  f'out = pathlib.Path({str(self.first / "stopped")!r}); '
                  'signal.signal(signal.SIGTERM, lambda *_: '
                  '(out.write_text(str(os.path.isdir(os.environ["TMPDIR"]))), sys.exit(3)))')
        process, _command = self.start(self.first, script)
        process.terminate()
        self.assertEqual(process.wait(20), 3)
        self.assertEqual((self.first / 'stopped').read_text(), 'True')
        self.assertEqual(self.scratch(self.first), [])

    def test_the_sweep_touches_only_scratch_it_can_prove_dead(self):
        kept = [
            self.second / '.plurx-cluster-wal.abcdefgh',  # another kind
            self.second / 'crates',
            self.second / '.plurx-cluster-scratch.unlocked',  # no lock file
            self.work / '4567' / '.plurx-cluster-scratch.elsewhere',  # not in a workspace
        ]
        for path in kept:
            path.mkdir()
        outside = self.work.parent / 'precious'
        outside.mkdir()
        (outside / job_scratch.LOCK).touch()
        link = self.second / '.plurx-cluster-scratch.link'
        link.symlink_to(outside)
        dead = self.second / '.plurx-cluster-scratch.dead'
        dead.mkdir()
        (dead / job_scratch.LOCK).touch()
        (dead / 'link').symlink_to(outside)
        self.assertEqual(self.sweep(self.first), [dead])
        for path in (*kept, outside / job_scratch.LOCK, link):
            self.assertTrue(path.exists(), path)

    def test_a_checkout_outside_the_host_executor_sweeps_only_itself(self):
        checkout = self.work / 'plurx'
        checkout.mkdir()
        for parent in (checkout, self.first):
            dead = parent / '.plurx-cluster-scratch.dead'
            dead.mkdir()
            (dead / job_scratch.LOCK).touch()
        self.assertEqual(self.sweep(checkout), [checkout / '.plurx-cluster-scratch.dead'])
        self.assertEqual(len(self.scratch(self.first)), 1)

    def test_the_command_keeps_its_own_separators(self):
        with mock.patch.object(job_scratch, 'run', return_value=0) as run, \
                mock.patch.dict(os.environ, {'GITHUB_WORKSPACE': '/checkout'}):
            job_scratch.main(['run', '--', 'cargo', 'test', '--', '--test-threads=1'])
        run.assert_called_once_with(['cargo', 'test', '--', '--test-threads=1'], '/checkout')

    def test_a_missing_command_is_a_usage_error(self):
        with contextlib.redirect_stderr(io.StringIO()):
            for arguments in ([], ['run'], ['run', '--'], ['run', 'make']):
                self.assertEqual(job_scratch.main(arguments), 2)


if __name__ == '__main__':
    unittest.main()
