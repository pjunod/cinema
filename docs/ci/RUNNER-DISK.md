# Runner disk — what fills a CI runner, and what is bounded

**Status:** live · **Reconciled:** 2026-11-09

Companion to [CI_EXECUTION_ACCELERATION_PLAN.md](CI_EXECUTION_ACCELERATION_PLAN.md)
(how the lanes are meant to get faster) — this is *where the bytes go, who
deletes them, and what to do when a runner fills anyway*.

Read this before adding a cache to any workflow, and before believing a
`ld terminated with signal 7 [Bus error]` in a CI log.

## Current runner roles and reserved labels

The roster records the existing Forgejo registrations. Neutral names in
`validation/runner-fleet.toml` describe logical placements; the fleet collector
maps live host names through its private alias configuration. Keep registration
IDs and UUIDs when reconciling names.

On `maca`, `gha-maca-linux-arm-01` serves `release-arm64`. CI packaging uses
`gha-maca-linux-arm-02` with `ci-arm64`, one slot, four vCPUs, 8 GiB RAM,
9 GiB persistent swap and a 48 GiB sparse disk. The native release compiler
peaked at 6.9 GiB RSS. Each guest has its own Docker engine and registration.
The CI guest sets `PLURX_CI_BUILDKIT_MAX_GB=10` to cap its reusable build
cache. One package build leaves 14.6 to 15.3 GB there (jobs 154028 and 154123,
2026-12-13), so at that cap the post-build prune removes what the build just
made and the next run compiles cold. The build's Rust toolchain does not rely
on that cache: it is a pinned image
([RUST-TOOLCHAIN-IMAGE.md](RUST-TOOLCHAIN-IMAGE.md)). The retired `gha-macb-linux-arm-01` registration stays in Forgejo history.

Keep `async-proof-owned` on the existing `gha-lab5-general-03` slot.
The owning `codex/async-store-refinement` branch records its target-only
provisioning in commit `f14b400bc` (2026-10-29): one dedicated-label carrier,
preserved registration identity and a private durable proof-storage binding.
That branch owns its dispatch identity, resource admission and proof
qualification rules. Main's roster only records the observed label: no proof
workflow, session or credit. Removing it because main has no requesting
workflow would break that branch's consumer.

`unit-memory-12g`, `ci-coverage`, `primary` and `backup` also retain their
documented compatibility, diagnostic or operational roles. A current workflow
scan alone does not establish that a label is obsolete.

## Runner recovery and memory budgets

The October 11 outage had three causes: host OOMs killed runner VMs;
online daemons lacked labels needed by merge jobs; and the Apple janitor
unloaded a runner whose bootstrap failed. Coverage then occupied the scarce
general/high-cpu pool while six more measurements waited behind it.

| Surface | Operating contract since 2026-10-11 |
|---|---|
| `lab6` and `lab4` | Two 8 GiB runner VMs per host, one active Forgejo daemon per VM. Duplicate `lab6` daemons are disabled. |
| Host user workloads | `user-1000.slice`: `MemoryHigh=4G`, `MemoryMax=6G`, `MemorySwapMax=4G`; this limits all operator processes in that slice, including direct compiles. On `lab4`, `MemoryHigh=3G`, `MemoryMax=4G` leaves room for its separate image builder. Docker production services have separate cgroups. |
| `lab4` swap | The existing 8 GiB swap file is activated and restored in fstab; no new disk allocation. |
| General VM jobs | Runner container options: `--cpus 3 --memory 7g --memory-swap 14g --pids-limit 4096`; one Cargo job and two Rust test threads. Host-mode runner services also have a 7 GiB cgroup cap and 300% CPU quota. |
| Coverage | Reserved `lab6` second VM, `ci-coverage` label only, two CPUs and 6 GiB memory. Manual dispatch replaces push-triggered coverage. |
| `lab3` | The plurx learner, and host of the forge and the curator service. It carries no active Plurx CI runner. Both general runner VMs are retired (`boot.autostart=false`, in no recovery allowlist), and the host-mode compile carrier `gha-lab3-plurx-compile-01` was paused on 2026-12-10 because lab3 is the most loaded node. |
| Apple janitor | Fixed 25 GiB job reserve, no reset for a cache below 1 GiB, verified bounded bootstrap retries, unloaded-daemon recovery before cache inspection, five-minute checks. Intentional `launchctl disable` is respected. |

Each active guest has a persistent 4 GiB swap file. Reconciliation creates it
only with at least 29 GiB free, leaving a 25 GiB disk reserve; existing files
are never replaced. General guests also receive a second 4 GiB `compiler.swap` file, preserving
the active original file. General jobs have 7 GiB resident memory plus 7 GiB swap;
coverage has 6 GiB plus 4 GiB swap. The VM allocation remains 8 GiB. Without
guest swap, two concurrent compiler processes were killed by the 6 GiB cap.
Jobs beyond this combined budget fail inside the guest instead of removing
the VM. A single daemon compiler reached about 7 GiB, so the general resident
cap was raised from 6 GiB to avoid paging its working set constantly. The
retired `lab3` guests receive no swap allocation. Both `lab4` root disks are
100 GiB so toolchains, Cargo caches and swap leave the 25 GiB job reserve.
The final repair check found a later compiler exhausting the initial 10 GiB
combined limit; the additional swap raises that limit to 14 GiB without
increasing host resident allocations.

