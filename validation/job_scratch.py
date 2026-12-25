"""Run one CI command with TMPDIR in on-disk scratch that its job owns.

    python3 -m validation.job_scratch run -- make some-cluster-check

A cancelled job is killed with SIGKILL, and none of its later steps run, not
even `if: always()`. Nothing inside the job can delete its temporary files
then. A cluster test that left gigabytes in the host's /tmp left them for good,
and on a host whose /tmp is a tmpfs they stayed in memory.

So the scratch is a directory in the job's workspace, which is on disk and
which the runner deletes with the job. A killed runner skips that too, so each
run first removes the scratch of dead jobs of the same runner.

Dead means the kernel says so. A scratch directory holds a lock file, and the
command and every process it starts inherit the lock. The lock is free only
once all of them are gone, however they died. There is no age limit to outrun
and no process id to be reused. A Python program in between must start its own
children with `close_fds=False`, or they lose the lock. docs/ci/RUNNER-JOB-LEFTOVERS.md has the rest.
"""
from __future__ import annotations

import contextlib
import fcntl
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time

from validation.custody_filesystem import require_custody_filesystem

PREFIX = '.plurx-cluster-scratch.'
# A directory gets PREFIX only once its lock is held, so a sweep can never see
# one that is live but not locked yet.
UNLOCKED_PREFIX = '.plurx-cluster-scratch-new.'
LOCK = 'lock'
# The runner's host executor checks a job out at <work>/<random>/hostexecutor.
HOST_WORKSPACE = 'hostexecutor'
# How long processes that are already ending may take to let go of the lock.
EXIT_SECONDS = 5


def report(message):
    print(f'job-scratch: {message}', file=sys.stderr, flush=True)


def candidates(workspace):
    """Scratch directories in this workspace and in the runner's other ones."""
    workspaces = [workspace]
    if workspace.name == HOST_WORKSPACE:
        workspaces += (job / HOST_WORKSPACE for job in entries(workspace.parent.parent))
    return sorted({entry for each in workspaces for entry in entries(each)
                   if entry.name.startswith(PREFIX)})


def entries(directory):
    """List a directory. The runner may be deleting it, and that is not our failure."""
    try:
        return list(directory.iterdir())
    except OSError:
        return []


def lock_if_dead(directory):
    """Take a scratch directory's lock, or return None if it is not ours to remove."""
    try:
        details = directory.lstat()
        if not stat.S_ISDIR(details.st_mode) or details.st_uid != os.getuid():
            return None
        descriptor = os.open(directory / LOCK, os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC)
    except OSError:
        return None  # gone, or not a directory this module made
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        os.close(descriptor)
        return None
    return descriptor


def remove(directory):
    """Delete as much scratch as possible, and its lock file only with the rest.

    What cannot be deleted then stays recognizable to a later sweep.
    """
    for entry in entries(directory):
        if entry.name == LOCK:
            continue
        if entry.is_dir() and not entry.is_symlink():
            shutil.rmtree(entry, ignore_errors=True)
        else:
            with contextlib.suppress(OSError):
                entry.unlink()
    if any(entry.name != LOCK for entry in entries(directory)):
        report(f'could not remove all of {directory}')
        return False
    shutil.rmtree(directory, ignore_errors=True)
    return True


def sweep(workspace):
    """Remove the scratch of jobs that no longer have a single process."""
    removed = []
    for directory in candidates(workspace):
        descriptor = lock_if_dead(directory)
        if descriptor is None:
            continue
        try:
            if remove(directory):
                report(f'removed {directory}, left by a job that was killed')
                removed.append(directory)
        finally:
            os.close(descriptor)
    return removed


def remove_own(directory):
    """Remove this job's scratch, unless something it started still runs.

    The command can end before its descendants, as when a stop reaches only it.
    Scratch they still use goes with the workspace, or in a later sweep.
    """
    deadline = time.monotonic() + EXIT_SECONDS
    while (descriptor := lock_if_dead(directory)) is None:
        if not directory.exists():
            return  # another job's sweep was faster
        if time.monotonic() >= deadline:
            report(f'kept {directory}: a process of this job is still running')
            return
        time.sleep(0.05)
    try:
        remove(directory)
    finally:
        os.close(descriptor)


def create(workspace):
    """Make locked scratch. Returns its directory and the lock's descriptor."""
    fresh = Path(tempfile.mkdtemp(prefix=UNLOCKED_PREFIX, dir=workspace))
    descriptor = os.open(fresh / LOCK, os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_CLOEXEC, 0o600)
    fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    (fresh / 'tmp').mkdir()
    directory = workspace / (PREFIX + fresh.name.removeprefix(UNLOCKED_PREFIX))
    fresh.rename(directory)
    return directory, descriptor


@contextlib.contextmanager
def forwarded_signals(process):
    """Pass a polite stop on to the command, so its own cleanup runs first."""
    previous = {number: signal.signal(number, lambda received, _frame: process.send_signal(received))
                for number in (signal.SIGINT, signal.SIGTERM)}
    try:
        yield
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)


def run(command, workspace):
    workspace = Path(workspace).resolve(strict=True)
    sweep(workspace)
    directory, descriptor = create(workspace)
    try:
        # Rejects a tmpfs or overlay: this scratch must not be memory.
        require_custody_filesystem(str(directory))
        report(f'TMPDIR is {directory / "tmp"}')
        process = subprocess.Popen(command, pass_fds=(descriptor,),
                                   env={**os.environ, 'TMPDIR': str(directory / 'tmp')})
        with forwarded_signals(process):
            status = process.wait()
    finally:
        os.close(descriptor)
        remove_own(directory)
    return status if status >= 0 else 128 - status


def main(arguments):
    # Not argparse: the command may hold `--` of its own, and Python releases
    # differ on which of them argparse drops.
    if arguments[:2] != ['run', '--'] or len(arguments) < 3:
        report('usage: python3 -m validation.job_scratch run -- COMMAND [ARGUMENT ...]')
        return 2
    return run(arguments[2:], os.environ['GITHUB_WORKSPACE'])


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
