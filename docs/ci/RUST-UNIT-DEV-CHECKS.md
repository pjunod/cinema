# Rust unit development checks the requested lane adopts

**Status:** built · Added 2026-12-09 · effort E-5F914D7C8C · **Decision:** Paul,
2026-12-09 ("let a lane reuse matching dev-check results") · **Code:**
[`compile.yml`](../../.forgejo/workflows/compile.yml) (the `units` request),
[`validation/rust_units.py`](../../validation/rust_units.py) (`devcheck-*`,
`Authenticator.development_check`), noirr/ci-fleet `cifleet/compile_cli.py`
(`--units`)

A test has to pass once on the code being merged. An agent already runs the
tests its change affects while it develops, on the compile service, and the
requested lane used to run them all again. Now a development check publishes
the same per-crate receipts the lane publishes, and the lane's `select` step
adopts the passes whose content keys match the head it is testing. Only the
remaining tests are planned. It is the lane's existing reuse rule
([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §3, §4) with one more producer.

Measured before the change (2026-12-07..09, 48 hours): 101 development checks
on 100 commits, 57 of which caught real errors at about 14 minutes on one VM.
The requested lane (16 shards plus gates, median 81 minutes) failed 71% of the
time, at about 3.3 lane runs per landing.

## Run one

```bash
ci-fleet compile submit --units 'plurxd plurx-core' --wait
ci-fleet compile submit --units plurxd-media-core --units-filter 'test(/the_stale_fel_pass_is_due_once_per_interval/)' --wait
ci-fleet compile submit --units plurxd --units-scope workspace --wait
```

`--units` names unit crates. `--units-filter` takes a nextest filterset and
runs only the tests of those crates it matches. Omitting the filter runs each
selected package's whole test listing. Choose `--units-scope workspace` if you
need the requested lane to adopt eligible passes. The Forgejo Compile workflow
also exposes this as the `units_scope` input. The resulting receipts bind to
the snapshot's content.
A units check runs the CI test harness and reports its own test result.

## What the check runs

The same `compile` job (same runner label, container, 90-minute limit and
job name, so the ci-fleet background policy and its catalog profile are
unchanged) takes the `units` branch instead of running a command:

1. builds a nextest archive with one `--package` per named crate. The
   `workspace` scope instead builds the archive exactly as the lane does:
   the whole unit workspace with `--features plurxd/cluster` and the lane's
   `RUST_MIN_STACK=33554432`. A targeted check cannot name `plurxd/cluster`
   unless plurxd is selected, so it gives each named package, and each
   member it depends on directly, the features of its own that the lane's
   build turns on: those `plurxd/cluster` reaches and those the other
   members' dependency specs name (`plurxd-media-core/cluster`,
   `plurx-core/hiqlite-store`, `plurx-core/fixtures`, `test-support`;
   `rust_units devcheck-features` walks the manifests from `LANE_FEATURES`).
   The direct dependencies matter for crates with no `cluster` feature
   (`plurxd-media`, `plurx-support`): theirs forward nothing to plurx-core.
   For every unit crate this gives each workspace crate the check builds
   the lane's features. Crate sources come from a fresh Cargo home and
   are checked against `Cargo.lock`. The build uses a runner-local Cargo
   target when it has space, and builds on workspace scratch when it does not.
   Every `compile.yml` job except a workspace-scope check also wraps rustc in
   `sccache` (the `cargo-cache` action's `compiler-cache` input). Its directory
   sits beside the lane targets in the runner's Cargo root, so one job's
   compiled crates are hits for a later job with the same flags and Cargo home,
   even when the lane target lacks them (another profile or package set) or
   spilled to scratch. Targeted checks use their own fresh Cargo home, so they
   share hits with each other rather than with command jobs. The cache is at
   most 10 GiB and only what both of `scripts/ci-cache-prune`'s rules leave
   over: the 30 GiB budget less the rest of the runner root and room for the
   lane target's full 21 GiB, and free disk less the pruner's floor and the
   job's own 25 GiB. A CI Fleet cache disk large enough for two full lane
   targets, the Cargo home and the cache sets the cache's room aside instead:
   the job prunes the oldest lane targets only as far as the cache needs to
   reach 10 GiB, and logs the grant and the disk size. The pruner removes the
   cache after the lane targets. Workspace checks
   publish adoptable receipts and keep the wrapper-free policy of the lanes
   whose checks refuse `RUSTC_WRAPPER`. Job logs show the cache mode and
   compiler hit statistics;
2. lists the archive exactly as the lane's plan step does, and once more with
   the filterset; `devcheck-plan` is the lane's `make_plan` of those crates
   with nothing adopted, narrowed to the matching tests, in one shard, and
   states the archive's size and SHA-256 as the lane's plan does;
3. runs it with `rust_units shard` in the lane shard's harness: the same image,
   pinned nextest, `--profile ci`, on at most three CPUs with two test threads
   (a lane shard runs three), an
   8 MiB stack, D-Bus, the FFmpeg action and frames with checkpoints. The
   job's tokens and the Cargo target directory are withheld from the tests;
4. in workspace scope, `devcheck-receipts` publishes one receipt per crate, named
   `rust-units-<crate>-<key>` like the lane's, with the compile job as
   publisher and evidence (14-day retention). In either scope, the job fails
   if any named test failed or did not run.

## When the lane adopts a check's receipt

`select` finds it by name, like any receipt, and `Authenticator` adopts it only
when the forge's own records show all of these:

- the run is `compile.yml`, dispatched on `main`; the dispatch payload the forge
  recorded names this snapshot commit, names the crate in `units`, selects
  `units_scope: workspace`, and has no command;
- the job named `compile` (by the runner's own first log line) is terminal and
  not cancelled, and its log shows this artifact being uploaded;
- the key recomputed by the lane's code from the snapshot commit equals the
  key the lane looks up;
- the snapshot's **workspace key** equals the head's. It covers every
  workspace member's inputs, because the check built the whole workspace (every
  member's build scripts and proc macros ran) and ran all the named crates'
  tests in the job that wrote the evidence. So only a check of the workspace
  being merged counts; a later change to any crate's inputs runs the tests
  again, while documentation and other exempt changes do not;
- `compile.yml` as it ran (at the run's commit on `main`) is byte-identical to
  the snapshot's copy, which the key covers;
- each adopted pass is in a complete JUnit frame in that job's log. A
  checkpoint after the last frame is not enough here.

Anything else leaves the tests due, and the reason is printed in the select
log. An adopted pass prints as `adopted N passes from development check
(compile) run R at <snapshot>`.

## Why a pull request cannot forge one, and what is still trusted

Everything the job runs from the snapshot is in the workspace key, which must
equal the head's: the crates, the manifests and lockfile, and the harness.
The harness includes `compile.yml`, the FFmpeg, native-deps and Cargo cache
actions, the scripts the cache action and the build run
(`scripts/ci-cargo-jobs`, `ci-require-disk`, `ci-runner-cache-audit`,
`ci-cache-prune`, `ci-cargo-cache-prepare`, `ci-cargo-cache-refresh`), and
the Python the tools import (`validation/__init__.py`, `runner.py`,
`rust_units.py`). A snapshot that prints a forged frame therefore forges only
for a head that merges the forging code. A command request cannot pose as a
check, because its recorded dispatch has a command. A branch's own
`compile.yml` cannot either, because the run must be a dispatch of `main`.

Still in the trust base, as for the lane's own receipts:

- **The persistent target directory.** It lives on the compile slot's cache
  disk, which other jobs can write. A job
  that plants a stale-fingerprinted artifact there can change what a later
  check runs. The lane's compile-pool archive build has the same exposure.
  Fresh crate sources narrow it. A cache seeded only by `main` and read-only to
  evidence jobs would close it for both. Cold builds would also close it, at
  about three times the cost of a check. That choice is the owner's, and is
  recorded as an ask on E-5F914D7C8C.
- **The job's runtime token.** Code in the job can read it, as in a lane
  shard. It is scoped to the run, and adoption reads only that run's records.
- **Across heads, the lane is weaker than a check.** A lane receipt is keyed
  on its crate alone. Code outside that closure ran in the same run: another
  member's build script in the archive job, or another crate's tests in a
  shard. A check requires the whole workspace to match. Every receipt now
  records its workspace key, so the lane can adopt the same rule.

## Limits

- The lane needs the snapshot commit to recompute its key. `ci-fleet compile
  prune` deletes snapshot refs after three days; a later lane runs the tests.
- Main changing `compile.yml` or any other harness file between the check and
  the lane re-keys everything; the lane then runs the tests. So does merging
  main into the branch after the check when main changed any crate.
- The check's VM has 20 GiB; a lane shard has 3 GiB. Resource-dependent
  outcomes can differ, as between the lane's general runners.
- Doctests are not run by either.

## Proof

2026-12-10, on main `9c777139d` (#2379) and ci-fleet `488fcac6` (#220). The
branch `claude/proof-devcheck-adoption` added one comment line to
`crates/plurx-tray/src/lib.rs` (head `81f3576f0`).

1. `ci-fleet compile submit --units plurx-tray` ran compile run 13844 on its
   snapshot `65af17073`: 44 passed, 2 skipped, `complete=true`, receipt
   `rust-units-plurx-tray-a3e1c2ea…`, the same key as the branch head.
2. `rust-units.yml` dispatched on the head (run 13857). Its select step:
   `plurx-tray: adopted 44 passes from development check (compile) run 13844
   at 65af170730ba` and `every test already passed under key
   a3e1c2ea7b1fcfaa; not run`. The planned crates were `plurx-compat-plex`,
   `plurx-core`, `plurx-support` and `plurxd`, without `plurx-tray`.
3. A one-byte change to the same line (head `843a92a05`, run 13858) gave
   `plurx-tray` the key `272709bf876cd229`. Nothing was adopted and
   `plurx-tray` was planned with the other four.

Both runs were cancelled once select had finished, to save the shards: the
plan is the claim under test. The tray change also re-keys `plurx-core` (whose
tests read every crate's sources) and so `plurxd`; no crate change avoids that.
