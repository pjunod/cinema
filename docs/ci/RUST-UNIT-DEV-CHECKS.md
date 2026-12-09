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
ci-fleet compile submit --units plurxd --units-filter 'test(/fel_requalification/)' --wait
```

`--units` names unit crates. `--units-filter` takes a nextest filterset and
runs only the tests of those crates it matches. Without it the check runs each
crate's whole listing, as the lane would, and a lane with the same key then
skips the crate outright. Snapshot the tree you will push: the receipt binds to
that tree's content, not to a branch or a commit. A check runs no command and
keeps no artifacts; use `--command` for anything else.

## What the check runs

The same `compile` job (same runner label, container, 90-minute limit and
job name, so the ci-fleet background policy and its catalog profile are
unchanged) takes the `units` branch instead of running a command:

1. builds `cargo nextest archive --workspace --exclude plurx-cluster-check` of
   the named crates' test binaries, so feature unification is the lane's;
2. lists the archive exactly as the lane's plan step does, and once more with
   the filterset; `devcheck-plan` is the lane's `make_plan` of those crates
   with nothing adopted, narrowed to the matching tests, in one shard;
3. runs it with `rust_units shard` in the lane shard's harness: the same image,
   pinned nextest, `--profile ci`, two test threads on at most three CPUs, an
   8 MiB stack, D-Bus, the FFmpeg action and frames with checkpoints. The
   job's tokens and the Cargo target directory are withheld from the tests;
4. `devcheck-receipts` writes one receipt per crate, named
   `rust-units-<crate>-<key>` like the lane's, with the compile job as
   publisher and evidence, and uploads them (14-day retention). The job then
   fails if any named test failed or did not run. Its passes stay published.

## When the lane adopts a check's receipt

`select` finds it by name, like any receipt, and `Authenticator` adopts it only
when the forge's own records show all of these:

- the run is `compile.yml`, dispatched on `main`; the dispatch payload the forge
  recorded names this snapshot commit, names the crate in `units`, and has no
  command;
- the job named `compile` (by the runner's own first log line) is terminal and
  not cancelled, and its log shows this artifact being uploaded;
- the key recomputed by the lane's code from the snapshot commit equals the
  key the lane looks up;
- `compile.yml` as it ran (at the run's commit on `main`) is byte-identical to
  the snapshot's copy, which the key covers;
- each adopted pass is in a complete JUnit frame in that job's log. A
  checkpoint after the last frame is not enough here.

Anything else leaves the tests due, and the reason is printed in the select
log. An adopted pass prints as `adopted N passes from development check
(compile) run R at <snapshot>`.

## Why a pull request cannot forge one

Everything the job runs from the snapshot before and during the tests is an
input of every crate's key: the test code, `rust_units.py`, the FFmpeg and
native-deps actions, and, since this change, `compile.yml`, the Cargo cache
action and the scripts it runs (`scripts/ci-cargo-jobs`, `ci-require-disk`,
`ci-runner-cache-audit`, `ci-cache-prune`, `ci-cargo-cache-prepare`). A snapshot
that prints a forged frame can only claim passes under a key that contains the
forging code, so it matches only a head that merges that code. The archive job
ran the same cache action and scripts without them being key inputs; that gap
is closed for the lane too.

A command request cannot pose as a check: its recorded dispatch has a command,
and the authenticator refuses it. A branch's own `compile.yml` cannot either:
the run must be a dispatch of `main`.

The trust base is otherwise the lane's: the forge, main's reviewed
`compile.yml`, the pinned image, and the persistent Cargo cache, which a build
script can write in the compile job as it can in the lane's archive job.

## Limits

- The lane needs the snapshot commit to recompute its key. `ci-fleet compile
  prune` deletes snapshot refs after three days; a later lane runs the tests.
- Main changing `compile.yml` or any other harness file between the check and
  the lane re-keys everything; the lane then runs the tests.
- The check's VM has 20 GiB; a lane shard has 7 GiB. Resource-dependent
  outcomes can differ, as between the lane's general runners.
- Doctests are not run by either.

## Proof

Pending: a pull request whose head had targeted tests pass on the compile
service shows them adopted in its lane; a one-byte input change runs them.
