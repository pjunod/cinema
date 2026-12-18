# Rust unit fan-out — the relevant tests, compiled once, run across the fleet

**Status:** open — Rust built; Android JVM and Apple unit stages planned (§9) ·
**Decision:** Paul, 2026-11-12 ("all I care about is the code getting the
relevant unit tests run on it") · **Workflow:**
[`rust-units.yml`](../../.forgejo/workflows/rust-units.yml) ·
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
| Every ready main-bound PR | `main-fast-lane.yml` calls `rust-units.yml` once the structural gate passes; `Main promotion gate` requires its result. Drafts run none of it. |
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
   uses; or its own AWS VM, §5c). Builds `cargo nextest archive --workspace --exclude plurx-cluster-check`
   — the whole unit workspace, so feature unification is exactly `make unit`'s
   (plurx-core gets `hiqlite-store` from plurxd) — but archives only the due
   crates' test binaries. Unchanged crates are fresh in the persistent
   `rust-units` Cargo lane, so a warm build costs what changed. It also
   checks the selector's manifest graph against `cargo metadata` and fails if
   they disagree. It then lists the archive and writes the plan: remaining
   tests per crate and the shard count, `ceil(tests / 700)` capped at 20 (one
   shard for a small change, about 15 for the whole suite; §8 says why shards are
   this small).
