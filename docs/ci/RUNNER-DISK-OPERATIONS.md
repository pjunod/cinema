# Runner disk operations — how to read and reclaim job storage

**Status:** live. Companion to [RUNNER-DISK.md](RUNNER-DISK.md).

## Browser qualification wall-time budget

The complete web-layout job has a 45-minute overall cap. Full run 6007
(internal 6036) passed in 25m39s, including an 8m04s cold build and 4m45s after
its 104 captures. Run 6030 (internal 6059) instead spent 13m56s compiling and
about 4m40s preparing the fixture; its former 30-minute cap canceled the job
after 103 successful captures. The observed stages project about 35 minutes
for completion, with roughly ten minutes of margin at the new cap. This is
budget calibration, not evidence of a passing qualification.

The job still runs all registered layouts and the live-TV acceptance, reporter,
Cinema, library-row and subtitle browser contracts. Per-step capture timeouts
remain 45 seconds, with the existing restricted two-attempt retry policy; no assertion, golden,
required step, downstream VOD dependency or promotion gate is relaxed.

## A full runner does not report a full disk

It reports a linker crash:

```
error: linking with `cc` failed: exit status: 1
= note: collect2: fatal error: ld terminated with signal 7 [Bus error]
```

The linker was writing when the filesystem filled, and a truncated write
surfaces as SIGBUS. That is the same message a genuine miscompile produces,
so a fleet out of disk looks like a toolchain fault, and the real
`No space left on device` appears hundreds of lines later if at all. On
2026-09-06 three runners hit this in one afternoon and jobs were re-run that
could never have passed.

`scripts/ci-require-disk` runs first in every Cargo lane for exactly this
reason: it fails the job on its first line, names the runner, and lists the
largest directories. It deletes nothing — the work root holds other jobs'
checkouts, and a cleanup that guesses which are finished is how a running job
loses its tree.

## The three things that fill a runner

Measured on the fleet on 2026-09-07, when the whole thing was full:

| Consumer | Where | Measured | Bounded by |
|---|---|---|---|
| Runner cache server | `<runner>/cache` (`bolt.db` + blobs) | 41 G on `gha-lab6-general-01`, ~167 G fleet-wide | the janitor timer, and nothing else |
| Runner work root | `<runner>/_work` (checkouts) | ~58 M on `gha-lab4-general-01`, 2026-09-08 | nothing, and it does not need to be |
| Cargo caches | `$RUNNER_TOOL_CACHE/plurx-ci/cargo/...` | 30 G budget per runner, shared by its `-uid<N>` executor roots | `scripts/ci-cache-prune`, before and after every job |
| Docker + BuildKit | `/var/lib/docker` | 101 G images · 58 G build cache on media1 | `scripts/ci-buildkit-prune` (50 G) and the janitor |

A dead job's leftovers: [RUNNER-JOB-LEFTOVERS.md](RUNNER-JOB-LEFTOVERS.md).

### The cache server evicts nothing. Ever.

A Forgejo runner serves `actions/cache` itself, out of the directory named by
`cache.dir` in its `config.yml` — a `bolt.db` index beside a tree of blobs.
`forgejo-runner` 13.1.0 has **no eviction of any kind** for it. Its own
`generate-config` offers `enabled`, `dir`, `host`, `proxy_port` and the shared
secrets, and nothing else: no size cap, no TTL, no garbage collection. Every
entry the server is ever handed is kept until somebody with root deletes it.

So the rule that follows is not a preference:

> **Nothing that grows per commit may be written to the runner cache server.**

`gha-lab6-general-01` is what breaking that rule looks like: 118 entries, 41 G,
every one created in the previous three days, on a 78 G disk — about 13 G/day,
which fills a runner guest in a week. The entries were `Swatinem/rust-cache`
tarballs of the target directory (~380 M–1.1 G each) and `type=gha` BuildKit
layer blobs.

### Where the caches live now

The choice follows the runner, never a configuration variable:

```
 RUNNER_ENVIRONMENT == github-hosted? ── yes ──▶ hosted cache service
        │ no                                     (evicted by the service)
 RUNNER_TOOL_CACHE set? ───────────── no ───▶ hosted cache service
        │ yes
        ▼
 runner-local, bounded:  $RUNNER_TOOL_CACHE/plurx-ci/cargo/<runner>/rust-<v>/
   · CARGO_HOME and CARGO_TARGET_DIR both live here
   · LRU-pruned to 30 G before the job and again after it
   · under a filesystem floor of 20 % of the volume, never below the 25 G a job needs
 and BuildKit:  a named `plurx-<runner>` builder, pruned to 50 G per job
```

This used to be gated on `persistent-eligible: true` *and*
`CI_EXECUTION_MODE` being `shadow` or `accelerated`. That variable has never
been set on this repository, so the condition was false on every job and every
job took the unbounded branch — while a complete bounded implementation sat in
the tree behind a flag nobody had set. **A bound a configuration variable can
switch off is not a bound.** The inputs are gone; there is one path per runner
kind and both are bounded.

## The floor is a share of the disk, not a number

`ci-cache-prune` and `ci-buildkit-prune` both keep a reserve free: **20 % of
the filesystem**, with a 10 GiB minimum that is itself capped at a quarter of
the filesystem.

It was a flat 100 GiB. The runner fleet is not all large disks — the Incus
guests are 78–97 GB volumes — so on those the reserve was larger than the
entire filesystem, `healthy` could never be true, and the pruner would delete
every cache it was permitted to delete and then fail the job anyway. No cache
and no build, which is worse than either.

## How to read a job's cache report

Every Cargo lane writes two blocks into the job summary.

**`### Runner cache server`** — the directory nothing evicts.
`retained: N GiB in M entries` is the number to watch, and `oldest entry` says
how far back it goes. Under ~20 G on a 78 G guest is healthy; at 20 G the
audit raises a `::warning::` naming the runner, and that runner wants a janitor
pass. The audit never deletes: index rows and blobs have to go together —
remove a blob and leave its row and the next job matching that key is told the
entry exists and then fails to download it — and removing them together means
stopping the runner, which a job running *on* that runner cannot do.

**`### Cargo cache`** — `prune decision: within-budget` means nothing was
deleted. `pressure` means the budget or the floor was breached and the pruner
evicted, oldest toolchain first, then least-recently-used lane, then the
registry caches. Repeated `pressure` on the same runner is a real signal: the
budget no longer fits the work, or something outside the budget is eating the
volume.

## Running out anyway — the operator's pass

Read the number first, then act on the largest one. All of it needs root on
the runner host; the Incus guests are reachable from any cluster member with
`incus exec --project github-runners <guest>`.

```bash
# 1. What is actually on this runner
du -sh /opt/forgejo-runner*/cache /opt/forgejo-runner*/_work /home/runner
docker system df                       # images and build cache, if it has docker

# 2. Docker first: it is the biggest and the safest. Running containers keep
#    their images; the build cache is reclaimable in full.
docker builder prune -af
docker image prune -f

# 3. The cache server, only while that runner is idle. Index and blobs go
#    together or the next job is promised an entry that cannot be downloaded.
systemctl stop forgejo-runner-<name>.service   # a live job may be cancelled: check idle first
rm -rf /opt/forgejo-runner/cache
systemctl start forgejo-runner-<name>.service
```

Check idle before step 3 — `status` on the runners API, not a guess:

```bash
curl -s -H "Authorization: token $TOKEN" \
  http://forge.lan:3000/api/v1/repos/noirr/plurx/actions/runners \
  | python3 -c 'import json,sys; [print(r["name"], r["status"]) for r in json.load(sys.stdin)]'
```

Step 3 costs the next few jobs a cold cache. That is the whole cost; there is
no data in that directory that is not reproducible.

## Historical effort metadata compilation

The earlier effort Rust job selected the existing `unit-memory-16g` registration,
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

The current nonvoter capacity and voter bounds in
[RUNNER-DISK.md](RUNNER-DISK.md) supersede this earlier recipe.