### Historical effort metadata compilation

The earlier effort Rust job selected the existing `unit-memory-16g` registration below,
with its unchanged capacity-one profile: 16 GiB resident, 18 GiB combined,
three CPUs and 4,096 PIDs. It checks every target and vendor Clippy without
executing Rust units or topology tests. The workflow verifies actual cgroup
limits before prerequisites, uses one Cargo job, omits development/test debug
data and disables incremental compiler state. Metadata checking uses the
development profile even for a test target. The target list and validation
commands remain unchanged.

The cache action supplies a bounded job-local root when the host tool-cache
path is not mounted. This job requires that local mode and its 30 GiB budget,
with a stable `effort-rust-16g` identity. Existing cache preparation/finalization
and disk-floor checks still run. Current-candidate container/cache limits and
successful completion must be observed; configuration alone is not acceptance.

The separate `ci-effort-compile` registration remains capped at 8 GiB, no swap,
four CPUs, one Cargo job and 4,096 PIDs. Its driver remains 2 GiB/one CPU.
The full daemon test frontend exhausted that child limit, including a forced
source-only recompile with debug and incremental state disabled. That earlier workflow did not
select that smaller pool; its original caps and host-only credentials
remain unchanged. Reusing the existing full-unit slot changes no registration,
service configuration or running job and grants no topology eligibility.
The older retired guests remain retired.

The current nonvoter capacity and voter bounds below supersede this earlier recipe.

### Dedicated nonvoter compiler capacity

