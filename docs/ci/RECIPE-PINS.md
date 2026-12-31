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

If the message is a refusal rather than a mismatch, no `--write` clears it. The
Makefile splitter accepts plain lower-case rules and simple global lines. A
pattern rule, a file-path target or a prerequisite from a variable needs a
reviewed change to `validation/recipe_pins.py` first, or a plainer rule.

Without `--write` the command only lists the pins that do not match.

### A `ci.yml` pin says one thing more

The Rust continuation reads a fixed baseline commit in place of a `ci.yml` whose
pins all say `stands-for <commit>`. That line claims the recipe still does what
the baseline does. Without it, the Rust continuation reuses no earlier pass.

It does not carry a pass across an edit to `ci.yml`. The nextest and Python
*continuations* refuse a run whose `ci.yml` differs from the candidate's,
whichever job changed, so the first `ci.yml` qualification after an edit runs
those tests in full. The main fast lane's own receipts do not read `ci.yml`.

- An earlier pass still proves the same thing: add
  `--stands-for <DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE>` to the command and
  say why in the commit message. A runner, deadline or limit change may qualify
  when the job itself verifies its new limit. This bullet decides, even if
  commands changed: `ci.yml/apple` now checks receipts first, but runs the same
  tests when it adopts nothing, and no Rust pass depends on it.
- The change only moves the CI image: set `CI_IMAGE` and `CURRENT_JOB` in
  `workspace_rust_continuation.py` in the same change and keep `--stands-for`.
  The pin then says the recipe does what the baseline does on that image, and
  the Rust continuation reuses no pass from another one.
- The change alters a command, the environment, a thread count or a
  compiler flag: leave it out. The continuation then refuses old passes until
  someone reviews a new baseline and `CURRENT_JOB` in
  `workspace_rust_continuation.py`.
  `--write` drops the line, and says so, unless you ask for it. The pin tests
  stay red until that new baseline is in the same change.

## What needs a pin

| File | Pinned | Free |
|---|---|---|
| `Makefile` | `apple-build`, `apple-tv-navigation-test`, the three `desktop-macos-*` rules, `web-unit-check`, every rule they depend on, and `_frame` | other plain rules, comments, help text, and plain `@node [--test] tests/{web,playback}/*.test.js` lines in `web-unit-check` |
| `ci.yml` | `_head`, `scope`, `preflight`, `rust_units`, `check`, `apple`, `pr_gate` | jobs with a marker file |
| `main-fast-lane.yml` | `_head`, `paperwork`, `scope`, `structure`, `preflight`, `rust_units`, `promotion_gate`, `family_gate`, `web_compile`, `apple_compile`, `apple_receipts`, `rust_compile`, `rust_gate_reuse` | jobs with a marker file |
| `rust-units.yml` | `_head` and every job | none |
| `rust_units.py`, `evidence.py`, `rust-unit-inputs.toml`, `nextest.toml`, `rust-toolchain.toml` | the whole file, `_file` | nothing |

`_frame` holds every Makefile line that is not a plain rule: assignments,
conditionals, exports, special targets and target-specific variables. Any of
them can change how a protected rule runs. A global line that could give a
protected rule a prerequisite the splitter does not follow, such as an include,
a pattern rule or `$(eval)`, is refused outright. `_head` is everything above
`jobs:`.

### Adding a workflow job

A new job is refused until somebody decides what it is.

- **No receipt relies on its result, outputs or artifacts:** add
  `validation/recipe-pins/<workflow>/<job>.independent` holding the one line
  `independent`. Each job has its own file, so two branches that each add a job
  do not meet. A job's `name:`, if it has one, is plain text, and its artifact
  names are literal.
- **A receipt relies on it:** add it to `PINNED_JOBS` and record its pin.

Adding the job to the `needs` of `pr_gate` or `promotion_gate` changes that
gate, which is itself pinned. Two branches that do so still conflict on the
gate's pin, and the merged gate needs a review.

## Why the split is safe

- **Outside `ci.yml`, a pin never carries a pass across a change.** The
  Makefile, the harness files and the projected main lane must also be
  byte-identical between the run that passed and the candidate. The pin adds
  that a person reviewed them. For `ci.yml` the `stands-for` line admits
  the baseline's reviewed recipe, and only a reviewer adds it.
- **The split subtracts.** A line is left out of every hash only when it has a
  known inert form. Anything else is hashed or refused, so an unusual construct
  costs a review and does not slip past one.
- **`COVERAGE_WORKFLOW_BASES` is closed.** Its whole-file hashes serve commits
  made before these pins. Do not add to it.

Three limits. Two changes to *different* pinned jobs merge without a joint
review, as the whole-file table already accepted case by case. And a Node test
that starts to read a path the web receipt leaves out is caught only by a name
check in the pin tests. The checks on a free job's name and artifacts stop
accidents, not a job that uploads with `curl`; each consumer still
authenticates the run, the job and the artifact it reads.

## Why it exists

Whole-file hashes changed on every edit, on the same line, under one growing
comment log. Of 227 merges of `main` into branches that landed 2026-12-08 to
2026-12-22, 100 conflicted, 27 of them on these pins and 18 on nothing else.
Each such merge made a new head and another full lane. Giving each whole-file
hash its own file would not have helped: the merged file has a third hash that
neither side reviewed.
