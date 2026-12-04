# Rust unit fan-out — the relevant tests, compiled once, run across the fleet

**Status:** open — Rust built; Android JVM and Apple unit stages planned (§9) ·
**Decision:** Paul, 2026-11-12 ("all I care about is the code getting the
relevant unit tests run on it") · **Workflow:**
[`rust-units.yml`](../../.github/workflows/rust-units.yml) ·
**Code:** [`validation/rust_units.py`](../../validation/rust_units.py) ·
**Inputs:** [`validation/rust-unit-inputs.toml`](../../validation/rust-unit-inputs.toml)

Until this stage the ready-PR lane compiled Rust and ran Clippy, and the Rust
unit suites ran only in the manual full `ci.yml`
([RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) §2.1). This
stage runs, on every ready pull request, exactly the Rust unit tests whose
inputs the change touches, each at most once per set of inputs, spread over
idle runners. It follows Paul's standing rules: a test only has to pass once on
the code being merged; rebasing must not repeat tests that already passed on
the same inputs; only what failed runs again; history that cannot be
authenticated is simply not adopted.

## Reviewed continuation across test-only source repairs

An explicit manual `ci.yml` dispatch may resume an authenticated selected-PR
Rust run after reviewed test-only repairs. Ordinary same-repository PRs require
all three immutable promotion inputs, an open PR targeting current `main`, a
checkout of its exact live branch tip, and ancestry proving that current main
is included. Automatic branch routing and release qualification still accept
only their established promotion branches. Ordinary manual dispatches produce
`selected-pr-source-gate` evidence; that evidence does not establish a release,
full-workspace unit success, doctest success, or an unaffected crate's result.

The `workspace_rust_evidence` input remains an attachment descriptor with
`sha256`, `attachment_id`, and `attachment_uuid`. Its enrolled document uses
`version: workspace-nextest-shards-v1` and supplies `repository`, `pr`, `branch`,
`base_sha`, `source_commit`, `prior`, `run`, `plan_artifact`, `crate_artifacts`,
`shard_artifacts`, `changes`, and the closed compatibility identifier
`linux-x64-nextest-0.9.151-isolated-two-8m-v1`. Artifact maps name every original
selected crate and every original shard index. Each changed path has its exact
`before`/`after` SHA256, `affected` nextest IDs (`<binary-id> <test-path>`), and
reviewed `reason`. The authenticated writer attests that dependency
classification. Cargo, compiler, feature, image and test-recipe changes are refused. The
adapter admits only explicitly reviewed test/runtime inputs and audited
protocol paths, with exact hashes and affected-body obligations. Runtime
changes do not automatically invalidate or retain unrelated bodies.

The provider independently authenticates the original repository, PR, run,
source, complete plan, all shard jobs and raw status logs, uploaded JSON
receipts, original exact crate keys, and inventory digests. Failures remain
failures. Missing bodies, repeated identities, conflicting outcomes, unknown
IDs, changed recipes, and incomplete shards refuse adoption. Source witnesses
invalidate affected successes without changing the original records. This
bridge does not change `rust_units.py` or its ordinary exact-key reuse rule.

Current required crates are recomputed with that unchanged selector against
the bound current main. The archive compiles the workspace with the original
default feature unification, then lists every selected crate's current test
binary. Historical bodies must remain present and runnable; new selected
bodies are due. Only still-applicable passes are omitted. Ordinary tests use
the original pinned nextest release, one fresh process per body, two concurrent
bodies, and an 8 MiB stack; required ignored tests remain serial. Native
Cargo's shared-process two-thread execution is not claimed equivalent.
Container capacity differs, but compiler, profile, feature unification, image,
FFmpeg recipe, assertion bodies and nextest isolation remain pinned. Resource
availability itself is not a cross-run success guarantee; failures still
require an actual current pass.

The completion receipt names the selected crates, complete current census,
original evidence enrollment, retained IDs, and actually executed IDs. No
manual dispatch, publication, or source-gate completion is implied by preparing
an attachment. Review new adoption code independently before executing it.

### Explicit landing and environment eligibility

`scripts/land --source-gate-run <actual-ci-run>` verifies actual manual CI
provenance, every required CI surface, enrolled per-body Rust coverage and
creator-bound completion artifacts; no status alias or untested acceptance is
used. The fast-lane-only worker proof is retained only when its complete governed staged-source,
library-binding, manifest and tool inputs are byte-identical to both current
main and its authenticated origin. Gate-local paperwork binds the current PR
body/title. Release publishers still reject schema2 source-gate receipts.

Before any Rust body, a bounded owned-child capability probe logs the kernel,
checks self/child `pidfd_open`, PIDfd STOP/CONT/TERM signals and nonblocking
`waitid(P_PIDFD)` stop/continue/exit observations, then reaps the child and
closes its descriptors. Unsupported environments refuse without fallback or
skip. Placement uses an empirically eligible worker; pools are unchanged.

The separately typed `main-python-journal-continuation-v1` provider uses the
unchanged original main-unit start/final journal authenticator and source
fingerprints, plus reviewed all-path imported-implementation impacts. It
authenticates every inherited pass in its originating run’s own journal, requires
all-path imported-input impact witnesses from each actual origin to the current
candidate, preserves original source/run identities, and stops on unknown applicability
instead of replaying valid passes. Main-lane records are never relabelled as
native ci.yml discoveries.

### Publication without duplicate automatic bodies

Keep the PR draft while publishing the reviewed head. Dispatch its bound manual
source gate and add exactly `Manual-Source-Gate: <actual-run-id>` to the PR body
before gate-local paperwork executes; preserve all Regression-Test fields.
Paperwork binds the semantic title with only the forge's WIP/[WIP] control
prefix removed, so readying the PR preserves its exact subject/body identity.
After the manual gate really completes, readying the PR triggers the ordinary
scope job. That job independently authenticates the actual same-head/current-main
manual gate, every required surface, enrollment and exact current census before
omitting duplicate heavy work. Invalid claims fail scope; absent claims preserve
default routing. Landing still prints real ci provenance and requires the explicit
source-gate run; no status alias or untested exemption is created.

Paperwork uses the same authenticated Python method plan. Enroll exactly one
`Paperwork-Continuation:` JSON line containing `version: 1`, `pr`, `head`,
`base`, and the `python_unit_evidence` attachment descriptor before publication.
The draft paperwork job validates retained methods and reports the remaining
methods as pending; it grants no qualification for those pending methods. All
catalog, regression-field, release-counter and web syntax checks still run.
For a local pre-push hook, explicitly set
`PLURX_PAPERWORK_CONTINUATION=publication` and
`PLURX_PAPERWORK_PUBLICATION_PR=<number>` with the existing API credentials and a
compatible Python on `PATH`. That route requires a clean checkout on the PR's
actual branch, current main, a draft PR, an authenticated writer enrollment and
proof that the actual remote head is an ancestor of the exact local target.
It preserves both head identities instead of pretending the target is published.

The final manual paperwork step authenticates its own successful preflight job
and the original named unittest results between source-bound execution markers.
Retained methods plus direct current passes must cover every method in the
complete current paperwork rule inventory. The schema2 paperwork receipt stores
this method coverage, original preflight job/run and log digest; qualification
and landing validate it again. Default paperwork still executes its full rule
set, and readying an enrolled PR requires the completed authenticated manual
source gate. A preliminary deferral never becomes a passed method.

The cluster facade census and media wire compatibility checks read the exact
comparison tree. Imported journals omit the resolved runtime `origin/main`,
so these two methods run against the bound current main in the selected
preflight. Other paperwork methods keep their authenticated source outcomes.

A selected missing CVVDP RGB16 packing case requires its pinned NumPy 2.2.6
wheel on CPython 3.12 on Linux x86_64. Preparation verifies the official wheel and
complete package closure, stages it under `target/validation/python-deps`, and
checks the actual import before any selected test body. Only the operations
process receives that NumPy namespace; no global install, image change or model
runtime is involved. The execution markers and qualification artifact retain
the actual interpreter/package identity. An unavailable dependency fails
preparation instead of crediting a skip. Default unenrolled execution is unchanged.

The source-gate provider uses unchanged `rust_units.Keys` with one closed
metadata projection: only the scope step's API-token env plumbing is removed.
Original compile/test recipe bytes must match their reviewed digest. Actual
workflow hashes and projected recipe hashes are both retained in the completion
witness. Standard Rust selector/cache keys and ordinary branch behavior are
unchanged; no projected key is published as a standard crate receipt.

## 1. What runs when

| Trigger | What happens |
|---|---|
| Every ready main-bound PR | `main-fast-lane.yml` calls `rust-units.yml` after preflight; `Main promotion gate` requires its result. Drafts run none of it. |
| `workflow_dispatch` of `rust-units.yml` on any branch | The same stage against `base` (default `origin/main`). Its receipts count for later PR runs. |
| Docs-only or client-only PR | The content selector still runs: Rust tests may read those files. It builds nothing when every content key is unchanged. |

The stage is six jobs (names are part of receipt authentication):

1. **`Rust units: select`** (any `general` runner, in the `plurx-ci` image like
   every general job — [GENERAL-LANE-IMAGE.md](GENERAL-LANE-IMAGE.md)). Computes
   every unit crate's content key at the head and at the merge-base with the
   base (§3). A crate is *due* when they differ. For each due crate it then
   looks up authenticated receipts under the head key (§4) and drops the tests
   that already passed. If nothing is left, no other job does any work.
2. **`Rust units: build archive`** (`ci-nonvoter-compile-amd64`, the bounded
   20 GiB/4 CPU container in the private `plurx-ci` image ci.yml's full Rust lane
   uses). Builds `cargo nextest archive --workspace --exclude plurx-cluster-check`
   — the whole unit workspace, so feature unification is exactly `make unit`'s
   (plurx-core gets `hiqlite-store` from plurxd) — but archives only the due
   crates' test binaries. Unchanged crates are fresh in the persistent
   `rust-units` Cargo lane, so a warm build costs what changed. It also
   checks the selector's manifest graph against `cargo metadata` and fails if
   they disagree. It then lists the archive and writes the plan: remaining
   tests per crate and the shard count, `ceil(tests / 700)` capped at 20 (one
   shard for a small change, about 15 for the whole suite; §8 says why shards are
   this small).
3. **`Rust units shard i`** (matrix from the plan, any idle x64 `general`
   runner, the same `plurx-ci` image with the general-job cap of 7 GiB +
   7 GiB swap and 3 CPUs, so a shard on a production voter host is bounded
   like every general job). Runs `cargo-nextest nextest run --archive-file …
   --partition slice:i/N --profile ci --test-threads 2` with the plan's
   filtersets. Shard 1 also runs `make vodencode-restart-check`'s two ignored
   real-FFmpeg restart tests serially. The shard reads a fresh nextest JUnit
   report for each invocation and checks that its case outcomes, totals and
   nextest exit agree. It prints the validated records separately from
   escaped diagnostic output. A shard fails if it cannot establish these
   results. Test failures go into its receipt.
4. **`Rust units: verdict`** proves the shards ran every planned test exactly
   once (a missing shard, missing test or skipped planned case fails it; a test
   in two shards or one outside the plan is an integrity failure), publishes
   one receipt per crate, and lists failures.
5. **`Rust units: merge-base check of failures`** runs only when something
   failed. It checks the merge-base out in place (head's tools kept aside),
   runs exactly the failing tests there, and classifies each: **fails at the
   merge-base too → pre-existing on main**; passes there, is skipped there,
   or does not exist there → **new**. This classification is diagnostic only.
6. **`Rust unit verdict`** is the stage's single result. Every due case needs
   an authenticated same-key historical PASS or a PASS from the current run.
   A baseline failure cannot substitute for that positive evidence. Missing,
   malformed or unknown required outputs fail closed. The main promotion
   gate also requires success when Rust units were selected; a skipped
   selected stage cannot bypass the verdict.

What `make unit` runs and this stage does not: doctests (nextest cannot run
them; `make unit` runs them through `cargo test`), and `spike-lock-check` /
`test-socket-permission-check` (preconditions, not tests; the Rust gate runs
`spike-lock-check`). Each test runs in its own process under nextest, where
`make unit` runs a binary's tests as threads of one process. Two harness
adjustments follow from that, both in files that are key inputs:

- `RUST_MIN_STACK=8388608` (the workflow): state `cargo test` builds once per
  binary is built again on every test's own 2 MiB thread, and the first full
  run overflowed it in 59 plurxd tests (mostly `transcode::source_actor`).
  8 MiB is what the replicated Store shards already use.
- Archived CLI integration tests use the runtime `CARGO_BIN_EXE_*` path
  nextest remaps, with Cargo's compiled path as a fallback for ordinary test
  runs. A baked builder path cannot launch a binary extracted on a shard.
  This covers the archived desktop-control and notification-broker CLI fixtures.
- Shard and merge-base containers provision `dbus-daemon`: the tray's private
  session test launches `dbus-run-session`, which development libraries alone
  do not provide. No host service or runner installation changes.
- The ci profile's `default-filter` leaves out
  `scan::probe::tests::fixture_child_*`: child bodies that decide they are the
  child from `--exact <name>` in their arguments — exactly how nextest starts
  every test — and then sleep for minutes or exit 13. Their parent tests still
  spawn them; a test keeps the filter equal to that set.

A test that only passed because a process-local lock serialized it against
another would also surface here; the merge-base check reports it as new or
pre-existing like any other failure.

## 2. Run the same selection locally — one command

```bash
python3 -m validation.rust_units local --base origin/main --run
```

It prints each due crate with the inputs that changed, then runs the same
`cargo nextest run --workspace --exclude plurx-cluster-check -E 'package(=…)'`
and the serial ignored tests. Without `--run` it only prints the commands.
Local runs do not read or write receipts. Install nextest with
`cargo install --locked cargo-nextest@0.9.151` (or its release binary).

## 3. How a crate's content key is computed

`Keys.key(crate)` is SHA-256 over `rust-units-key-v1`, the crate name, and the
sorted `mode blob path` lines of its input set, all read from git objects of
one commit (no checkout). The input set
([`rust-unit-inputs.toml`](../../validation/rust-unit-inputs.toml) explains it
in place) is:

1. every tracked file outside `crates/` that no `exempt` glob matches — so
   `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `clippy.toml`,
   `vendor/**` and anything new at the top level re-key **every** crate;
2. every workspace member manifest (Cargo unifies features across the whole
   workspace archive build), plus the `harness`: this workflow (which pins the CI image digest and the
   nextest release), `.config/nextest.toml`, the FFmpeg and native-deps
   actions, `validation/rust_units.py` and the inputs file itself;
3. the directories of the crate and of every workspace crate in its closure:
   its normal, build and dev dependencies, then their normal and build
   dependencies (a dependency's dev-dependencies are not part of your test
   binary), plus external path dependencies;
4. every tracked path a closure crate names through `../` in a string literal
   (`include_str!`, `include!`, `concat!(env!("CARGO_MANIFEST_DIR"), "/../..")`,
   `Path::join("../../scripts/mkpgs")`), resolved against the file's and the
   manifest's directory — this is how `plurxd` picks up `scripts/mkpgs`,
   `docs/CLIENTS.md` and the `tests/playback` fixtures although those trees are
   exempt;
5. the declared `reads` of the crate's own `[[dynamic]]` sites: a test that
   finds the workspace at run time (`CARGO_MANIFEST_DIR` then `.parent()`/
   `.ancestors()`/`.pop()`) can read anything, so each such site is declared
   with what it reads and which tests read it. These key only the declaring
   crate (no other crate links its tests), and when they are the only inputs
   that changed, only those named tests are due — the rest of the crate's
   inputs are unchanged. `tests/validation/test_rust_units.py` fails when a
   site appears, moves function, or disappears without the declaration
   changing; the archive job fails when a named test does not exist.

Consequences worth knowing: a change under `crates/plurxd/src` also makes
plurx-core's three census tests due (they read plurxd's sources), and any
crate's `src` change makes plurxd's seam census test due, but not the rest of
either crate; a `plurxd/build.rs` change re-keys plurxd and nothing else; `git describe`
(embedded by plurxd's build script) is deliberately not an input — it is the
commit's identity, not its content. Exempting a tree is a claim that no Rust
test reads it except as items 4 and 5 find; keep that list to documentation,
clients, CI configuration and non-Rust test suites.

## 4. Receipts — how a pass is reused, and when it is not

The verdict publishes, for each crate it ran, an artifact named
`rust-units-<crate>-<key>` (90-day retention) holding `receipt.json`: crate,
key, commit, run, publishing job, the shard jobs whose logs hold the
evidence, the crate's full test listing digest, and the passed and failed
test ids (`<binary-id> <test name>`). The name is content-addressed, so
`select` finds every earlier result for exactly these inputs with one
`GET /actions/artifacts?name=…` per due crate, whatever branch, PR or session
produced it.

A receipt is adopted only when all of these hold (`Authenticator`):
the run exists in this repository and its commit is the receipt's commit; the
publishing job is terminal and its own log shows that exact artifact being
uploaded; **the key recomputed by the current code from the receipt's commit
equals the key being looked up** — the key covers the harness, so a run with a
different workflow, CI image or producer can never match; and each adopted
pass appears in a complete JUnit outcome frame in a named shard job's log.
The frame's count and digest bind its case records to the invocation.
A recorded failure or a case without positive evidence stays due. A lookup,
download, fetch or parse failure leaves that evidence unavailable. History never fails the stage; only the current run's own integrity
does.

Passes union across runs: a crate whose union of passes covers its whole
listing under the key is skipped outright; otherwise only the tests that have
not passed run. That is what makes a re-push, a rebase onto an unrelated
`main`, or a second PR with the same crate inputs near-free, and what makes a
re-run after one failure run only that failure. `tests/validation/test_rust_units.py`
proves the invalidation rules on real git histories: a dependency's source
change re-keys its dependents, an unrelated crate or a docs change does not,
`Cargo.lock` and the harness re-key everything, an exempt fixture named by a
literal re-keys only its reader.

## 5. Continuing after a failure

Keep the completed run and its artifacts. Start a fresh run on the corrected
source, with the same intended base, so selection can authenticate each
existing pass and run only the failed or invalidated remainder. A shard is a
partition of cases, not the unit of reuse: rerunning a whole failed shard
would also repeat its successful cases. Overwriting an evidence-bearing run
can also remove artifacts needed by later adoption.

- **Same committed source:** dispatch `rust-units.yml` with
  `{"ref": "<branch>", "inputs": {"base": "<sha or origin/main>"}}`.
  The new run adopts authenticated same-key passes before planning work.
- **Changed source:** commit the correction and use the normal PR/train lane.
  Its selector reuses matching passes and leaves changed-input cases due.
- **Required coverage:** compare the final plan with adopted and newly passed
  IDs. A missing, skipped, absent, or failed required case remains due.
  Baseline classification and historical merge errata do not clear it.

Do not use the workflow-job rerun endpoint or close/reopen a proof-bearing PR
as a substitute for case-level continuation. Keep the original failures and
adoption provenance visible.

## 5a. Checkpoints — what a killed shard keeps

**Problem, measured.** A shard printed its evidence only after nextest exited,
so a shard that died (timeout, lost runner, spot reclaim) left nothing: jobs
115426 and 115428 ended with SIGTERM at 751 and 926 passed tests and zero
evidence lines. The retry itself already worked (run 11494 adopted the 8,496
passes of the five surviving shards of run 11452), with one defect: it
partitioned the remainder with `hash:i/N` again, nextest hashes the test name
alone, and when the new count divides the old one every lost test lands in one
new shard (run 11535: three shards planned for 1,660 tests, two empty, the
third carried all of them and was lost again).

**Checkpoint.** The shard runs nextest with its libtest-json event stream
(`STREAM_ARGUMENTS`, format version pinned) on stdout and the console on
stderr. For each `{"type":"test","event":"ok"}` event it prints at once,
flushed, one line `rust-units pass ["<binary-id> <test>"]`. The runner sends
the job log to the forge as it grows, so a pass is off the runner within the
runner's report interval; a VM that vanishes loses at most the last batch.
Nothing else in the stream is evidence. `failed` events are ignored: nextest
reports the tests its own cancellation killed as failed (probe run 11658). A
test that was running when the shard died has no outcome and runs again.

- **Names.** The stream names a test `<crate>::<target>$<test>`. `stream_index`
  maps that to a planned test by crate, target and test name (a lib's target
  is the crate's own name; `-` and `_` are not told apart). A name that fits
  no planned test, or two (a lib and a binary of the crate's name with the same
  test), gets no checkpoint. It is never guessed. The first full run (forge
  run 11757) showed why the target must be matched exactly: one module is
  compiled into both the `plurx-core` lib and its `store_contract` target,
  and a lib that matched any target left those twelve tests without one.
- **Agreement.** When nextest exits, the shard prints the report frame as
  before and then requires every checkpoint to be a PASS of that report, or
  it fails. If the report itself is unusable it prints a summary no reader
  accepts and fails, so its checkpoints are not mistaken for a killed
  invocation's. A report PASS without a checkpoint is a warning in the log,
  not a failure: the frame still proves it, and only a kill would repeat it.
- **One owner.** `run_nextest` adds the stream's arguments together with the
  variable that enables them. `nextest_command` stays plain nextest for the
  reviewed continuation, which runs the command itself.
- **Output.** Each pipe has one reader and they share one lock, so lines never
  interleave. Any line that is not a checkpoint is printed in the escaped
  `nextest: ` field or not at all.

**What a checkpoint proves.** What a frame case proves, from the same
producer: pinned nextest, run by the stage's shard job, said this test
passed. It lacks the frame's count, digest and exit agreement, which exist
only once an invocation ends, so `logged_outcomes` keeps frames authoritative:

- a checkpoint printed before a complete frame must be a PASS of that frame,
  or the log is rejected (this is how a shard's own failed agreement check
  reads to everyone else);
- only checkpoints after the last complete frame stand alone, as passes of an
  invocation that never finished, and not if a case record printed after
  them denies one;
- a repeated checkpoint, or one for a test an earlier frame already names,
  rejects the log;
- a checkpoint line cut off mid-write, and case records that no summary
  closes at the end of the log, prove nothing and are dropped. Case records
  followed by a later summary still reject the log, as before.

Every other check of `Authenticator` is unchanged: run, commit, publisher
upload, recomputed key, evidence job identity and terminal status.

**Claim.** A receipt stays the producer's claim. For each shard index without
a receipt artifact the verdict reads that job's log (`checkpointed_passes`,
same parser, the job token) and adds its outcomes to the crate receipts,
limited to planned tests no shard receipt reported. They never enter
`collect`, so the run stays incomplete and red. A log that cannot be read or
trusted is skipped, reading is bounded in time, and no error in it can keep
the shard receipts from being published. `evidence_jobs` names only the
shards whose receipt or log contributed: a shard that never ran has no log,
and naming it voided the whole receipt at adoption.

**Retry.** Unchanged entry point (§5): a fresh run on the same head.
Partitions are `slice:i/N`, which nextest deals out in turn after the
filters, so a remainder of any shape splits evenly and slow modules spread
(predicted max/mean shard time 1.10 against 1.28 for `hash`). The verdict's
exactly-once check catches a split that disagrees between shards.

**Not built, and why.** Chunked invocations, one report each, would keep the
frame path untouched but idle a thread at the end of every chunk: plus 25%
wall time at 24 tests a chunk on the measured durations. An in-shard deadline
would add a second way to stop without adding evidence: a shard killed by its
job limit keeps its passes like any other. Not covered: a run cancelled as a
whole (a new push) never runs its verdict, so it publishes no receipt.

## 6. Known constraints carried over

- Environment: the `plurx-ci@sha256:6a989b4d…` image (Jellyfin FFmpeg 8, Rust
  1.97.1), the same as ci.yml's full Rust lane, not the fast Rust gate's Ubuntu
  24.04 / FFmpeg 6. A change of image is a change of every key.
- `hiqlite-store`: kept by building the whole unit workspace (§1).
  `plurx-cluster-check`, `cluster-integration-tests` and `hiqlite-contract-tests`
  stay in their ci.yml lanes.
- Memory: two test threads per shard inside the 7 GiB general cap; the
  `unit-memory-*` labels remain reserved for coverage.
- Pre-existing failures: the merge-base check diagnoses their origin; it never
  authorizes promotion. Every failing case remains due until a valid positive
  pass exists under its current key; re-run as in §5.
- Archived binaries run from the extraction directory: a test that spawns a
  sibling binary must read `CARGO_BIN_EXE_<name>` at run time (nextest sets
  it) with the compile-time value as the fallback, as
  `plurx-desktop-control/tests/trust_roots.rs` does.

## 7. cargo-nextest — the trade-off

nextest 0.9.151 (`Apache-2.0 OR MIT`), a single static binary fetched from
its GitHub release and checked against its SHA-256; nothing enters the Cargo
graph. It buys the archive (compile once on one host, execute on others, with
the workspace remapped), deterministic `slice:i/N` partitions, filtersets that
name exact tests, and per-test process isolation; each outcome is read from
nextest's own status lines in the job log — the same lines a later run
authenticates a receipt against. The costs: one
more pinned tool to bump (version in the workflow, `.config/nextest.toml` and
`NEXTEST_VERSION` in the module — a test keeps them equal), no doctests, and
per-process isolation that can surface tests which relied on sharing a
process. The alternative, partitioning libtest binaries by hand as
`validation/store_shard.py` does for one Store binary, would have to
reimplement the archive and remapping for thirty test binaries.

## 8. Measured cost

The recovered first full run reached all six shards (jobs 69739–69744).
Its logs show stack overflow aborts, child fixtures invoked as standalone tests,
a baked CLI executable path and a missing `dbus-run-session`; the harness fixes
above address those concrete causes. Those logs predate the corrected harness
and are not passing evidence for it.

Dispatched proofs on 2026-11-13 establish the following boundaries:

| Proof | Result |
|---|---|
| Leaf-only change (run 7615) | Only `plurx-tray` selected; all 43 cases and final verdict passed. Wall time 34m44s, including archive33m48s. |
| New commit, unchanged leaf inputs (run 7623) | Authenticated prior passes; archive, shards and baseline all skipped. Zero test bodies rerun; wall time14s. |
| Core change restored to the final lane tree (run 7618) | All six shards and coverage verdict passed. Failure-only merge-base check stopped at the 25 GiB disk guard; this is incomplete qualification, not a green gate. Total54m17s; archive8m13s. |
| Full corrected harness seed (run 7610) | 8,102 passing cases authenticated in the subsequent PR selector; 30 cases remained unpassed. Baseline capacity prevented classification. |

### Shard size (2026-12-02)

A shard is what a timeout, a lost runner or a reclaimed spot VM costs, so its
size is a cost decision, not a pool-size one. Until 2026-12-02 the count was
capped at six, the size of the x64 `general` pool when the stage was built,
and a full run (10,494 tests, 6.3 hours of test time) put 1,650 to 1,770 tests
in each shard. Measured over 146 shard logs from 2026-12-01 and 12-02:

| Runner | Six shards (measured) | Fifteen shards (predicted from the same per-test times) |
|---|---|---|
| 3-CPU general runners and the AWS overflow VMs | 33 to 57 minutes | 10 to 16 minutes of tests, median 12.5 |
| The two slowest general runners (2-CPU quota, cores about three times slower per test) | 12 of 12 shards hit the 90-minute limit at 85 to 93% | about 40 minutes, 55 for the heaviest shard |

In the same week 13 running shards died with their spot VM, 3 to 29 minutes
in, and each lost everything it had run.

The cap is now 20, so `ceil(tests / 700)` sizes a full run (15 shards) and the
suite can grow to 14,000 tests before shards do. nextest's `hash:i/N` hashes
the test name alone (xxHash64; reproduced for 10,491 of 10,492 placements in
the six-shard logs), so the prediction above was the real partition: 656 to 773
tests per shard, the heaviest carrying 1.28 times the mean test time, because
the slow tests (`transcode::source_actor`, `http::shared_source_playback`,
`vodserve::tests`) do not spread evenly by name. That spread does not justify
replacing `hash:` partitions with duration-balanced ones, which would turn
the plan's few filter expressions into an explicit list per shard and need a
duration table kept current. The shard limit stays 90 minutes: the heaviest
shard on the slowest runner (about 57 minutes with the archive download; shard
1 also runs the two serial FFmpeg restart tests) plus the 20 minutes nextest
gives one hung test before it ends it, so a hang is reported as a TIMEOUT case
in the verdict and not as a lost shard.

Each shard pays about one to two minutes before its first test (checkout,
the archive download and extraction, nextest), so fifteen shards spend about
fifteen more runner-minutes than six on a full run, and read the archive from
the forge fifteen times. Reading a candidate run's evidence costs one request
per shard log, so the selector's request budget grew with the cap
(`FORGE_BUDGET`). `rust_units.py` and the workflow are harness inputs of every
crate's key, so the pull request that changed the count runs the whole suite
once at the new size; the execution log records what that run measured.

These are execution and reuse proofs, not a measured speedup claim. Concurrent
main changes require fresh keys for affected crates; receipts remain reusable
only where the recomputed key matches. The final combined PR's lane must pass
before landing. Runner capacity remains separate operational acceptance
work. The merge train is retired; the heavy lane now runs once per head when
a session asks for it with the `lane` label
([REQUESTED-LANE.md](REQUESTED-LANE.md)).

## 9. Other languages — follow-up plan

| Surface | PR-time unit execution today | Plan |
|---|---|---|
| Python (`tests/validation`, `tests/operations`) | Runs in preflight with per-test receipts ([PYTHON-UNIT-PR-RECEIPTS.md](PYTHON-UNIT-PR-RECEIPTS.md)). | No change. |
| Web / Node | Every Node web and playback test runs in `fast web syntax gate`, with receipts (`validation.web_unit_receipts`). | No change. |
| Android JVM | `fast Android compile` builds the debug app; `make android-test` runs only in ci.yml. | Add `make android-test` to the Android job, gated by `ci_scope.android_jvm`, with a content key over `clients/android/**` plus the Gradle wrapper, stored in this receipt format with Gradle's per-test JUnit as evidence. |
| Apple unit (XCTest) | The Apple job compiles and runs the 32 TV navigation journeys with native receipts ([NATIVE-CI-RECEIPTS.md](NATIVE-CI-RECEIPTS.md)); `make apple-test` runs only in ci.yml. | Add `make apple-test` beside the journeys on the same runner, keyed by the native receipts' existing source closure. |
| Rust doctests | Not run at PR time. | One `cargo test --doc` job per due crate on the archive host, keyed by the same crate key. |
| Merge-base outcomes as receipts | Each lane run with failures rebuilds the merge-base and re-runs them, even when the same merge-base was checked before. | Publish the merge-base check's outcomes under the merge-base keys (`selection.json` has them) and consult them before compiling. |

## 10. Proposed: a faster archive and a wider fan-out

Status: proposal, 2026-12-04, effort E-1FA51D7D3D. Nothing in this section is
built. Every step that changes a runner, the overflow scaler or the cloud
account needs the owner's recorded approval first.

**Where a full run's time goes now** (forge runs 11757 and 11786, fifteen
shards):

| Phase | Measured | Why |
|---|---|---|
| Archive build | 29 and 31 minutes | 490 crates compiled with **one** Cargo job: `scripts/ci-cargo-jobs` budgets 12 GiB a job and the compiler container has 4 CPUs and 20 GiB |
| Waiting for a runner | shards started over a 36-minute spread (run 11663) | fifteen jobs, nine general slots |
| Shard tests | 11 to 20 minutes on most runners, 38 to 47 on the slowest three shards of run 11786 | per-test speed of the runner |
| Verdict to gate | under 2 minutes | |

The archive build is now the longest phase and it is serial by a memory rule,
not by the work. The shard phase is bounded by its slowest runner. Both builds
compiled the whole graph. The compile runner keeps a persistent `rust-units`
target, so a pull request that touches a leaf crate builds far less (§8
records 8 and 34 minutes for two earlier builds); how long a typical warm
build takes has not been measured and decides how often §10.3 would pay.

### 10.1 Bind the archive to the plan by digest (prerequisite)

Today a shard takes `archive.tar.zst` and `plan.json` from one artifact of its
own run and trusts both because the run id names them. Nothing records the
archive's digest, and the shard reads the plan without checking it. The
forge's artifact store is the trust anchor inside a run.

Before the archive can come from a second place:

- the archive job writes the archive's SHA-256 and size into `plan.json`;
- a shard always takes the plan from the forge (the `rust-units-plan-<run>`
  artifact the archive job already publishes for the verdict), whatever the
  archive's source;
- `rust_units.py shard` checks the size and the digest before it extracts
  anything, and refuses to run on a mismatch.

The bytes may then come from anywhere, because the statement of what they must
be still arrives over the channel that is trusted today. This changes
`rust_units.py` and the workflow only.

### 10.2 Serve the archive from where the shard runs

The archive is about 515 MB. A cloud shard reads it from the forge on the home
network through the tunnel; fifty cloud shards would read 26 GB over the home
uplink per run.

- The archive job keeps uploading the forge artifact, and also uploads the
  same file to an object-store bucket in the cloud runners' region, under a
  key that is the digest.
- A runner that has a mirror exports its URL prefix in the job environment. A
  shard with that variable reads `<prefix>/<digest>`; a shard without it
  reads the forge artifact as now. Home runners stay on the local network and
  cloud runners stay in their region.
- The prefix is for locality, not integrity. A pull request controls the
  workflow and `rust_units.py` at its head and could point its own shards
  anywhere or skip the check; that harms nobody else, because both files are
  inputs of every crate's key and receipts from a changed harness match no
  other change. Integrity comes from the digest of §10.1 and from the key.
- The bucket is untrusted storage. The archive job runs pull-request code, so
  its write credential must be assumed readable by any pull request: it is
  short-lived, may only put new objects under the prefix (no overwrite, no
  delete, no list), and objects are size-capped. A wrong object under a
  digest fails the check; it cannot produce a pass.
- If the mirror read fails or the check fails, the shard falls back to the
  forge artifact and says so in its log, and the verdict counts the
  fallbacks: fifty silent fallbacks would recreate the uplink load this
  removes. A mismatch from the forge artifact fails the shard.
- Objects expire after a few days (bucket lifecycle rule); receipts never
  refer to them.

Needs: a bucket, the put-only credential for the archive job, and read access
for cloud shard runners. All three are cloud-account changes.

Not yet checked: a fresh cloud VM also pulls the CI container image. If that
comes from the home registry it outweighs the archive and needs the same
treatment.

### 10.3 Build the archive on a large cloud VM when that is faster

With the 12 GiB rule a 64 GiB VM runs five Cargo jobs and a 128 GiB VM ten.
A full build should then take 8 to 12 minutes; this is an estimate, because
the final links and the archive packing are serial, and it must be measured
before anything is switched. The archive is portable between runner classes:
every runner uses the same pinned image and the build sets no CPU-specific
flags.

What has to change in the workflow:

- The archive job's runner label and its container limits (`--memory 20g
  --cpus 4`, which a later step also asserts) are fixed text today. A second
  size needs either two archive jobs, of which the selection runs one, or a
  routing output from the select job that sets the label, the limits and the
  asserted bounds together.
- A cloud build VM starts with an empty target directory, so it always
  compiles everything, while the home compile runner is warm. The cloud build
  therefore pays only for builds that are near-full anyway (a change to a
  core crate, the toolchain or the lockfile). The select job already knows
  which crates are due and can route on that.
- There is no "wait for a cloud runner, then fall back" in a static job. The
  routing decision is made once, in select; if the cloud job is then lost,
  the stage is requested again by the same rule as any lost job (§10.5).
- The build VM uploads to the bucket of §10.2 directly and to the forge once
  through the tunnel. One 515 MB copy leaving the cloud costs about five
  cents at the standard outbound rate; fifteen minutes of a 16-vCPU spot VM
  is a few cents.

Separately, and without any cloud change: the 12 GiB budget was measured on
daemon Clippy drivers, not on this build. Recording the archive build's peak
memory (one line from the container's `memory.peak` at the end of the step)
would show whether the existing 20 GiB container can run two or three jobs.
That alone could halve a full build on home runners.

### 10.4 Wider fan-out, in two steps

*Step 1: more, smaller shards with the present receipts.* About 210 tests a
shard gives fifty shards of four to five minutes of tests on a 3-CPU runner.
A lost shard then costs minutes, a slow runner holds one small shard and not
a fifteenth of the suite, and the evidence model stays: each shard is still a
forge job whose log the verdict authenticates. Four things in
`rust_units.py` must change together, and adoption must be proven again at
the new count:

- the shard size (700 tests);
- `MAX_SHARDS` (20), which would otherwise hold the count at twenty;
- the job listing the authenticator reads, which is one page of 50 jobs: a
  run with fifty shards has more, the shard jobs past the page would not be
  found, and nothing from them would be adopted (it fails closed, but every
  retry would rerun everything);
- `FORGE_BUDGET` (600 requests), sized for twenty candidate runs of twenty
  shard logs.

The shard time limit (90 minutes) should shrink with the shard. The price is
the per-shard overhead (one to two minutes, paid fifty times instead of
fifteen: about an hour more runner time per full run) and fifty runner
registrations and log streams when the shards run in the cloud. It pays only
with a burst of cloud capacity: the overflow scaler launching the whole wave
in one request (the launch change drafted for spot placement) instead of one
VM every three minutes. Estimated, not measured: about 30 minutes from
archive to verdict with fifty spot VMs, 20 with the faster build, at about 60
cents a run against about 40 now.

*Step 2: a work queue.* One job uploads the archive and a list of test
batches; each VM claims a batch, records results, and claims again; a
reclaimed VM's batch returns to the queue when its claim expires. This
balances load across fast and slow machines and makes a reclaim invisible to
the run, which answers §10.5 inside the run. It also moves the evidence out
of forge job logs into a store the verdict must authenticate (keyed by
archive digest, test and attempt, each VM able to write only its own run).
That replaces the receipt trust model of §4 and §5a and needs its own design
and review. It is not proposed until step 1 has been measured and found
insufficient.

### 10.5 What stays open

- Who starts the retry after a reclaimed shard (stage 4 of the effort) is
  still decided separately; step 1 makes each retry smaller, step 2 would
  remove the question for shards.
- Timing-sensitive `plurxd` tests fail on slow or mixed CPUs today. Asking for
  fifty spot VMs across several instance types makes that more likely; the
  burst should stay within the instance family the runner rule names until
  those tests are fixed.
- The cloud account's spot limit and the overflow scaler's monthly ceiling
  are sized for three general VMs, not fifty.

### 10.6 Order

`rust_units.py` and the workflow are inputs of every crate's key, so each
pull request that edits them costs one full run. The plurx changes are
therefore batched:

1. One pull request: the archive digest and size in the plan with the shard's
   check (§10.1), the mirror read with its fallback, inert until a runner
   exports a prefix (§10.2), the peak-memory line (§10.3), and the job-listing
   pagination with a larger request budget (§10.4). One full run.
2. A measured trial build on a large-memory cloud VM, and a measured warm
   build at home (§10.3): owner approval for the VM.
3. The bucket, its credentials and the runner prefix (§10.2): owner approval
   for the account changes.
4. Archive routing by build size (§10.3) and shard size 210 with a higher cap
   (§10.4 step 1), in one pull request, with a burst launch first at twenty
   VMs: owner approval for the scaler change and the spot limit.
5. Decide on the work queue from what step 4 measures.

## Execution log

| Date | Model | Session | Milestone | Commit / PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-11-12 | claude-opus (subagent) | https://claude.ai/code/session_01BCWLA2XZeAA1hHD47D9JB2 | Rust selection, receipts, nextest fan-out, docs | branch `claude/ci-unit-fanout` | Built; measurements in §8. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | Shards of about 700 tests: cap 6 → 20 | branch `claude/rust-unit-smaller-shards` | Prediction in §8 "Shard size"; measured run pending. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | First full run at fifteen shards (forge run 11663) | PR 2169, head `695b0aeee` | 10,425 tests in shards of 654 to 769. Thirteen shards on 3-CPU runners took 11 to 17 minutes of tests (672 to 1,032 s); the two on the slowest general runners took 40 and 50 minutes (2,425 and 2,992 s, 41 and 51 minutes as jobs), against 40 and 55 predicted and a 90-minute limit. No shard was lost. Two tests failed, neither from this change: one timing assertion on a slowest runner that passes at the merge-base, one that also fails there. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | Per-test checkpoints, verdict claims from a killed shard's log, sliced partitions (§5a) | branch `claude/rust-unit-checkpoints` | Design reviewed adversarially before code; nextest behaviour from probe run 11658; a measured kill is pending. |
| 2026-12-03 | claude-fable-5-2 | effort E-1FA51D7D3D | Per-test checkpoints on the real crates (forge runs 11786, 11810) | PR 2173, head `39bfdeca5` | Fifteen shards of 694 to 696 tests; 10,436 passes and 10,436 distinct checkpoint lines. Two timing-sensitive `plurxd` tests failed on a slowest runner; the same-head rerun ran those two only and adopted the rest. An earlier run (11757) left 12 passed tests without a checkpoint, the §5a "Names" defect, fixed before this one. |
| 2026-12-03 | claude-fable-5-2 | effort E-1FA51D7D3D | Measured kill of a shard (forge runs 11878, 11909) | throwaway branch, main `82c8ce33f` plus a workflow edit, deleted | Shard 8 of 15 sent itself SIGTERM after 350 of its 696 tests had a checkpoint, about five minutes in, and left no receipt. The verdict accepted the 350 checkpoints. The next run on the same commit planned one shard of 348 tests: the 346 without a pass and two failures from other shards. No test with a checkpoint ran again. Not measured: a VM that disappears without notice, where the log tail may not reach the forge. |
