# The requested lane — how a pull request lands on `main`

**Status:** built (`.forgejo/workflows/main-fast-lane.yml`, `validation/lane_request.py`; the requesting side is `ci-fleet lane` in [noirr/ci-fleet](http://forge.lan:3000/noirr/ci-fleet)) · **Updated:** 2026-12-06 · **Owner:** Claude session for the batch-lane change

Any agent — Claude, GPT, OpenRouter — or person can follow this page. It
replaces the merge train, which is retired.

## Why

Every push to a ready PR used to start the whole lane. Measured over the
merge-train period, the heavy jobs ran about 4.3 times per PR: 36% of runs
were cancelled by the next push and 44% failed. The requested lane splits the
lane in two: pushes get a cheap gate, and the heavy lane runs once, for the
head you mean to land, when you ask for it.

## How a session lands

1. **Push freely.** Every push to a ready PR (opened, synchronize, reopened,
   ready for review) runs the **cheap gate**: `paperwork`, scope, the fast Rust
   fmt/Clippy gate, web syntax and type checks, and the Android compile. A draft
   runs `paperwork` only. The cheap gate has no `Main promotion gate`.
2. **When the head is ready, request the lane once:**
   `ci-fleet lane request --pr N --head SHA` (or add the label `lane` to the
   PR by hand). That label event starts one **full run** for that head:
   preflight, the worker controller proof, the Rust unit fan-out, the Apple
   compile and native TV journeys, the Node unit suite, every cheap job again,
   and the `Main promotion gate`. The worker controller proof runs only when
   the PR's diff touches one of its inputs
   (`validation/worker_control_scope.py` lists them; a missing base or head
   SHA or an unreadable diff counts as touching them). Scope decides this, so
   an unaffected PR never queues for a heavy-class VM, and the gate
   requires the proof to pass when scope selected it and to be skipped when
   scope did not. A source-gate landing accepts a proof its origin's lane
   skipped for that reason on the origin's authenticated identity alone.
3. **Wait for it:** `ci-fleet lane wait --pr N --head SHA`.
4. **Land it:** `scripts/land <pr> --head <sha>`, never the raw merge API. The
   script requires a green `Main promotion gate` on that exact head; one green
   requested run is the receipt, even if a later cheap or label event on the
   same head posted a newer `skipped` gate. Only a status that Forgejo Actions
   posted itself (`creator` is null) is read, and its success counts only when
   a requested `main-fast-lane.yml` run of this pull request on this head has
   exactly one `Main promotion gate` job and it succeeded. It lands with the description (its
   `Regression-Test:` lines) and `Reviewed-on:` in the landing commit and reads
   the landing commit back. An `effort/` or `integration/*-into-main`
   promotion needs more than the green lane: it lands only with
   `--qualification-run <run>` naming the `ci.yml` qualification whose
   `effort-qualification-<pr>` receipt binds this head and a base the current
   `main` contains ("Effort promotions" below).

**After a failure**, fix it, push, and request again on the new head. To rerun
the same head (a flake, a runner outage), request again on that head: ci-fleet
removes the `lane` label and adds it back. Receipts make the rerun
incremental: Python, web, native and Rust unit passes already recorded for the
same inputs are adopted, not repeated
([PYTHON-UNIT-PR-RECEIPTS.md](PYTHON-UNIT-PR-RECEIPTS.md),
[RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md)).

**Never add or remove labels in a loop.** Each label change is a run.

**When `main` moves, do not merge it or request again.** The green gate
belongs to the head, and the head lands as it is. `scripts/land` merges it
into the current `main`, refuses only a real conflict, and prints how far
`main` is past the head's base. Read those commits against your PR. That is
the review of the merge result, and it costs no run. Merge `main` in, and
then request the lane once on the new head, only in these cases:

- `scripts/land` reports a conflict;
- that reading shows a real interaction (a rename the PR uses, a changed
  assertion);
- the head is red from a defect, or lacks a CI change, that is already on
  `main`;
- you are using the manual source gate below, an exact-tree proof and the
  only path that a moved `main` voids. An effort's `ci.yml` qualification
  keeps its receipt while `main` contains the base it ran against.

Integrate when you land, not while the PR waits: each early merge is another
full lane, and it copies any breakage on `main` into the PR. AGENTS.md
"Landing on main" is the rule. It also names the cost it accepts: a solo
gate never builds the merge with later `main`.

**The fold pull request does not take the lane.** `chore(fold):` pull
requests from `.forgejo/workflows/fold.yml` only move content already on
`main` into its folded pages. They land on `scripts/fold`'s `verify` instead
(AGENTS.md, "Landing on main").

## What the lane does with each event

| Event | Runs |
|---|---|
| push / open / reopen / ready for review | the cheap gate |
| draft, or converted to draft | `paperwork` only |
| label change, PR ready, labels include `lane` | the full run and the promotion gate |
| label change, labels lack `lane` | nothing (every job is skipped, `paperwork` included) |

`validation/lane_request.py` reads the event payload in the scope job and
writes `lane_requested`; every heavy job and the promotion gate require it to
be `true`. Forgejo (17.0.1, Gitea 1.22-compatible) sends every pull request
label change as payload action `label_updated` (`label_cleared` when the last
label goes), matched by `types: [labeled]`, and its payload has no `label`
field — only `pull_request.labels`. The module accepts `labeled` too, for a
GitHub-shaped payload. The receipt modules bind a prior run only when it was a
`pull_request` run of `main-fast-lane.yml` for that PR and head; a label event
is one, so its passes are adoptable like a push's
(`validation/main_preflight_adoption.py` `PR_EVENT_ACTIONS`).

## Batches

ci-fleet may answer several `lane request`s with one run. Its bot account
(`ci-fleet-lane`) builds a branch `lane-batch/b-<id>` from `main` with each
member head merged in (`git merge --no-ff`, so every member head is an
ancestor of the batch head), opens it as a pull request into `main`, and adds
`lane`: the batch is an ordinary requested run, and the receipt modules bind
it like any other pull request's. When that run's `Main promotion gate` is
green, ci-fleet posts on each member head a status
`main fast lane / Main promotion gate (batch)` whose description reads
`ci-fleet batch b-<id>: run <run id> of #<batch pr> at <batch head> green`
(optionally `· with #<n> …` and `· interaction`), then closes the batch pull
request unmerged.

`scripts/land` counts that status only after tracing it
(`validation/landing.py` `verify_batch`): the description parses exactly;
`ci-fleet-lane` posted it; the run is a `pull_request` run of
`main-fast-lane.yml` for the batch pull request on the batch head and
concluded `success`, with exactly one `Main promotion gate` job that
succeeded; the batch pull request is from `lane-batch/b-<id>` into `main` at
the batch head (closed is fine); and `refs/pull/<batch pr>/head`, fetched,
is the batch head and has the member head as an ancestor. A batch status that
fails any check is ignored, neither a pass nor a failure, and land prints one
line saying why. A solo green gate on the head still passes as before.

Sessions do nothing different: `ci-fleet lane request` and `ci-fleet lane
wait` as before, then `scripts/land`. A member's verdict may come from a
batch.

A batch is where a merge result gets tested. Its run builds each member head
merged with the `main` the batch started from, so one run covers both the head
and its integration. It replaces the member's solo run and is never a second
run after a green solo gate, which would be the rerun the test-once rule
forbids. Batching is conditional. ci-fleet runs a request solo when the
controller is off or tripped, when no batch of two forms before its queue
limit, when the request touches one of ci-fleet's `solo_paths` (the lane's
own code), or when it is the last member of a red batch that split
(`cifleet/lane_batch.py` lists every case). A solo pass has no
merge-result coverage, and sessions never merge `main` just to get it.

## Job families

ci-fleet can also combine one scarce job instead of whole runs. The only
family today is Apple: `Apple compile and native TV navigation` holds a Mac
for about an hour. A member is a head whose own requested run is green in
every job but that one, which still waits for a runner. ci-fleet merges
several such heads onto `main` on a `lane-batch/b-<id>` branch, as for a batch,
and labels the pull request `lane-apple`, not `lane`.

On a label event of a ready `lane-batch/` pull request that carries
`lane-apple` and not `lane`, `validation/lane_request.py` writes
`lane_family=apple` and switches every surface off but `apple` and
`desktop_macos`. `Main promotion gate` is then skipped, so the run is never a
promotion pass, and `Lane family gate` gives the verdict. On any other branch
the label does nothing.

When that gate is green, ci-fleet posts on each member head a status
`main fast lane / Apple family (batch)` whose description reads
`ci-fleet apple batch b-<id>: run <run> of #<pr> at <head> green · own run <run>`.
The member's own run is cancelled once the combined Apple job is in line, so its
waiting Apple job does not hold the Mac again.

`scripts/land` accepts that status in place of the head's promotion gate only after
`verify_family` traces both halves. Anything that does not check out is ignored,
and land prints why.

- **The combined run.** Every check of a batch above, with `lane-apple` as the
  request and `Lane family gate` as the job.
- **The combined tree.** From a commit on `main`, each commit merges one head
  and has exactly the tree Git makes of that merge, and one of those heads is
  this one. An ancestor of a combined head is not enough.
- **The head's own run.** It is the requested lane of this pull request on
  this head. `paperwork`, `fast-lane validation scope`, `structural gate`,
  `fast policy and contract preflight` and the Rust units succeeded, every
  other job succeeded or was skipped by its own condition, and the Apple job
  gave no verdict. One that failed or is running is refused.
- **The lane's own code.** Neither the combined tree nor the head changes
  `.forgejo/`, `.github/`, `validation/`, `scripts/land` or
  `scripts/paperwork`. Such a head runs alone.

A copy of `scripts/land` from before this section does not know the status and
refuses the head. Land from a checkout of current `main`. If land cannot trace a
family pass, `ci-fleet lane request --solo` runs the head's own lane again.

The workflow comes from the combined tree, so a head that is older than a change
to the Apple job on `main`, such as a new Xcode, runs `main`'s version there.

A combined Apple pass is not a native receipt for a later head of the member: the
receipt names the batch pull request. A pushed member runs its Apple job again.

## Known costs

- **A push cancels an in-flight requested run.** The concurrency group is one
  run per PR, `cancel-in-progress`. That is correct: the run's head has been
  replaced by a newer push, and its gate would refuse it anyway. (A moved
  `main` cancels nothing and refuses nothing.) Request again on the new
  head.
- **Any other label change while `lane` is present re-triggers the run.**
  Forgejo cannot say which label changed, so adding or removing an unrelated
  label is a label event that still carries `lane`: it cancels the running
  requested run and starts another. Receipts make that rerun incremental, but
  it is still a rerun; leave other labels alone while a requested run is going.
- **Removing `lane` starts nothing.** When other labels remain, the removal is
  a label event in the same concurrency group and cancels an in-flight
  requested run. When `lane` was the only label, Forgejo sends
  `label_cleared`, which matches no trigger and cancels nothing, so
  `ci-fleet lane leave` also cancels the requested run through the API.

## Effort promotions

An `effort/<project>` (or `integration/<project>-into-main`) pull request into
`main` takes the requested lane like any other, and also needs the exact-tree
`ci.yml` qualification ([DEVELOPMENT_PIPELINE.md §5](../DEVELOPMENT_PIPELINE.md)).
A green lane on such a head is therefore not "merge it": `scripts/land`
refuses the head until `--qualification-run <run>` names a successful
first-attempt `ci.yml` promotion dispatch for this pull request and this
head, against a base that both the head and the current `main` contain, whose
`Main promotion gate` job uploaded a matching `effort-qualification-<pr>`
receipt (`validation/effort_qualification_landing.py`). A `main` that moved
past that base does not void it: the head lands on the later `main` through a
conflict-free merge, with no re-merge or new run (since 2026-12-20).

Take the lane last. While the promotion still waits on anything other than
CI (a review, the owner's sign-off, device QA), do not request the lane: a
change made for that review is a new head, and a new head needs the lane
again. When nothing but CI is left, freeze the effort, merge `main`, request
the lane and dispatch the qualification on that one head, and land as soon as
both are green, merging nothing more unless `scripts/land` reports a
conflict.

## Manual source gate

An authenticated `Manual-Source-Gate: <run id>` line in the PR description
(an actual completed `ci / Main promotion gate` for this head,
[RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md)) switches the duplicated jobs and
the request off; `scripts/land --source-gate-run` verifies that run instead
(`validation/manual_source.py`).
