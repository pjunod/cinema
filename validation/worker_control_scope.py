"""Whether a pull request touches the production worker controller proof's inputs.

The fast lane's `scope` job asks this (through validation/lane_request.py) and
publishes the answer as its `worker_control` output. The `worker_control_proof`
job runs only when it is `true`, so a pull request that cannot change the proof
never queues on the heavy nonvoter pool, and the `Main promotion gate` requires
the proof to succeed exactly when it is `true` (docs/ci/REQUESTED-LANE.md).

This module is the one list of those inputs. validation/source_gate_landing.py
derives its governed worker inputs from it too.

Every uncertainty answers `True` (the proof runs): a missing base or head SHA,
a commit the checkout lacks, or any other diff failure.
"""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys

REPO_ROOT = Path(__file__).resolve().parents[1]

WORKFLOW = '.forgejo/workflows/main-fast-lane.yml'
# Every file under these directories is a proof input.
INPUT_DIRECTORIES = ('crates/plurx-worker-control/', 'verification/worker-control/')
# These exact files are proof inputs: the production call sites the proof
# corresponds to, the manifests and toolchain that build it, its runner and
# resume code, and the workflow that runs it.
INPUT_FILES = (
    'crates/plurxd-app/src/library_work.rs',
    'crates/plurxd-app/src/library_work/env.rs',
    'crates/plurxd/Cargo.toml',
    'crates/plurxd-app/Cargo.toml',
    'Cargo.toml',
    'Cargo.lock',
    'rust-toolchain.toml',
    'scripts/check-worker-control',
    'validation/worker_control_resume.py',
    # Landing governs the runner's tests as a proof source too
    # (validation/source_gate_landing.py); select the proof for them here so a
    # green gate never meets a landing refusal.
    'tests/operations/test_worker_control_runner.py',
    WORKFLOW,
)


_GIT_LOCATION = frozenset({'GIT_ALTERNATE_OBJECT_DIRECTORIES', 'GIT_COMMON_DIR', 'GIT_DIR',
                           'GIT_INDEX_FILE', 'GIT_OBJECT_DIRECTORY', 'GIT_PREFIX',
                           'GIT_SHALLOW_FILE', 'GIT_WORK_TREE'})


def is_input(path: str) -> bool:
    return path in INPUT_FILES or path.startswith(INPUT_DIRECTORIES)


def changed(base: str, head: str, repo_root: Path = REPO_ROOT) -> tuple[str, ...]:
    """The paths `base...head` changes; raises on any Git failure.

    `--no-renames` lists both sides of a rename, so moving a proof input out of
    the governed paths still selects the proof.
    """
    # A hook's repository-local variables would answer for another tree.
    environment = {key: value for key, value in os.environ.items() if key not in _GIT_LOCATION}
    result = subprocess.run(['git', 'diff', '--no-renames', '--no-ext-diff', '--no-textconv',
                             '--name-only', '-z', f'{base}...{head}', '--'],
                            cwd=repo_root, check=True, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, env=environment, timeout=60)
    return tuple(part.decode('utf-8', 'surrogateescape') for part in result.stdout.split(b'\0') if part)


def affected(base: object, head: object, repo_root: Path = REPO_ROOT) -> bool:
    """True when `base...head` touches a proof input, or when that cannot be known."""
    if not (isinstance(base, str) and base and isinstance(head, str) and head):
        print('worker controller proof: pull request base/head SHA is missing; selecting the proof',
              file=sys.stderr)
        return True
    try:
        paths = changed(base, head, repo_root)
    except (OSError, subprocess.SubprocessError) as error:
        print(f'worker controller proof: cannot diff {base}...{head} ({type(error).__name__}); '
              'selecting the proof', file=sys.stderr)
        return True
    hits = [path for path in paths if is_input(path)]
    print(f'worker controller proof inputs affected: {"true" if hits else "false"}'
          + (f' ({hits[0]}{" and more" if len(hits) > 1 else ""})' if hits else ''), file=sys.stderr)
    return bool(hits)


def affected_by_event(event: object, repo_root: Path = REPO_ROOT) -> bool:
    """`affected` for a pull_request event payload; any other payload selects the proof."""
    pull = event.get('pull_request') if isinstance(event, dict) else None
    if not isinstance(pull, dict):
        return affected(None, None, repo_root)
    base, head = pull.get('base'), pull.get('head')
    return affected(base.get('sha') if isinstance(base, dict) else None,
                    head.get('sha') if isinstance(head, dict) else None, repo_root)
