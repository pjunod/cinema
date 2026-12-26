# Rust units: workspace scope and the workspace receipt

**Status:** open

Part of [RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) (its §4b). It describes how `rust-units.yml` runs the whole workspace for `ci.yml` and how that run proves it.

`rust-units.yml` takes two more inputs. Their defaults (`scope: selected`,
`adopt: true`) are the stage described above, unchanged.

- `scope: workspace` makes every unit crate due, whole: no merge-base
  narrowing and no `only` subset. `select` still compares with the
  merge-base and reports which keys changed, as a diagnostic.
- `adopt: false` adopts nothing: no receipt is looked up, and every due test
  must pass in this run.

A workspace-scope run in which no test failed publishes
`rust-units-workspace-<run>`, whose
`receipt.json` records the commit, run, scope and adopt flag. For every unit
crate at the head it also records the key, the test listing (count and
SHA-256), the tests that passed in this run, any failures (none, or the check refuses
it), and the adopted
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
the upload and the receipt's SHA-256, so an artifact replaced later is
refused. The check then reads every shard that ran. The tests their evidence
frames report must be exactly the passes the receipt claims for this run, and
none may have failed or been skipped.

Adopted passes and adopted listings are authenticated again with the same
`Authenticator` that `adopt` uses. They are refused under
`--require-no-adoption`, and also when the receipt says its run did not
adopt. In both cases the publishing job and every shard must also be on their
first attempt, so a failure cannot be rerun away unseen. The cost: when a
runner is lost in the middle of a promotion or an official image run, that run
cannot be repaired by rerunning the job. Dispatch a new one.

A workspace-scope run never uses the AWS fan-out, whatever `RUST_UNITS_FANOUT`
says: its controller accepts a pass from any attempt of a batch, and its log
does not authenticate the machines that ran the tests.

**Promotion, image publishing and landing must pass
`--require-no-adoption`.** An adopted pass is worth what the requested lane
makes of it, and no more: its crate receipt has no logged digest, and its run
may have used the fan-out.

`ci.yml` is not a key input, and any branch can dispatch it. A `ci.yml` run's
evidence therefore counts only when the `ci.yml` it ran is byte-identical to
the head's, the same rule as a development check's `compile.yml`. Its stage
jobs must log `workflow_call`, as the jobs of a called workflow do even when
the caller was dispatched. The jobs of `ci.yml` itself log `workflow_dispatch`.

## What it does not prove

The receipt covers the unit and integration tests nextest runs, and the
declared serial ignored ones, which are the two `make vodencode-restart-check`
runs. It does not cover these, so `ci.yml`'s `Rust unit and SQLite contracts`
job runs them beside the fan-out:

- the workspace doctests;
- `make fmt-check`, `spike-lock-check`, `lint` and
  `test-socket-permission-check`.
