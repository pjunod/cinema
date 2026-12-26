# Fast-lane throughput: superseded runs, self-fixing paperwork, the Rust gate

**Status:** built · Added 2026-11-12 (PR #1550) · Companion to
[PAPERWORK.md](PAPERWORK.md) and [RUST-GATE-IMAGE.md](RUST-GATE-IMAGE.md)

Plain terms for any agent (Claude, GPT, OpenRouter) or person working a pull
request into `main`.

## Before you push

```sh
make paperwork          # the bookkeeping rules CI enforces, ~10-60 s, with the fix under each failure
make paperwork-fix      # applies the fixes that are derivable (below) to your working tree; review, commit
scripts/paperwork --body-file <description.md>   # also checks your PR description's Regression-Test: lines
```

`make hooks` runs `make paperwork` on every push. After the trusted publisher has pushed a
`chore(paperwork)` commit to your branch (below), `git pull --rebase` before
your next push.

## What changed, and why

Forgejo, 2026-11-02..12: 359 fast-lane PR runs, 34% success, 53% failure,
13% cancelled; the median PR needed 3 lane runs, p90 9. Most failures were not
about code.

### 1. A new push cancels the PR's in-flight run

The lane's concurrency group was per PR with `cancel-in-progress: false`, so a
push queued behind the obsolete run, and the obsolete run then failed its own
head guard anyway (33 of the 117 analysed preflight failures). It is now
`cancel-in-progress: true`. What a cancelled run had already proved:

| Job | After a cancel |
|---|---|
| paperwork, scope | rerun (about a minute) |
| preflight Python/Node units | successes from earlier *finished* runs are adopted as before; successes the cancelled run earned are not (it publishes no final journal) and run again |
| fast Rust gate | reused when a pass exists on the same Rust inputs ([RUST-GATE-IMAGE.md](RUST-GATE-IMAGE.md#reusing-a-pass)); otherwise it reruns, and the runner-local Cargo cache it had filled stays warm |
| Apple, Android, web | rerun; native receipts only adopt other PRs' merged sources, so a superseded head never reused them |
| worker controller proof | reruns, resuming from the evidence of earlier finished runs only; runs at all only when the PR touches its inputs (validation/worker_control_scope.py) |

The receipt rules treat a cancelled preflight as a terminal job, so a cancel
never wedges a PR ([PYTHON-UNIT-PR-RECEIPTS.md](PYTHON-UNIT-PR-RECEIPTS.md)).

Since 2026-11-24 a push runs only the cheap gate; the heavy jobs run once per
head on request (the `lane` label, [REQUESTED-LANE.md](REQUESTED-LANE.md)). A
push still cancels an in-flight requested run, whose head is then stale, and so
does any label change while `lane` is present; request again for the new head.

### 1a. A job retry can erase the run's artifacts

The inspected Forgejo 17 job-rerun implementation shares the run reset in
`services/actions/rerun.go`: retrying one job deletes **all artifacts of that
workflow run**, including artifacts from successful sibling jobs. Selecting a
failed setup job does not preserve previously published test evidence.

`scripts/ci-failures --retry-job JOB_ID` therefore checks the selected job's
whole run and its paginated artifact inventory before requesting a retry. It
requires terminal run metadata and no unexpired artifacts, including ordinary
build data. Missing or inconsistent identities, unknown expiry, failed API
reads and incomplete pagination refuse the retry. `--dry-run` performs the
same checks and sends no retry request.

```sh
scripts/ci-failures --retry-job JOB_ID --dry-run  # inspect artifact safety before a retry
```

When it refuses, start a fresh lane and let authenticated adoption reuse
finished evidence. Keep the artifact-bearing run intact. This is a client
preflight, not an atomic server-side retention guarantee: another actor can
change the run or publish an artifact between the inventory read and the rerun
request. Requiring a terminal run avoids retrying while its jobs can still
publish; it cannot serialize other clients against Forgejo's deletion.

### 1b. A development check's passes count at merge

Over 48 hours to 2026-12-09, 101 development checks on the compile service
caught real errors on 57 commits at about 14 minutes each, and the requested
lane then ran the same tests again: it failed 71% of the time, at about 3.3
lane runs per landing. A check submitted as
`ci-fleet compile submit --units 'crate …' --units-scope workspace` publishes
per-crate Rust unit receipts. The lane's select step adopts passes whose
content keys match the head. Omit `--units-scope workspace` to build the named
packages and get a faster development check.
A cancelled check publishes nothing, a command request never counts, and a
one-byte change to a crate's inputs runs its tests again.
[RUST-UNIT-DEV-CHECKS.md](RUST-UNIT-DEV-CHECKS.md) has the rules.

### 2. Derivable paperwork fixes itself

The PR `paperwork` jobs run `scripts/paperwork` and stop on failure before
compiler jobs. They carry no persistent publisher credential and do not commit
or push PR-controlled output. The separate ci-fleet publisher uses pinned policy
in a credential-free sandbox, validates the live same-repository PR identity,
and leases a canonical fix commit to the original head. Its dedicated bot push
starts the replacement main-bound lane. Installation and a real replacement-run
canary remain operational acceptance; effort PRs use the local fixer meanwhile.
[PAPERWORK.md](PAPERWORK.md) describes the boundary and supported edits.

The description and title are read from the event payload, not an environment
variable: a long description used to stop the runner from starting the step
(`argument list too long`).

Paperwork failures, 62 job logs of the 65 failed `paperwork` jobs (a run can
fail several rules):

| Rule | Runs | PRs | Now |
|---|---|---|---|
| mobile release counters (mostly: main claimed the same number first) | 23 | 5 | gone: build numbers are derived (`scripts/build-number`) |
| `Regression-Test:` line missing for a `fix(`/`perf(` commit | 19 | 12 | author; message names the commits and the command |
| real host names in the tree | 9 | 3 | trusted publisher/local fixer in Markdown; code stays author-owned |
| file without a functionality point | 8 | 3 | author |
| doc over 40 KB | 4 | 3 | author |
| doc without an index row | 4 | 1 | trusted publisher/local fixer (row from title and Status header) |
| step never started: description too long for an env var | 3 | 3 | fixed (read from the event file) |

Preflight failures, 117 job logs of the 127 failed preflight jobs:

| Cause | Runs | PRs | Now |
|---|---|---|---|
| superseded run refused by the head guard | 33 | 28 | gone: cancelled instead (§1) |
| `history-check`: a landing already on `main` lacks `Regression-Test:` lines or lost an anchor | 31 | 15 | gone: reported, not failed (§2a) |
| rolling-producer ownership inventory count moved | 17 | 15 | author (reviewed allowlist count) |
| `validation-lint` exited 1 with nothing in its log | 9 | 9 | not diagnosed |
| package/toolchain download 5xx or timeout | 6 | 3 | infrastructure |
| formal smoke: TLC timed out | 5 | 5 | infrastructure: lab4 host swapping its runner VM (§2b) |
| other unit/contract tests | 14 | 13 | author |
| a re-run job attempt refused by receipts | 2 | 2 | by design: dispatch fresh runs |

### 2a. The history audit fails a PR only for its own errors

31 failures across 15 PRs came from two or three landings on `main` that
lacked their lines (run 7556: `db1c581e` landed in `90a1bf97`, #1542); every
PR opened after them was red and nothing its author could do fixed it. The
first repair attributed each error by the commits and files it named, so a
PR that edited `tests/client-fixes.toml` still owned every anchor gap on
`main` (six lane runs, 2026-12-03..05, for #2177's and #2239's gaps).

A PR's errors are now the errors of its merge candidate that its merge
target does not already have: the same audit runs on both commits' trees and
histories, and the target's errors are subtracted by message (a row's
position replaced by its id) and by count, so a second duplicate anchor row
is the PR's own. `scripts/history-audit --merge-target REF [--candidate SHA]`
asks it locally. The target's errors are printed under `history errors
already on <REF>` and written to `target/validation/history.json` as
`inherited`. The audit takes about fifteen seconds for both sides (it was
seven minutes on a high-cpu runner for one), and it runs where commits
land, not in the lane:

| Where | Judges | Against |
|---|---|---|
| paperwork, every push | HEAD merged into the base's tip (HEAD alone when that conflicts) | the base's tip (its fork point) |
| `scripts/land`, before the merge | the landing commit it is about to make, message included | the `main` it lands on |
| landing check, every push to `main` | `main` as pushed, whole; fails on any error | names what the push brought apart from what was standing |

So an error on `main` fails `main`'s own run, where it is owned, and no PR.
Both sides count everything reachable from `main` as landed, so a corrective
commit pushed straight to `main` is `main`'s error, never the next landing's.
The differential applies only when both sides load: a candidate whose
ledgers or catalog cannot be read fails as unverified, never as inherited,
even when `main` fails the same way.
The full audit is unchanged wherever no merge target is given: `make
history-check` and `make check` locally, `ci.yml` and `effort-ci.yml`.

### 2b. The formal smoke times out when lab4 swaps its runner VM

`durable-jobs smoke.cfg` explores 3,832,692 states (728,228 distinct) on every
runner. Its fixed 60 s budget (`scripts/check-formal` `SMOKE_CONFIG_TIMEOUTS`)
is not the problem. The problem is one runner's host. From the
`formal-model-<run>-1` receipts and TLC logs (2026-11-22/23):

| runner (TLC banner) | cores TLC sees | smoke.cfg elapsed | states at first progress line |
|---|---|---|---|
| 16-core runner (Linux 7.0.0-43) | 16 | 8.0–8.8 s | 1.3–1.5 M at 3 s |
| 22-core (Linux 7.3.0-nativehdr3) | 22 | 11.5 s | 0.89 M at 4 s |
| gha-lab4-general-01, normal (Linux 6.8.0-149) | 3 | 31.9–33.7 s | 0.19–0.25 M at 3–4 s |
| gha-lab4-general-01, run 9048 | 3 | killed at 60.1 s | **13,005** at 4 s |

- **Why 3 cores:** gha-lab4-general-01 is a 6-vCPU, 8 GiB Incus VM, and its
  runner starts each job container with `--cpus 3 --memory 7g`. So a normal
  run already uses more than half the budget.
- **Why run 9048 ran about 15× slower:** the lab4 host was swapping. From
  2026-11-22 20:15:14 to 20:37:34 a delegated host build (`plurx-build-guard`
  group `job-1306237-…`, capped at 6 CPUs and 11 GiB in `labbuilds.slice`) ran
  next to the two 8 GiB runner VMs, plurxd and gluster, on 30 GiB with 8 GiB
  of swap.
  - In the sar window ending 20:30, swap went from 77% to 93% used, at about
    840–1,100 pages/s out and 290–410 pages/s in.
  - The page cache collapsed from 11.6 GB to 3.1 GB.
  - Load reached 21 with a run queue of 18 on 16 threads.
- **How that kills TLC:** QEMU's guest memory is ordinary host memory, so the
  host swaps it. TLC's fingerprint set and state queue (1.7 GB resident)
  touch pages at random, so each fault stalls a worker.
- **Still visible after the build:** on 2026-11-23 the VM held 2.2 GB of its
  guest memory in host swap. gha-lab4-general-02 holds 2.3 GB in swap as
  well, although its runner (66) has been on hold since 10-13.

The fix belongs to the host, not the budget. A longer timeout would only let a
thrashing runner take longer to pass. The proposal for the CI fleet owner
(E-921A131878) and Paul: make lab4's committed memory fit its RAM. That means
stopping the idle gha-lab4-general-02 VM, and keeping the runner VMs' guest
memory out of host swap while host builds run, for example by holding
`labbuilds.slice` under what the VMs leave free. Today the two VMs (16 GiB),
the build slice (11 GiB) and plurxd exceed 30 GiB.

### Proposed, not done here

- **Description edits do not start the lane** (`edited` is not a trigger, by
  design: status edits would restart it). After adding a `Regression-Test:`
  line, push any commit (`git commit --allow-empty -m 'chore: rerun lane'`).

### 3. The Rust gate

Pinned image, cgroup-sized parallelism and a single type-check; it runs in a
one-job VM of the `ci-fleet-plurx-heavy-v1` label class, not on the idle
high-CPU runners, which do not apply the job's CPU, PID and swap limits. Details and timings:
[RUST-GATE-IMAGE.md](RUST-GATE-IMAGE.md).

### 4. The general lane

Paperwork, scope, preflight, the web gate, the Rust unit select / verdict /
gate jobs and the promotion gate run in the pinned `plurx-ci` image the unit
shards use, so a result no longer depends on which `general` runner took the
job. What the image holds, what it lacks and which jobs stay on the host:
[GENERAL-LANE-IMAGE.md](GENERAL-LANE-IMAGE.md).

## Native build-counter boundary

The Apple project’s `CURRENT_PROJECT_VERSION` is now a fixed placeholder (the
build number is derived at build time by `scripts/build-number`, which is part
of the reviewed tv_navigation input closure). The boundary still validates the
exact reviewed project shape with only that positive integer normalized, so a
placeholder edit cannot change the reviewed closure. Full source fingerprints
and case-input comparisons still include the actual Git blob. Added resources,
scripts, paths or other project edits still require a new independent boundary
review.