3. **`Rust units shard i`** (matrix from the plan, each in a fresh one-job
   CI Fleet Firecracker VM of 3 vCPU and 9 GiB on the non-voter slots the
   `ci-fleet-plurx-shards-v1` policy lists, the same `plurx-ci` image in a
   container of 3 CPUs and 7 GiB without swap, which a first step checks).
   Runs `cargo-nextest nextest run --archive-file …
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

Not run here: doctests (`make unit` runs them through `cargo test`) and the
`spike-lock-check` / `test-socket-permission-check` preconditions. Each test runs in its own process under nextest, where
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
   nextest release), `compile.yml` (§4a), `.config/nextest.toml`, the FFmpeg,
   native-deps and Cargo cache actions, the scripts the build runs,
   `validation/rust_units.py` and the inputs file itself;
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

## 4a. Development checks count

`ci-fleet compile submit --units 'crate …'` builds the named packages and runs
their selected tests. Add `--units-scope workspace` to use the lane's feature
selection and publish adoptable receipts when workspace inputs match.
See [RUST-UNIT-DEV-CHECKS.md](RUST-UNIT-DEV-CHECKS.md).

## 4b. Workspace scope and the workspace receipt

`rust-units.yml` takes two more inputs. Their defaults (`scope: selected`,
`adopt: true`) are the stage described above, unchanged.

- `scope: workspace` makes every unit crate due, whole: no merge-base
  narrowing and no `only` subset. `select` still compares with the
  merge-base and reports which keys changed, as a diagnostic.
- `adopt: false` adopts nothing: no receipt is looked up, and every due test
  must pass in this run.

A workspace-scope run publishes `rust-units-workspace-<run>`, whose
`receipt.json` records the commit, run, scope and adopt flag. For every unit
crate at the head it also records the key, the test listing (count and
SHA-256), the tests that passed in this run, any failures, and the adopted
passes grouped by the run whose receipt proved them. When a crate was skipped
outright, the receipt also names the run whose receipt supplied its listing
(`listing_run`). The verdict writes the receipt. When the run executed
nothing, because every crate was already proved under its key, the gate
writes it.

`python3 -m validation.rust_units verify-workspace --receipt FILE --head SHA
--run ID [--require-no-adoption]` accepts the receipt only if all of these
hold:

- Its commit and run are the ones given.
- Its crates are exactly the unit crates at `SHA`, with the keys this code
  computes there.
- No crate has a failure.
- Each crate's passes from this run and from adoption are disjoint, and
  together they match the crate's listing exactly (count and digest).

The run itself is authenticated through the CI API, so the check needs
`GITHUB_TOKEN`. The forge must record the run at `SHA` in a receipt workflow,
and its publishing job (the verdict, or the gate when nothing ran) must log
this exact upload. Each pass the run claims must appear in a shard job's
evidence frame.

Adopted passes and adopted listings are authenticated again with the same
`Authenticator` that `adopt` uses. They are refused under
`--require-no-adoption`, and also when the receipt says its run did not
adopt.

`ci.yml` is not a key input, and any branch can dispatch it. A `ci.yml` run's
evidence therefore counts only when the `ci.yml` it ran is byte-identical to
the head's, the same rule as a development check's `compile.yml`. Its stage
jobs log `workflow_dispatch`, the only way `ci.yml` starts.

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

**Not built.** Chunked invocations (one report each) idle a thread at each
chunk's end: plus 25% wall time at 24 tests a chunk. An in-shard deadline adds
no evidence: a shard killed by its job limit keeps its passes anyway. Not covered: a run cancelled as a
whole (a new push) never runs its verdict, so it publishes no receipt.

## 5b. AWS spot fan-out — a large plan as one shard job

With the repository variable `RUST_UNITS_FANOUT=aws`, a plan that would need
two or more shards (over 700 tests) is planned as **one** shard (`"executor":
"fanout"` in `plan.json`). `Rust units shard 1` then runs
`python3 -m validation.fanout.ci` instead of `rust_units shard`. A smaller plan,
or any plan without the variable, runs exactly as before; switching the
variable re-keys nothing.

The job:

1. puts the archive (by digest), the listing and `git archive HEAD` in the
   `plurx-fanout` bucket, and the plan's tests in the DynamoDB queue as batches
   of about 100;
2. runs `validation/fanout/executor.py` from the image in
   `validation/fanout/executor-image.json`. EC2 Fleet uses five zones and
   one VM size per request to avoid rounding up. Allow one 4-vCPU slot per
   700 tests up to `RUST_UNITS_FANOUT_SLOTS` (default 8), at most twice
   that target including replacements. Try Spot first. Only quota
   (`RUST_UNITS_FANOUT_VCPU`, default 32) or capacity shortfalls trigger
   immediate On-Demand fallback at roughly twice the price. Other Spot
   errors block fallback for that attempt;
3. prints one report frame per finished batch in the format of §5a, built
   from the executors' results after checking each against the evidence
   digest its executor computed from nextest's JUnit report. No checkpoint
   lines are printed, each test is in at most one frame, and a test nextest
   never reported has no outcome (it stays due). Failing tests' console output
   is copied into the log, escaped;
4. writes the shard receipt when every batch has finished. If 80 minutes pass
   first it fails without a receipt, and the verdict claims the frames already
   printed (§5a), so a re-run repeats only the rest.

Trust: the evidence is the shard job's log, as before, but its frames now come
from the executor VMs through DynamoDB. The executor image, the executor role
and the `plurx-fanout-ci` key (Forgejo secrets `AWS_FANOUT_CI_KEY_ID` and
`AWS_FANOUT_CI_SECRET`, given only to that step) join the trusted base.
`validation/fanout/**` is a harness input, so a change to the fan-out code or
image re-keys every crate. The AWS side (bucket, table, executor VPC and
template, roles, the CI user and a guard that ends any fan-out VM older than
two hours) is `validation/fanout/stack.yaml`.

Measured on 2026-12-03 (10,445 tests, 8 slots of 4 vCPU on spot m7a): 20.5
minutes from launch to the last result, $0.25 of executor time, 0 failures, 4
reclaimed VMs replaced without a lost batch.

## 5c. The archive build on its own AWS VM

`RUST_UNITS_ARCHIVE=aws` builds the archive cold on a 16-CPU AWS VM:
[RUST-UNIT-ARCHIVE-VM.md](RUST-UNIT-ARCHIVE-VM.md).

## 6. Known constraints carried over

- Environment: the `plurx-ci@sha256:6a989b4d…` image (Jellyfin FFmpeg 8, Rust
  1.97.1), the same as ci.yml's full Rust lane, not the fast Rust gate's Ubuntu
  24.04 / FFmpeg 6. A change of image is a change of every key.
- `hiqlite-store`: kept by building the whole unit workspace (§1).
  `plurx-cluster-check`, `cluster-integration-tests` and `hiqlite-contract-tests`
  stay in their ci.yml lanes.
- Memory: two test threads per shard inside the shard VM's 7 GiB container; the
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
per shard log; `FORGE_BUDGET` grew with the cap.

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

[RUST-UNIT-BURST.md](RUST-UNIT-BURST.md); the VM build is §5c.

## Execution log

| Date | Model | Session | Milestone | Commit / PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-11-12 | claude-opus (subagent) | https://claude.ai/code/session_01BCWLA2XZeAA1hHD47D9JB2 | Rust selection, receipts, nextest fan-out, docs | branch `claude/ci-unit-fanout` | Built; measurements in §8. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | Shards of about 700 tests: cap 6 → 20 | branch `claude/rust-unit-smaller-shards` | Prediction in §8 "Shard size"; measured run pending. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | First full run at fifteen shards (forge run 11663) | PR 2169, head `695b0aeee` | 10,425 tests in shards of 654 to 769. Thirteen shards on 3-CPU runners took 11 to 17 minutes of tests (672 to 1,032 s); the two on the slowest general runners took 40 and 50 minutes (2,425 and 2,992 s, 41 and 51 minutes as jobs), against 40 and 55 predicted and a 90-minute limit. No shard was lost. Two tests failed, neither from this change: one timing assertion on a slowest runner that passes at the merge-base, one that also fails there. |
| 2026-12-02 | claude-fable-5-2 | effort E-1FA51D7D3D | Per-test checkpoints, verdict claims from a killed shard's log, sliced partitions (§5a) | branch `claude/rust-unit-checkpoints` | Design reviewed adversarially before code; nextest behaviour from probe run 11658; a measured kill is pending. |
| 2026-12-03 | claude-fable-5-2 | effort E-1FA51D7D3D | Per-test checkpoints on the real crates (forge runs 11786, 11810) | PR 2173, head `39bfdeca5` | Fifteen shards of 694 to 696 tests; 10,436 passes and 10,436 distinct checkpoint lines. Two timing-sensitive `plurxd` tests failed on a slowest runner; the same-head rerun ran those two only and adopted the rest. An earlier run (11757) left 12 passed tests without a checkpoint, the §5a "Names" defect, fixed before this one. |
| 2026-12-03 | claude-fable-5-2 | effort E-1FA51D7D3D | Measured kill of a shard (forge runs 11878, 11909) | throwaway branch, main `82c8ce33f` plus a workflow edit, deleted | Shard 8 of 15 sent itself SIGTERM after 350 of its 696 tests had a checkpoint, about five minutes in, and left no receipt. The verdict accepted the 350 checkpoints. The next run on the same commit planned one shard of 348 tests: the 346 without a pass and two failures from other shards. No test with a checkpoint ran again. Not measured: a VM that disappears without notice, where the log tail may not reach the forge. |
| 2026-12-09 | claude-opus-5-5 | effort E-5F914D7C8C | Development checks publish receipts the lane adopts (§4a) | branch `claude/lane-reuses-dev-checks` | Proof in RUST-UNIT-DEV-CHECKS.md. |
