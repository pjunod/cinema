# Runner job leftovers — what a job that dies never deletes

**Status:** live · **Reconciled:** 2026-12-25

Companion to [RUNNER-DISK.md](RUNNER-DISK.md). Some per-job state is created
when a job starts and deleted in the job's last step. A job that never
reaches that step leaves it behind in full, under names no later job reuses.
Runner restarts, watchdog VM restarts, cancellations, timeouts, and jobs that
fail because the disk is already full all end that way. Until 2026-11-25
nothing else deleted this state, and every other deleter reported its host
within budget while it filled.

| Leftover | Where | Measured 2026-11-25 | Reclaimed by |
|---|---|---|---|
| Container job workspace | Docker volumes `<32 hex>` and `<32 hex>-env` | 47 G on `gha-lab6-general-02` (one volume 36 G), 13 G on lab5, 6 G on `gha-lab4-general-01` | the Linux janitor, every pass |
| Apple job simulators | the runner user's `CoreSimulator/Devices` | 10 G of `gha-maca-apple-01`'s last 11 G | the macOS janitor: all old ones while that user's runners are idle, else only those older than every running job |
| Cluster test databases | `/tmp/.tmp*` of a host-mode job | 2.7 G on x1e, 2026-12-24 | for wrapped jobs (below), the job or its runner, else the next wrapped job |

## Container job workspace volumes

The runner mounts a container job's checkout and its whole `target/` from a
named volume, plus a `-env` twin, and removes both when the job ends.
[`plurx-ci-janitor`](../../deploy/runner-janitor/plurx-ci-janitor) removes
a pair once it is dangling (no container uses it) and more than an hour old
(`PLURX_JANITOR_ORPHAN_VOLUME_AGE_SECONDS`).

It does this on every pass, whether or not the disk is short and whether or
not a job is running. The Docker reserve pass is skipped while any container
job runs, so on a busy host it never ran, and that is how one guest built up
47 G. The volume pass is safe beside a running job: Docker refuses to remove
a volume any container uses, and a job's container exists from its first
step to its last. The hour covers the seconds between the runner creating a
job's volumes and creating the container that mounts them. Other volumes,
including the named BuildKit `_state` volumes and 64-hex anonymous volumes,
are never touched.

## Untagged images on a busy Linux runner

Every retag leaves the previous image untagged, and the Docker reserve pass
that would take it is skipped while a job container exists. So on such a pass
the janitor removes images it has seen untagged for over four hours, longer
than a job may run, and that no container uses. It counts from its own first
sighting (`dangling-images` in its state directory), not the image's `Created`
time, which a reproducible build backdates. It removes each with `docker rmi`
and no `--force`; tagged images, containers, volumes and build cache are not
touched.

## Apple job simulators

Each Apple job creates `plurx CI iPhone|iPad|Apple TV <run>-<attempt>`, and
`scripts/apple-tv-navigation-test` creates `Plurx navigation isolated`. They
are 1–3 G each, and the job deletes them in its last step. The workflow's
own sweep only takes earlier attempts of the same run. On 2026-11-25 run 9462
failed on a full disk before that step, and its simulators kept the disk full
for the next job.

The [macOS janitor](../../deploy/runner-janitor/macos/plurx-ci-janitor)
deletes simulators with those names, acting as the runner daemon's
`UserName`.

**While every runner daemon of that user is idle** (no child processes,
`_work` quiet for two minutes), it takes devices whose directory has been
untouched for three hours (`PLURX_JANITOR_SIMULATOR_AGE_SECONDS`), longer than
any Apple job's 120-minute timeout, and checks again before each delete.

**While one is busy**, which on a two-slot Mac is nearly always, it takes only
devices untouched since before every running job started. The runner makes a
folder `<workdir_parent>/<random>/{act,hostexecutor,tmp}` for each host job
before its first step and removes it after its last, so the oldest such
folder's birth time predates any simulator a running job created, used or not.
It deletes nothing unless every busy daemon has a process working in, or
naming, one of those folders, no runner process is outside the daemons it
knows, and every folder's age can be read. A dead job's leftover folder holds
simulators back until it is older than the three hours. A dead job's
simulators that are newer than a still-running job go once that job ends.

## Cluster test databases

The transport recovery roles and the schema-lineage test build real clusters
in a temporary directory. Two things left those behind in the host's `/tmp`:

- **A cancel.** The runner kills the running step with SIGKILL and runs none
  of the later ones, `if: always()` included (job 212950 ends in `RUN signal:
  killed`). The role deletes its cluster when it exits, and never got to.
- **A failure of the lineage test,** which keeps its databases on purpose and
  prints where.

On x1e `/tmp` is a tmpfs, so 2.7 G of leftovers counted as memory. On
2026-12-24 a Rust archive build beside them ran out of it (job 215149).

[`validation/job_scratch.py`](../../validation/job_scratch.py) now runs the voter
and learner roles, the lineage job, and the cluster tests of `cluster_topology`
in `ci.yml`. It points `TMPDIR` at
`.plurx-cluster-scratch.*` in the job's workspace, refuses a tmpfs, and deletes
the directory when the command and everything it started have ended. After a
cancel the runner deletes it with the workspace.

If the runner itself is killed, its workspaces stay, and the janitor does not
clean `_work` because it cannot tell a finished tree from a live one. This
scratch can be told apart: the command and everything it starts hold a kernel
lock on it. The next cluster job on that runner removes each scratch directory
whose lock is free. It touches nothing else in the workspace, and never a
directory whose job still has a process.

A Python program between the wrapper and a cluster must start its children
with `close_fds=False`, as `validation.coverage_profiles` does. Python drops
the lock from them otherwise.

A new job that puts a cluster on disk should run it the same way:

```bash
python3 -m validation.job_scratch run -- make some-cluster-check
```

A database from a failed lineage run no longer outlives its job. Run the test
locally, without the wrapper, to keep one.

## Reading it

`last-run.json` carries `orphan_volumes` and `dangling_images` (Linux) and
`orphan_simulators` (macOS), the number removed in the last pass. `--dry-run` names each one it
would remove.
