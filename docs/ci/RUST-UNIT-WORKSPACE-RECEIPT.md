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