Two labels promise the same 20 GiB / 4 CPU / cpuset 0-3 / 4096 PIDs /
no-swap box. `ci-nonvoter-release-amd64` routes the AMD64 image and media runtime
publishers and the Linux player APT releases to qualified repository-only
workers on lab1 and jump1. Each physical nonvoter carries one release worker.
Verify effective cgroups for the runner, Docker and BuildKit and record a
successful bounded pickup before enrolling a carrier. `ci-nonvoter-heavy-amd64`
is the separate heavy test pool for host-mode jobs, `package_smoke` and the
other heavy test lanes. The Incus nightly jobs still require the lab1
worker's heavy and Incus labels together. See `validation/runner-fleet.toml`
for how a carrier joins.
Forgejo registrations 62 (`gha-lab1-plurx-heavy-02`) and 63
(`gha-lab2-plurx-heavy-01`) left CI eligibility on 2026-11-13: 62 shared
`lab1`'s 20 GiB parent slice with 01; 63's service had a 20 GiB bound inside
an Android guest with ~10 GiB actual memory. Both are stopped and disabled;
registrations and caches remain. The roster also records the Store roles on lab1 and jump1 (lab2's Store slot retired on 2026-12-19, when the host became the Forgejo host).
The older `lab1` organization registration stays under maintenance labels,
and its three previous GitHub/Forgejo schedulers remain stopped. Preserve
those registrations and their private rollback backups.

#### Compile pool: `ci-nonvoter-compile-amd64`

Only the Rust unit build archive (`rust_units_archive`) still requests this
pool: it needs more than the 20 GiB its container may use, so it does not fit
the heavy label class below. The three `rust_compile` gates, `cluster_daemon`,
the unit suite `check`, `worker_control_proof`, the
gate-image `probe` and `rust_units_baseline` run in one-job CI Fleet
Firecracker VMs of the `ci-fleet-plurx-heavy-v1` label class (a 4 vCPU /
22 GiB guest with a Cargo cache disk; its row is in
`validation/runner-fleet.toml`). Their `container.options` and first-step
cgroup check pin a 4-CPU / 20 GiB box. The fast gate of `main-fast-lane.yml`,
the image `probe`, `check`, `cluster_daemon` and `worker_control_proof` pin
16 GiB instead, in an 18 GiB guest. The static carriers of the pool are lab1, jump1, x1e, intelmac and lab3 (the plurx learner). `gha-lab5-plurx-compile-01` (lab5 is a nonvoter) is rostered but
paused; see its row in `validation/runner-fleet.toml`. Host-mode and package jobs, `web_layout` (it
installs `xvfb` at run time from a Debian snapshot mirror the guest's egress proxy refuses; bake it into the CI image first)
and `vod_web` (its Cargo cache demands 45 GB free, more than the class's 40 GiB guest disk) stay on the heavy test pool `ci-nonvoter-heavy-amd64`; publish and release-image jobs use
the dedicated `ci-nonvoter-release-amd64` pool. lab5 shares 30 GiB and cores 0-3 with other runners
and a `plurxd`; its worker adds `--oom-score-adj=500` so the kernel picks a CI
container before `plurxd`. Watch lab5 memory and root disk.

The compiler VM has 24 GiB. Its `plurx-heavy.slice` enforces a **shared**
20 GiB resident limit, zero swap, four CPUs (0–3) and 4096 PIDs. The runner
service, Docker and external containerd belong to that aggregate. The runner
leaf and default job containers carry the same explicit limits. Both default
and named BuildKit RUN executors were observed inside the aggregate; declared
workflow options alone did not establish containment on the deployed runner.
Every heavy job verifies effective cgroup files before installing tools.
AMD package, automatic-publisher and explicit media-runtime actions use the
inspected named builder. Manual main publication selects its inspected builder
through `BUILDX_BUILDER` and loads the result before its existing push and smoke.

The 31.22 GiB physical host leaves 7.22 GiB outside the VM. The other owner's
source-only compiler container stays stopped, with autostart disabled and
Incus start protection enabled. Its source, cache and configuration are
preserved. Reusing it requires coordinated CI drain and VM downsizing first;
never start it alongside this allocation. Nominal container limits alone do
not reserve memory or prevent accidental overcommit.

Keep the pinned CI image, `make ci-rust-gate`, test profile, two Rust test
threads and 180-minute full-unit timeout unchanged (raised from 120 on
2026-11-11: run 7243 measured ~175 minutes for the full suite on the four-CPU
nonvoter). Compilation uses one
Cargo job. Full run 5991 exhausted a 12 GiB cgroup during daemon test code
generation; an unchanged source-only control peaked at 15.74 GiB under the
former 16/18 GiB envelope. A later native test compile also exceeded 12 GiB
and passed with a 13.09 GiB peak under a 24 GiB diagnostic cap. Neither
isolated compile establishes a passing full workflow. The new 20 GiB worker
requires actual current-source unit and Store qualification; focused Store
smokes and BuildKit probes prove only their stated runtime boundaries.

Before maintenance, drain actual assignments and descendants, preserve the
exact registration and private configuration backups, and verify physical
headroom. Restore the same repository-only three labels at capacity one
only after kernel and executor checks pass. Keep the worker available after
qualification: removing its only registration strands the workflows.
Rollback must restore VM, slice, service and child limits together before
removing the other owner's start protection. The source contract is
[`test_full_unit_suite_has_dedicated_bounded_resident_capacity`](../../tests/operations/test_contracts.py).

The separate host image builder on `lab4` must also be bounded: its Docker
container has a persistent 4 GiB resident and 10 GiB combined memory limit.
Runner guests also disable `fstrim.timer` and stop a running trim without
waiting: scheduled discard on their shared block storage blocked Docker
container startup during verification. Reconciliation preserves this setting.

When recreating a Buildx builder, pass `--driver-opt memory=4g,memory-swap=10g`.
A host build previously escaped the operator slice through root-owned BuildKit
and triggered a global OOM; limiting only `user-1000.slice` does not cover it.
On this 30.45 GiB host, runner allocations (16 GiB), operator ceiling (4 GiB)
and builder ceiling (4 GiB) total 24 GiB, leaving 6.45 GiB for production and
host overhead. Docker retains the builder limits across daemon and host restarts.

The host user budget is persistent systemd configuration:

```bash
sudo systemctl set-property user-1000.slice MemoryHigh=4G MemoryMax=6G MemorySwapMax=4G
```

Each guest runner's `config.yml` keeps `capacity: 1`,
`shutdown_timeout: 3h`, `CARGO_BUILD_JOBS: "1"` and `RUST_TEST_THREADS: "2"`
under `runner.envs`, plus the table's resource flags under `container.options`.
Its `20-resource-budget.conf` systemd drop-in sets `MemoryHigh=6G`,
`MemoryMax=7G`, `MemorySwapMax=7G`, `CPUQuota=300%`. Coverage uses 5G/6G/4G
and 200% CPU. Both set
`Restart=always`, `RestartSec=5`, `KillMode=mixed` and `TimeoutStopSec=181min`
(why: ["A stop waits for the job"](#a-stop-waits-for-the-job)). Reconcile again after a job finishes to apply a deferred restart; do not
stop a daemon or reboot a VM with a live job.

[`deploy/runner-recovery/`](../../deploy/runner-recovery/) installs a
two-minute watchdog on each VM host. Supply a host-specific JSON shaped like
[`runner-vms.example.json`](../../deploy/runner-recovery/runner-vms.example.json):

```bash
sudo bash deploy/runner-recovery/install /path/to/runner-vms.json
sudo plurx-runner-reconcile --config /path/to/runner-vms.json
systemctl status plurx-runner-watchdog.timer --no-pager
cat /var/lib/plurx-runner-watchdog/state.json
```

The watchdog leaves alone any VM with a marker in
`/var/lib/plurx-runner-watchdog/paused/` (it reports who paused it), and
`plurx-runner-watchdog --vm <name>` runs one VM's pass on demand.
[ci-fleet](http://forge.lan:3000/noirr/ci-fleet)'s Drain, Resume and Start VM use exactly these two;
a drained runner is stopped at once when its unit and config let it finish its
job, and otherwise once it is idle ([why](#a-stop-waits-for-the-job)).

The reconciliation command keeps each existing registration and config credentials,
backs up config with mode 0600, activates persistent guest swap, applies
capacity/build/container/service budgets,
updates active job containers immediately and records a pending restart when
configuration changes. It restarts only with no `ACTIONS-TASK-` containers and
no direct runner children; a pending marker survives until an idle pass.
Stopping a runner can cancel its job even with a long systemd stop timeout, because
the process keeps the `shutdown_timeout` it started with. A busy retired runner is
therefore only disabled and reported under `retire_pending`. It keeps taking jobs
until a later run of the command finds it idle, and any job container on the guest
counts as busy. A job accepted between that check and the stop still gets only the
old grace. The JSON carries
explicit labels and retired duplicate units. A coverage guest retires all GitHub
runner services as well; reconciliation refuses to run while one is
to be retired and a GitHub worker is active.
Ansible skips GitHub registration for this guest so a later registration run
cannot restore an old general runner.

Only listed local VMs are eligible. A stopped VM boots when available memory
exceeds its entire configured allocation plus 4 GiB host reserve; an allocation
different from the JSON is an error. Admission also reserves the unused
allocation of running guests and every start accepted in the same pass, because
QEMU commits its pages gradually. Restarts have a ten-minute cooldown and
a ceiling of three attempts per hour. Setting `boot.autostart=false` suspends
recovery for maintenance. Active, starting and draining daemons are never
restarted; inactive or failed daemons are started inside a running guest.

**How to read it:** `errors: []` and `deferred: []` are healthy. A repeated
`insufficient host memory` needs workload placement, not another daemon.
`restart backoff` means repeated VM loss needs investigation. A failed guest
agent probe is reported and retried on the next pass without rebooting a live
VM. Source regressions are in
[`test_runner_recovery.py`](../../tests/operations/test_runner_recovery.py) and
[`test_ci_janitor.py`](../../tests/operations/test_ci_janitor.py).

The live October 11 repair restored all three killed VMs and the Air daemon,
canceled the running coverage measurement and its six queued successors, and
disabled automatic coverage in Forgejo during the workflow transition. The
manual-only definition is now merged and enabled in Forgejo.

## Browser qualification wall-time budget

See [Runner disk operations](RUNNER-DISK-OPERATIONS.md).

## The janitor is the permanent half

Everything above is enforced by jobs, and a job only enforces it on the runner
it happened to land on. The cache server, the Docker image store, and a runner
that has stopped taking jobs need something that runs whether or not CI does.
That is [`deploy/runner-janitor/`](../../deploy/runner-janitor/): a script, a
systemd unit, an hourly timer, and a one-command installer.

```bash
sudo deploy/runner-janitor/install   # copies, enables the timer, ends in --dry-run
```

Run it on every runner host, and inside every runner guest — an Incus guest is
reachable from any cluster member as
`incus exec --project github-runners <guest> -- …`. It is idempotent; running
it again upgrades the script in place. The ARM runner is a Lima VM on a Mac and
runs systemd, so this is the right installer for it too:
`limactl shell plurx-ci-arm -- sudo bash …`.

**On a host with no checkout**, `deploy/runner-janitor/bootstrap` fetches the
four files from the forge and runs the same installer — **and it needs a token,
which is not optional**:

```bash
sudo PLURX_TOKEN=<forgejo token> bash -euc 'f=$(mktemp); curl -fsSL \
  -H "Authorization: token $PLURX_TOKEN" \
  http://forge.lan:3000/noirr/plurx/raw/branch/main/deploy/runner-janitor/bootstrap \
  -o "$f"; bash "$f"; rm -f "$f"'
```

**The shape of that command matters as much as the header.**
`bash -c "$(curl …)"` expands the substitution in the *calling* shell, where
`PLURX_TOKEN` is not set — a `sudo VAR=x` assignment applies only to the
command sudo runs. The header goes out empty, the forge answers 404, `--fail`
makes curl exit 22, the substitution yields nothing, and `bash -c ""` exits 0:
a silent no-op that reports success, holding a perfectly valid token. That
version was written, reviewed and published here before this one, which is why
`test_the_documented_bootstrap_command_works` now extracts this very code block
from this file and runs it.

`noirr/plurx` is private: every raw URL answers 404 to an anonymous request and
200 with that header. The bootstrap shipped without it, so the one-command
install it documented could never have worked on any host — it was published,
handed to an operator, and failed on first use with
`curl: (22) ... 404` followed by `bash: /dev/fd/63: Bad file descriptor`, which
names neither the private repository nor the missing credential. The check that
was supposed to guard it asserted the URL *string* was present in the file,
which it was, correctly, the whole time. `test_the_bootstrap_can_actually_fetch`
now runs the fetch loop against a fake forge that refuses unauthenticated
requests, and against a missing file, because without `--fail` curl writes the
404 body to the destination and exits 0, so the installer is chmod +x'd and
exec'd as root over whatever the forge said. This forge answers `Not found.`,
eleven bytes with no shebang, so that exec fails — but "the install silently
did nothing" is the outcome either way, and nothing about the next endpoint is
promised.

**The Apple runner has its own**, in
[`deploy/runner-janitor/macos/`](../../deploy/runner-janitor/macos/): same
numbers, same three invariants, launchd instead of systemd.

```bash
sudo deploy/runner-janitor/macos/install
```

Verified on `gha-maca-apple-01` on 2026-09-07: it read the runner's label and
config out of the launchd plist, measured 4 G, unloaded the daemon, reset the
directory and loaded it again, and the runner was back `idle` in Forgejo
twenty seconds later.

One difference there is not cosmetic. `systemctl stop` drains — the Linux
installer raises `TimeoutStopSec` to 181 minutes so that it can — and
`launchctl bootout` does not: SIGTERM, then SIGKILL about twenty seconds later,
which on that runner is a killed Xcode build. So on macOS the idle check is the
whole safety mechanism rather than a courtesy, and it is stricter: the daemon
must have no child processes **and** its work root must have been untouched for
two minutes.

**A user-owned Apple standby uses its controller.** The root janitor scans
system LaunchDaemons, which cannot cover a user LaunchAgent. Upgrade the
existing [`plurx-apple-standby`](../../deploy/apple-runner/plurx-apple-standby)
while idle, preserving registration and supervision. Add this member to its
existing JSON configuration. Preserve any `probe_expected_stdout`: its response
must match byte-for-byte.

```json
"janitor": {}
```

Defaults: 20 GiB cache budget, 25 GiB free-space reserve, hourly inspection and
120 seconds of `_work` quiet. Runner YAML must explicitly set a nonzero
`runner.shutdown_timeout` and `cache.dir: runner_directory/cache`. The runner
directory must be canonical and owned by the controller's user. Symlinked
caches and directories without cache-server markers are refused.

Maintenance holds the controller's existing lock, preventing runner startup
during deletion. Busy work is deferred; an idle runner receives one graceful
SIGTERM. After its exit, remaining descendants and quiet time are checked
again. The complete index/blob directory is renamed to
`cache.janitor-retired` before deletion. There is no `launchctl bootout`, forced
kill, `_work` deletion or borrowed operator pause marker. ci-fleet Resume
cannot bypass maintenance; an existing operator pause survives it.

**Read the user receipt.** Set the ci-fleet agent's `janitor_state` to the
absolute path of `~/.local/state/plurx-ci-janitor/last-run.json`.
`janitor.state_dir` overrides its directory. `instances: 1` covers the standby;
`state` distinguishes `healthy`, `waiting_for_idle`, `waiting_for_exit`,
`reset`, `below_reserve_small_cache` and `error`. A small cache under disk
pressure is reported without a useless reset. Failed deletion retires data
outside the active namespace so the runner can create a consistent fresh
cache. The retained directory keeps reporting an error until inspected;
preserve the new active cache when resolving it. An unreadable process
snapshot never establishes idleness.

Run `python3 -m unittest tests.operations.test_apple_runner_standby` before
upgrading. That [suite](../../tests/operations/test_apple_runner_standby.py)
checks busy work, pickup races, pause and failed cleanup. `janitor.budget_gb`,
`reserve_gb`, `quiet_seconds` and `interval_seconds` override defaults;
`quiet_seconds` cannot be below 120. Omit `janitor` for existing system-managed
runners.

**What a pass does.** For every `forgejo-runner*.service` on the host it reads
that runner's own `config.yml` for its `cache.dir`, and if the directory is
over the 20 G budget *or* its filesystem is under the 20 % reserve, it resets
it: stop the runner, delete the directory whole, start the runner. In steady
state it decides `within budget` and deletes nothing. Then, only if the Docker
filesystem is still under its reserve, it prunes stopped containers older than a week, images
unused for two weeks, and daemon build cache older than a week. If still short
and no job container has appeared, it finishes step 2 below (all daemon build
cache, dangling images). If the host is still under its reserve after that,
it removes idle named `plurx-<runner>` BuildKit state volumes
(`buildx_buildkit_plurx-<runner>0_state` that no container mounts), oldest
first, and stops as soon as the reserve is met. A builder in use is never
touched: Docker refuses to remove a volume a container mounts. The receipt
counts these as `builder_states`.

On Linux, a cache smaller than 1 GiB is left warm unless deleting it can close
the measured free-space gap. A Forgejo container in the created, running,
paused or restarting state defers host-wide cleanup. Image and container age
filters protect newly created job containers between inspection and pruning.

A runner may accept an assignment after its idle check. Before stopping it,
the janitor requires the loaded configuration to declare a job timeout and a
longer `runner.shutdown_timeout`. Both must fit the janitor stop timeout and
systemd must allow the full drain. The unit must use `KillMode=mixed`,
`KillSignal=SIGTERM` and the default stop operation so the runner's children
can finish. A recently edited configuration takes effect for this check after
the next runner restart. The journal records a deferred reset when the
janitor cannot verify these conditions.

**Why the whole directory.** `bolt.db` is the only thing that knows which blob
belongs to which key, and it is not a format a shell script should edit.
Removing index and blobs together is always consistent; removing one without
the other promises the next job an entry it cannot download. The cost is a cold
cache for the next few jobs, and nothing in that directory is not reproducible.

**Four invariants, each with a test.** It never resets a runner that is
working — idleness is "the unit's cgroup holds nothing but the daemon, and no
Forgejo job container is running on this host" on Linux and "the daemon has no
child processes, and `_work` has been quiet for two minutes" on macOS, a local
answer either way that needs no API token. It never leaves a runner stopped:
the restart is on a `RETURN` trap for a failed stop, and a failed *delete* is
caught rather than allowed to abort the shell — `set -e` would exit before the
restart, and a `RETURN` trap does not run on shell exit, which is how an
`EBUSY` on a leftover mount would have taken a runner out of the fleet with
nothing left to bring it back. It refuses any `cache.dir`
that is not a runner root ending in `cache` and holding `bolt.db` or a blob
tree — the delete is a whole directory, so the path check *is* the safety
argument. **And its reserve is never below what a job is refused for not
having**, which is the invariant that was missing; see below.

Host-executor jobs have processes in the runner service cgroup. Docker jobs
have separate cgroups. On 2026-09-21, a daemon-only check interrupted four
container jobs on unrelated pull requests. The janitor now queries Docker for
the `ACTIONS-TASK-` names assigned by Forgejo and Gitea. One matching container
makes every runner on that host busy because the task ID alone does not
identify its runner. A Docker error or query timeout defers cleanup. A
host-executor-only machine without Docker still checks its service cgroup
and the full-job drain contract above.

The same question gates the Docker prune, which deletes across the whole host
rather than inside one runner's cache. `docker container prune -f` removes
containers in `Created` state, and `act` goes create then start, so a prune
landing in that window destroys the very container the guard exists to
protect — one `docker ps` without `-a` cannot even see.

**What it reports.** Every pass writes a line per runner to the journal and a
record to `/var/lib/plurx-ci-janitor/last-run.json`:

```json
{"finished":"2026-09-07T22:00:04Z","host":"media1","instances":4,
 "over_budget":1,"reset":1,"short_after":0,"demand_dropped":0,
 "reclaimed_gb":16,"docker_pruned":false,"budget_gb":20,"required_gb":25}
```

`over_budget` and `reset` are deliberately separate: a runner that is over
budget every hour and never idle enough to reset is a real condition, and it
should be visible rather than silently skipped forever.

**`short_after` is the field to watch, and it exists because the alternative
was invisible.** The janitor can free the cache and Docker; the OS, the
toolchains and the 30 G Cargo cache are not its to take. A host whose freeable
bytes are smaller than its gap gets stopped, wiped cold and left short — every
hour, with the summary reporting a successful reset each time. The heuristic
cannot predict that from disk size, so the janitor re-reads free space after a
reset and says so when it did not reach the floor. A `short_after` that is
non-zero hour after hour is a host to give more disk or fewer lanes, not a
janitor to tune.

It counts filesystems, measured at the end of the pass, on which the janitor
did **everything it may** (a reset that happened, or the full Docker pass). A
busy runner or a deferred Docker pass is not short.

**`demand_dropped` non-zero means something on this host is running on the
percentage rule rather than the reserve configured for it** — a demand larger
than half the volume is dropped rather than met (below), which is the original
defect narrowed to one filesystem. Read it as a flag, not as a census: it
counts *checks*, one per runner instance plus one for Docker, so four runners
sharing one short volume read `5` rather than `1`. Deduping by mount point
would cost a `df` per instance to change a number nobody acts on differently.

It is a count and not a reserve figure on purpose. An earlier version reported
the largest reserve seen in the pass, which on a host with one big volume and
one small one read as healthy while hiding the small one entirely. The message
naming the filesystem is printed once per pass; the counter counts every check.

### The reserve has to clear the bar jobs are held to

The janitor keeps a reserve; the preflight refuses a job that has less free
space than `disk-gb` (25 G). Those were two different numbers, and **between
them was a band in which the fleet refused work and the janitor reported every
runner healthy.** 20 % of a 78 GB guest is 15.6 G, so at 18 G free both rules
were satisfied at once — one by turning jobs away, the other by doing nothing
about it.

`gha-lab4-general-01` sat in that band on 2026-09-08: two jobs refused with
`18G available … need 25G`, identical to the gigabyte across both, because the
job kept landing there. **Not because anything pinned it** — eight runners
carry the `general` label, and `gha-lab6-general-02` ran the same lane green with
42 G free the same afternoon. A runner that refuses in fifteen seconds returns
to idle immediately and is therefore first in line for the next job, so a full
runner takes a disproportionate share of the queue and fails all of it —
**it starves the pool precisely because it fails fast.** Worth its own fix: the
preflight could hold the slot on refusal so healthy runners win the race.
So the
reserve is now `max(20 % of the filesystem, REQUIRED_GB)`.

A demand **larger than half the filesystem** is reported and then ignored — it
does not become the reserve. Capping it to half was tried and is worse than
doing nothing: `min(25 G, half)` *is* half for every volume under 50 GiB, so
the smallest hosts in the fleet would carry the most aggressive reserve this
script has ever kept, and prune hourly forever chasing a figure the same
message calls unreachable. **A host that cannot free enough for a lane is a
placement problem, not a pruning one.** The underlying lesson is the original
bug here: a fixed 100 GiB reserve on a 78 GB guest could never be satisfied, so
the pruner deleted everything it was allowed to and failed anyway.

*Larger than* half, not *at least* half: 25 G on a 50 GiB volume is entirely
attainable — the host need only hold under 25 G — and dropping the demand there
would return that host to the 20 % rule while printing that it cannot run the
lane, which would be false.

The janitor is installed standalone on each host and cannot read the workflow
at run time, so the figures are held level by contract tests rather than by an
import. `test_the_janitor_reserve_and_the_preflight_default_are_one_number`
reads `inputs.disk-gb`'s **default**, not the `"${DISK_GB:-25}"` fallback in
the step body — `action.yml` sets `DISK_GB` unconditionally, so that literal
can never fire, and a test reading it stays green while the governing number
moves.

### The band is closed for the default bar, not for every lane

`disk-gb` is a per-lane input and the janitor has one number for the host, so
a lane asking for more than the janitor reserves keeps a band of its own.
**`vod_web` asks for 45 G** for Playwright browsers and an ffmpeg build.
Nightly deep validation and mutation also reserve 45 G for their audited
SDK package export and shipping runtime build. All three lanes need this
room on top of the workspace; nothing reclaims the
25–45 G gap on their behalf. Raising `REQUIRED_GB` to 45 would put it over
half a 78 GB guest, so that demand would be reported and ignored. Placement
must provide the room. `test_no_lane_asks_for_more_disk_than_the_janitor_reserves`
names and counts these exceptions, and fails if another lane copies the bar.

### Every pruner keeps the job's reserve, not only the janitor

The band above was closed in the janitor in September and left open in the two
in-job pruners. `scripts/ci-cache-prune` (Cargo) and `scripts/ci-buildkit-prune`
(the packaging lane's named builder) each kept 20 % of the filesystem free, and
`ci-buildkit-prune` kept nothing at all when the runner could not enter the
Docker root (root:root 0710), which is every Linux runner whose jobs run as
`runner`. On 2026-12-19 `gha-lab1-plurx-heavy-01` showed the result: a 117 GiB
guest holding a 30 GiB Cargo cache, ~16 GiB of images and a 34 GiB BuildKit
state, each inside its own budget, with 22 G free. Every Rust job was refused
(`22G available at /workspace/noirr/plurx, need 25G`), plurx lane runs 17238
and 17244 among them. The janitor pruned everything it was allowed to and
reported that pruning could not reach the reserve. The builder's state lived in
a volume it was not allowed to take, and the in-job pruner that could shrink it
runs only at the end of a packaging job. That runner was getting no packaging
jobs.

Now all three use one reserve: `max(their share rule, the job's disk
requirement)`, with the requirement dropped on a filesystem too small to free
it (the janitor's `floor_kb_for` rule). `ci-buildkit-prune` measures the space
from inside the builder container, which is where `--min-free-space` is
enforced, and falls back to the Docker root. Both in-job pruners report a
reserve they cannot restore as a warning, not a failed job. What holds the rest
of the disk is outside their caches, and the next build is guarded by
`ci-require-disk` anyway. The janitor is the one that reaches the rest,
including idle BuildKit state, as described above.

### Two side effects of raising the reserve, stated rather than discovered

- **Docker prunes sooner.** The Docker block calls the same `floor_kb_for`, so
  on a 78 GB host `docker image prune -af --filter until=336h` and the builder
  prune now fire below 25 G free instead of below 15.6 G, and a host still
  short loses its daemon build cache each hour.
- **Cache resets are less rare.** This page records ~13 G/day of accumulation
  on a 78 G disk, so with 25 G reserved rather than 15.6 G, expect the timer to
  reset caches regularly instead of almost never. That is the intent — a cold
  cache costs a few slow jobs, and the band it replaces cost the fleet the
  whole lane — but the timer's own "in steady state it deletes nothing" note is
  now less true than it was.

```bash
systemctl list-timers plurx-ci-janitor.timer     # when it next runs
journalctl -u plurx-ci-janitor -n 50             # what the last passes decided
cat /var/lib/plurx-ci-janitor/last-run.json      # the last pass, in one line
plurx-ci-janitor --dry-run                       # decide out loud, delete nothing
```

### A stop waits for the job

The installer also drops `KillMode=mixed` and `TimeoutStopSec=181min` onto every
runner unit; `plurx-runner-reconcile` writes the same two into its guests.
Without them systemd signals the job's own processes along with the runner and
kills whatever is left ninety seconds later, and the janitor becomes the thing
that breaks CI.

- **`KillMode=mixed`** sends SIGTERM to the runner alone. It stops taking jobs
  and finishes the one it has, for up to its `runner.shutdown_timeout`.
- **181 minutes** is the longest job, `runner.timeout` (3h unless set), plus a
  minute, so systemd never cuts a drain short. It was thirty minutes, which
  outlasted the ninety-second default but not a long job. The reconciler
  derives a longer value from a longer `runner.timeout`; on a host with only the
  janitor installer, such a runner needs one in a later drop-in.
- **`runner.shutdown_timeout`** must be at least `runner.timeout` too. The
  reconciler writes `3h`, or more where the config already asks for more. The janitor installer does not edit runner configs:
  ci-fleet's agent raises the value once the unit leaves room for it, with one
  drain and restart per runner. A process uses the value it started with, so
  the old one applies until that restart.

On a reconciled guest, run the reconciler too: its `20-resource-budget.conf`
sorts after the janitor's `10-graceful-stop.conf`, so an old one there wins.

With all three, ci-fleet's Drain stops a busy runner at once, and the runner
takes no further job. Without them the agent waits for a moment with no job, and
the runner can take another until then.

An idle runner still stops at once. With all three in effect, `systemctl stop` or
`restart` on a busy one blocks for as long as the job runs, so use `--no-block` or drain it first.
**Drain before a reboot as well**: systemd forces a reboot or power-off through
after 30 minutes (`JobTimeoutSec` on `reboot.target`) whatever a unit asks for,
so the longer value neither delays a reboot further nor protects a job past it.

The janitor's own cache reset is stricter than this and unchanged: it needs a
drain longer than the job limit that also fits its 20-minute stop budget
(`PLURX_JANITOR_STOP_TIMEOUT`), so a runner with a 3h limit defers the reset.

## What this deliberately does not do

- **No cleanup of `_work`.** It holds other jobs' checkouts on a shared
  runner, several repositories deep, and there is no reliable signal from
  outside a job that a tree is finished. It is also small: the preflight's own
  diagnostic on `gha-lab4-general-01` on 2026-09-08 listed the whole checkout
  at about 58 MB — `20M docs`, `19M crates`, `4.6M brand`, and down from there.

  A reaper for it was written and withdrawn on that measurement, and the
  mistake is worth recording because the message invites it: `18G available at
  /opt/forgejo-runner/_work/<hash>/hostexecutor` is `df` on the **filesystem**,
  not a size of that directory. Reading it as one turns "this disk is full"
  into "this directory is full" and builds the wrong fix. Measure `_work`
  before writing anything that deletes from it.
- **No deletion from a job.** A job cannot stop the runner it runs on, and
  partial deletion from the cache server is worse than none.
- **No cache in the workspace.** `CARGO_TARGET_DIR` deliberately lives outside
  `$GITHUB_WORKSPACE`, so `actions/checkout` never has to delete 21 G of build
  output, and so the budget can be enforced across jobs.
- **No pinning of lanes to hosts by disk size.** The floor is proportional, so
  a small guest bounds itself; a roster that encoded disk sizes would go stale
  the first time a volume was resized.

## Kept honest by

`tests/operations/test_ci_cache.py` — that the runner-local path is what a
self-hosted runner takes, that no rollout input can move it, that the floor
stays satisfiable on a 78 GiB volume and keeps a job's 25 GiB on one, that the
BuildKit reserve is measured in the builder and is never below a job's, and
that the audit reports and never deletes. `tests/operations/test_ci_janitor.py` — that the janitor leaves a
cache inside its budget completely alone, resets an over-budget one whole,
never touches a working runner, never leaves a runner stopped, refuses a
`cache.dir` that is not one, and takes idle BuildKit state only below the
reserve, oldest first, never a builder in use or one that is not plurx's. `tests/operations/test_contracts.py` pins the same
shape per lane.
