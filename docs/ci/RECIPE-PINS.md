# Recipe pins: review one recipe without touching its neighbours

**Status:** built · **Updated:** 2026-12-22 · **Owner:** Claude session, effort E-01D24A31FB

Companion to [native receipts](NATIVE-CI-RECEIPTS.md),
[Python unit receipts](PYTHON-UNIT-PR-RECEIPTS.md) and the
[Rust unit fan-out](RUST-UNIT-FANOUT.md).

A receipt may stand in for a test run only under a recipe somebody reviewed.
`validation/recipe_pins.py` splits the Makefile and three workflows into
slices. Each protected slice has its own file,
`validation/recipe-pins/<file>/<slice>.sha256`, holding one SHA-256.

## When the pin test fails

`tests/validation/test_recipe_pins.py` names each pin that does not match.

1. Read your change to that recipe. Ask whether a pass recorded by the new
   recipe still means what the receipt code assumes: the same inputs, commands,
   toolchain, image, limits and evidence.
2. Record it by name:
   `python3 -m validation.recipe_pins --write ci.yml/check`
3. Say in the commit message what changed and why it is sound. There is no
   comment log to extend; `git log` on the pin file is the review history.

Without `--write` the command only lists the pins that do not match.

## What needs a pin

| File | Pinned | Free |
|---|---|---|
| `Makefile` | `apple-build`, `apple-tv-navigation-test`, the three `desktop-macos-*` rules, `web-unit-check`, every rule they depend on, and `_frame` | other plain rules, comments, help text, and plain `@node [--test] tests/{web,playback}/*.test.js` lines in `web-unit-check` |
| `ci.yml` | `_head`, `scope`, `preflight`, `check`, `apple`, `pr_gate` | jobs in `INDEPENDENT_JOBS` |
| `main-fast-lane.yml` | `_head`, `paperwork`, `scope`, `structure`, `preflight`, `rust_units`, `promotion_gate` | jobs in `INDEPENDENT_JOBS` |
| `rust-units.yml` | `_head` and every job | none |
| `rust_units.py`, `evidence.py`, `rust-unit-inputs.toml`, `nextest.toml`, `rust-toolchain.toml` | the whole file, `_file` | nothing |

`_frame` holds every Makefile line that is not a plain rule: assignments,
conditionals, exports, special targets and target-specific variables. Any of
them can change how a protected rule runs. `_head` is everything above `jobs:`.

A new workflow job is refused until it is added to `PINNED_JOBS` or
`INDEPENDENT_JOBS`. It is independent only if no receipt relies on its result,
its outputs or its artifacts.

## Why the split is safe

- **A pin never carries a pass across a change.** The Makefile, the harness
  files and the projected main lane must also be byte-identical between the
  run that passed and the candidate. The pin adds that a person reviewed them.
- **The split subtracts.** A line is left out of every hash only when it has a
  known inert form. Anything else is hashed or refused, so an unusual construct
  costs a review and does not slip past one.
- **`COVERAGE_WORKFLOW_BASES` is closed.** Its whole-file hashes serve commits
  made before these pins. Do not add to it.

Two limits. Two changes to *different* pinned jobs merge without a joint
review, as the whole-file table already accepted case by case. And a Node test
that starts to read a path the web receipt leaves out is caught only by a name
check in the pin tests.

## Why it exists

Whole-file hashes changed on every edit, on the same line, under one growing
comment log. Of 227 merges of `main` into branches that landed 2026-12-08 to
2026-12-22, 100 conflicted, 27 of them on these pins and 18 on nothing else.
Each such merge made a new head and another full lane. Giving each whole-file
hash its own file would not have helped: the merged file has a third hash that
neither side reviewed.
