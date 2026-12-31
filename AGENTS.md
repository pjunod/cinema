# Contributor workflow

The Forgejo repository is private because trusted self-hosted runners execute
its workflows from `.forgejo/workflows`. The public mirror reads `.github/workflows`
for GitHub releases and public media runtime publication. GitHub branch protection
is unavailable on the current account plan, so every contributor and coding agent
must enforce the merge convention below.

## Working efficiently — read this first

The tree is over a million lines and the docs run to 19 MB, so how you look
decides what a session costs. Every agent working here, Claude or GPT:

- **Navigate with Ripwire first.** `scripts/ripwire find '<words>'` returns
  about a dozen candidate signatures with paths and lines (~4 KB);
  `scripts/ripwire body '<file>:<symbol>'` prints one function;
  `callers` / `impact` show who depends on it; `pr-context --base origin/main`
  maps a diff for review (it refuses a dirty tree — commit or stash first).
  Its first stderr line is a JSON receipt; refusals also arrive on stderr with
  a nonzero exit, so don't discard stderr wholesale.
  `make hooks` installs it (`scripts/ripwire setup` does it alone). Its graph
  is heuristic — an empty answer does not prove absence — so confirm in
  source before you conclude. [docs/ci/RIPWIRE.md](docs/ci/RIPWIRE.md).
- **Then search, then outline, then read.** `rg -l <pattern>`, then
  `rg -n -m 5 --max-columns 200 <pattern> <file>`; the root `.ignore` keeps
  evidence, archives, vendored and minified files out (`--no-ignore-dot` to
  include them). `scripts/outline <file>` (or `--top`) lists declarations with
  line numbers; read only the range you need. Several source files exceed
  10,000 lines — never read one whole.
- **Docs: read the head, not the body.** A plan or status document's opening
  section says where it stands; read past it only for the part you need.
- **Keep command output small.** `git diff --stat` before `git diff`,
  `git log --oneline -n 20`, `| head -c 4000` on anything unfamiliar, and
  `scripts/quiet <command>` for builds, test suites, ansible and gradle — it
  keeps the full log under `target/quiet/` and prints only failures and the tail.
  For a red CI run, `scripts/ci-failures [<sha> | --pr N]` prints just the
  failing jobs' failure lines instead of whole job logs; `--wait SECONDS`
  waits quietly for running jobs and prints only the final state.
- **Append without reading.** The project backlog carries an
  `<!-- … insert … -->` anchor line; add new entries just below it with an
  edit instead of reading the whole file first. Status goes in your effort's
  own `docs/status/<YYYY-MM-DD>-<slug>.md`; `docs/status/STATUS.md` is
  generated from those files ([docs/status/README.md](docs/status/README.md)).
- **A formal mapping review is a new file**,
  `formal/<package>/reviews/<YYYY-MM-DD>-<slug>.md`, never a field in
  `mapping.json` or a section on a shared page
  ([formal/README.md](formal/README.md#how-to-record-a-review)).
- **Never edit `CHANGELOG.md`.** A pull request into `main` carries its entries
  in its description, one `Changelog: <Section> — <entry>` line each (or
  `Changelog: none`); paperwork refuses a description without the field and a
  change to `CHANGELOG.md` outside a release cut. The description becomes the
  landing commit's message and `scripts/release-cut` collects the entries from
  there (`scripts/release-cut --preview` shows what is pending);
  `validation/changelog_field.py` is the reference.
- **Delegate exploration** that spans many files to a sub-agent that returns a
  conclusion, and start a fresh session per pull request rather than carrying
  one long context through several. Claude sessions run exploration and
  mechanical sub-agents on Sonnet or Haiku and keep Opus or Fable for design
  and adversarial review.
- **Review the diff, not the repo.** An adversarial review gets the diff, the
  touched files' outlines and the relevant plan's head.

## Landing on main: the requested lane

Read [docs/ci/REQUESTED-LANE.md](docs/ci/REQUESTED-LANE.md) before you merge
anything into `main`. Push freely: every push to a ready PR runs only the
cheap gate (paperwork, scope, the fast Rust fmt/Clippy gate, web syntax and
types, the Android compile). When the head is ready, ask for the full lane
once: `ci-fleet lane request --pr N --head SHA` (or add the label `lane`),
then `ci-fleet lane wait`. That one run carries the heavy jobs and the
`Main promotion gate`. To rerun the same head, request again (ci-fleet removes
and re-adds the label; receipts make it incremental). Never add or remove
labels in a loop: each label change is a run, and any label change while
`lane` is present restarts the requested run. ci-fleet may run several
requested heads together as one `lane-batch/` pull request; a member's verdict
then arrives as a `Main promotion gate (batch)` status that `scripts/land`
verifies (REQUESTED-LANE.md, "Batches"). Nothing changes for a session.

**Test once, then land the tested head.** The `Main promotion gate`
qualifies the reviewed PR head. That head lands as it is: `scripts/land`
merges it into whatever `main` is at landing time and checks the merge for
conflicts. A moved `main` is never, on its own, a reason to merge `main` into
the PR or to request the lane again. Merge `main` into a PR only in these
cases:

- `scripts/land` reports a conflict. Merge `main` once, resolve the conflict,
  push, and request the lane once on the new head. Receipts adopt the unit
  passes (Rust, Python, Node) whose inputs the resolution left unchanged; the
  cheap jobs run again (docs/ci/CI-THROUGHPUT.md).
- Reading what `main` changed shows that it interacts with this PR. Examples:
  `main` renamed or removed something the PR uses, or changed what the PR's
  tests assert. `scripts/land` prints how far `main` is past the head's base.
  Look at those commits against the PR's scope. That look is the review of
  the merge result. It costs no run, and only a real interaction calls for a
  merge and one lane.
- The head is red because of a defect already fixed on `main`, or it needs a
  CI change that has landed there. The lane runs the workflow and
  `validation/` from the PR's own tree, so a CI change reaches a PR only
  through a merge.
- You are using `scripts/land --source-gate-run`. That exact-tree proof binds
  the `main` it ran against and requires it in the head, so a moved `main`
  voids it. An effort's `ci.yml` qualification (`scripts/land
  --qualification-run`, and `publish-qualified-main` after it) does not: it
  binds the head and the base it was dispatched with, and lands on any later
  `main` that contains that base through a conflict-free merge
  ([DEVELOPMENT_PIPELINE.md §5](docs/DEVELOPMENT_PIPELINE.md#5-qualify-once--freeze-sync-fan-out-record)).

Integrate when you land, not while the PR waits on something else (a
review, a benchmark, a host). Each early merge costs another lane. Merging
`main` into a green PR also copies any breakage on `main` into it: #2194
reached #2192 and #2195 that way. If your landing turns `main` red, fix or
revert it before anything else. Other sessions merge the fix only when their
own head is red from it.

A solo gate builds the PR head alone, and `scripts/land` checks the merge
only for conflicts and its `Regression-Test:` lines. A semantic break with no
textual conflict can therefore land: one PR renames a function while another
adds a call to it. That is the accepted cost of testing once. It happened
once in the 79 landings of 2026-12-01..06 (#2194). The review above and the
red-main rule keep it small. Testing the merge result itself belongs to the
landing path, not to sessions. That is ci-fleet's batch lane: when it batches
a request, the one run builds the head merged with the `main` the batch
started from (REQUESTED-LANE.md, "Batches"). Batching is conditional, and a
solo pass has no merge-result coverage.

A merge goes through `scripts/land <pr> --head <sha>`, never the raw merge
API. `<sha>` is the full 40-character head you reviewed. The script refuses a
draft, a moved head, a head with no green `Main promotion gate`
(`--accept-untested '<reason>'` only when the owner ordered a direct merge;
the reason is recorded in the landing commit), an `effort/` or
`integration/*-into-main` head that does not name, with
`--qualification-run <run>`, the `ci.yml` run whose
`effort-qualification-<pr>` receipt binds that head and a base the current `main` contains
(`--accept-untested` is again the owner's only override, recorded the same
way), a `Regression-Test:` line
that does not resolve in the merge's tree, and a landing commit whose
corrective history (anchor rows, mappings, landing lines) has an error the
`main` it lands on does not; it merges with the description as
the landing message and reads the landing commit back. It exits 0 when
landed, 1 when refused or conflicting and 2 on a usage or forge error
(nothing merged in either case), and exits 3 when the merge happened but the
landing commit is wrong and needs an errata row.
`.forgejo/workflows/landing-check.yml` fails on `main` for a landing made any
other way that lost its lines, and for any corrective-history error on `main`
at all, naming what that push brought.

The one exception is the fold's own `chore(fold):` pull request
(`.forgejo/workflows/fold.yml`). It only moves what is already on `main`:
client-fix rows from their folder into the ledger, and the `docs/status/`
entries into `docs/status/STATUS.md`. So it lands on the one check that matters for it, `scripts/fold`'s
`verify` (only folded pages change and only absorbed fragments go; no row is
lost or altered; a second fold changes nothing). The job merges at the head it
verified, without the requested lane. Paperwork runs the same check on any
`chore(fold):` pull request, so a hand fold is held to it too.

## Before you push: paperwork

`make paperwork` (`scripts/paperwork`) checks, in about ten seconds, the
bookkeeping rules CI enforces — doc index rows, mobile marketing versions,
infra names, `docs/API.md` routes, status-page shape, the
`Regression-Test:` lines a `fix(`/`perf(` commit needs in the pull request
description, and the corrective history of the merge with `main` (only
errors `main` does not already have fail it) — and prints the fix under each
failure. `make hooks` runs it on
every push. Forgejo runs it as the first job of every pull request, drafts
included, and nothing else starts until it passes, so skipping it only costs
you the wait. [docs/ci/PAPERWORK.md](docs/ci/PAPERWORK.md) lists the rules. Never bump a
mobile build number: both apps derive it at build time from `scripts/build-number`.

`make paperwork-fix` applies the ones with a single right answer — host names
in Markdown, missing index rows — and the lane does the
same on its own: it pushes a `chore(paperwork)` commit to your branch instead
of failing, so `git pull --rebase` before your next push. A new push cancels
the PR's in-flight lane run, a requested one included; successes from earlier finished runs are still reused.
[docs/ci/CI-THROUGHPUT.md](docs/ci/CI-THROUGHPUT.md) says what to run before
pushing and what reruns.

A start-path change — anything under `crates/plurxd/src/http/hls/`,
`transcode/`, `vod/`, `playstart.rs`, or the client players — cites in its
pull request a before reading from `/metrics` and names the after reading it
expects, so the next reader can compare the fleet against the claim. The
reading by path is `scripts/start-matrix` (`--save` before, `--compare` after):
it shows every engine, media kind and client at once, so a change that speeds
one path up cannot slow another unseen; `--check` exits 1 if one got worse
([path map](docs/streaming/STREAMING-PATH-MAP.md)).

For a shared-start path change, include the base and candidate real-title
qualifier receipts in the pull request, including every affected playback
position. The [qualifier guide](docs/playback-control/SHARED-START-QUALIFICATION.md)
names the paths, coverage and outcomes that block a landing.

## Where the documents are

[docs/README.md](docs/README.md) is a short router: the reference documents
that describe plurx as it is today, and one row per subject folder. Each
folder keeps its own index, `docs/<area>/README.md` (`playback-control/`,
`streaming/`, `server/`, `cluster/`, `clients/`, `performance/`, `ci/`,
`features/`, `reviews/`, `archive/`), saying what question each document
answers and whether it is live, open, built, or done. Read the router, then
only the folder index for the area you are working in — never list `docs/`.

A document you add or move belongs in the subject folder for its work and
needs a row on that folder's index **in the same commit**;
`tests/operations/test_docs_index.py` fails the build otherwise, and the same
test refuses any reference in the repo to a `docs/` path that does not exist.

Substantial proposals and unfinished projects also need a row in
[the project backlog](docs/features/PROJECT-BACKLOG.md). Update that row with
the canonical project ledger when work is claimed, built, qualified, deferred
or superseded; distinguish missing implementation from missing acceptance.

## Where the web app is

`crates/plurxd/src/web/index.html` is a 97-line shell of markup and tags. The
app itself is the seventy-three files
[docs/clients/WEB-SHELL-LAYOUT.md](docs/clients/WEB-SHELL-LAYOUT.md) maps —
open that before grepping the shell for a function that is not in it. Adding a
file means the file, a row in `WEB_ASSETS`, a tag in the shell and a row in
that table, all in one commit; three tests fail otherwise. They are plain
scripts in one global scope, so served order is load order, and `export` /
`import` / `module.exports` do not belong in any of them.

## The public mirror names no real infrastructure

The repository is pushed to a public mirror, so hosts, LAN addresses, home
directories and SSH users are written with neutral names: `media1`,
`lab1`–`lab6`, `maca`/`macb`, `nas`, `jump1`, `10.42.x.y`, `forge.lan:3000`,
`~` and `operator@`. `scripts/scrub-infra-names` holds the mapping and its context
rules; `--write` rewrites the tree, `--check` lists what is left, and
`tests/operations/test_infra_names.py` runs the check in
`make operations-check`. A literal that truly must stay goes in
`scripts/scrub-infra-names.allow.toml` with its reason. Tools that need the
real lab take it from a git-ignored `scripts/*.fleet.json` (or a path given
on the command line) shaped like the committed `*.fleet.example.json`.

## Optional features and the Developer tab

There are no feature gates. An optional or unfinished feature gets an
explicit switch in Settings → Developer **only where manual enable/disable
has a meaningful purpose** (Paul clarified 2026-09-30). Advisory readiness
never disables the switch, rejects its Save, or overrides the saved choice.
Internal correctness fixes and automatic infrastructure do not acquire
gratuitous toggles merely because implementation or acceptance is unfinished;
their Developer entries can explain read-only facts and remaining evidence.
Developer holds only features still being built (Paul, 2026-11-18). An
unrun acceptance or qualification protocol does not keep a working feature
there. Each Developer card is the feature's name, one line, and its switch;
readiness or other detail sits in a collapsed Details disclosure, and no
card carries graduation prose. When a feature works it leaves Developer — to
its proper settings section if a permanent on/off makes sense, otherwise the
toggle is removed and the feature is simply on.
The rule and the current audit are in
[SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md](docs/features/SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md#developer-lifecycle--every-card-graduates).

## Mobile publishing and signing

Before diagnosing a missing signing identity or asking the owner for a key,
read [the publishing recovery runbook](docs/PUBLISHING.md#recover-mobile-signing)
and the previous setup receipts. Verify the actual signing controller from
fresh fleet data; the current agent's Mac may be a different machine. Reuse
and repair the existing account/runner configuration. Record the verified
repair and private controller details in the durable external-drive handoff
before declaring the task complete; keep secrets and real addresses out of
this mirrored repository.

## Rust compile loop — do not use CI as a compiler

At the start of any session that may change Rust, establish a working compiler
loop before editing. A branch pushed to discover whether it builds costs
fifteen to forty minutes and reports one error; checked locally it reports all
of them at once. If the clone and `cargo` are on different machines — the usual
shape for an agent here — use the source-only loop in
[docs/ci/AGENT-COMPILE-LOOP.md](docs/ci/AGENT-COMPILE-LOOP.md) and
[DEVELOPMENT_PIPELINE.md §4](docs/DEVELOPMENT_PIPELINE.md#4-compile-before-ci-send-source-to-the-compiler-never-credentials).
Apply the test-reuse rule above when following either guide.

- Archive committed source with `git archive`; transfer neither `.git` nor a
  repository credential to the toolchain host.
- Keep its `target/` warm and run check, clippy `-D warnings`, rustfmt and the
  focused tests the change needs before pushing.
- If porting the patch changes code or inputs covered by a check, archive the
  updated branch and run the affected checks. Reuse applicable passing results.
- On a leased VM (`ci-fleet compile submit`), run unit tests with
  `--units 'CRATE ...'`, never `--command`. Only a `--units` check has
  cargo-nextest and the lane's harness; a `--command` job has neither. Both
  scopes build the lane's `plurxd/cluster` features; use `--units-scope
  workspace` when the lane should adopt the passes. Use `--command` for builds and clippy
  ([docs/ci/RUST-UNIT-DEV-CHECKS.md](docs/ci/RUST-UNIT-DEV-CHECKS.md)).
- Verify `rustc --version` (pinned 1.97.1) rather than trusting the default
  `cargo`. Remove stale source extractions when disk gets tight.
- **Never build uncapped on a Raft voter.** Use a learner or lab host; on a
  voter, a build container goes through `scripts/voter-build` (8 GiB, no
  swap, four CPUs, `-j4`). An uncapped build on a voter cost the cluster its
  leader on 2026-11-01
  ([docs/cluster/PLAYBACK-QUORUM-GAPS-RCA.md](docs/cluster/PLAYBACK-QUORUM-GAPS-RCA.md));
  `scripts/voter-isolation-check` shows whether a voter is isolated.

## Cluster questions go through `state.cluster`

Feature code asks the cluster through the facade in
`crates/plurxd-cluster/src/cluster.rs` — may this node serve, what is its role, which
peers can help — not through `state.membership`, `state.replication`,
`state.serving`, a cloned `MembershipManager`, raw Raft metrics, `hiqlite::`
or a new `PeerTransport::new`. `cluster_census` pins each production file's
remaining reach-arounds by class and fails a new one; a change that removes
one lowers its pin and `CEILING` in the same commit, and
`tests/operations/test_cluster_facade_ratchet.py` refuses a `CEILING` above
the merge base's. The plan and the slice order are in
[CLUSTER-FACADE-BUILD.md](docs/cluster/CLUSTER-FACADE-BUILD.md).

## Large efforts

- Integrate a multi-task project on one temporary `effort/<project>` branch.
- Base each reviewable task branch on the current effort and open its pull
  request back into that effort.
- Dispatch `Effort development gate` by hand before merging a task into the
  effort, and do not merge on a red run. `.forgejo/workflows/effort-ci.yml`
  runs only on `workflow_dispatch`: nothing fires it on a task pull request,
  so it gates a merge only when someone runs it first. It proves policy,
  formatting, static web contracts, and affected Rust/Apple/Android
  compilation; it does not run the Rust, Apple or Android unit suites and
  does not make the branch releasable.
- Run the smallest focused regression for changed behavior locally and record
  that command in the task pull request. The effort workflow deliberately
  defers the full suites.
- **If the change alters behavior a user could observe, its subject is `fix(`
  or `perf(`.** The corrective-history audit narrows to those two prefixes past
  its boundary commit, so a behavior fix labelled `chore(` or `refactor(` is
  not audited at all and its regression is not recorded anywhere. That is an
  accepted escape and this rule is what answers it; see
  [VALIDATION.md](docs/VALIDATION.md) "The boundary, and what replaces a
  fragment past it".
- Name the regression in the pull request description, one per line:
  `Regression-Test: <path>::<test name>`. The fast lane checks it against the
  tree the merge will produce. Whoever merges puts the same lines in the
  landing commit's message — `python3 -m validation.regression_field
  --body-file <description> --landing-lines` prints them — because once
  `validation/merge-errata.toml` sets its boundary, `make history-check`
  reads them from the landing commit. A corrective landing without them
  fails `main`'s landing check on every push until an errata row records it,
  and never fails another pull request
  ([docs/ci/CI-THROUGHPUT.md](docs/ci/CI-THROUGHPUT.md) §2a).
  `.forgejo/default_merge_message/MERGE_TEMPLATE.md` prefills Forgejo's web
  merge form with the description, so a web merge left as prefilled carries
  them. The API does not: `POST …/pulls/<N>/merge` without
  `MergeMessageField` lands the title line alone (Forgejo drops the
  template's body on that path), so an API merge must pass the lines in
  `MergeMessageField`.

- A focused `plurx-core` regression that covers replicated storage must use
  `make unit-core` or pass `--features hiqlite-store`. Bare
  `cargo test -p plurx-core --lib` is not evidence for `store/hiqlite*` code.
- Commit normally on every branch. The tracked hook runs only catalog lint,
  Rust formatting and Clippy, and embedded JavaScript syntax; it does not run
  tests or compile-only effort evidence. Run the smallest focused regression
  and the affected compile checks before pushing.
- When the effort is complete, freeze task merges, merge current `main` into
  the effort, and open `effort/<project>` into `main`.
- Merge only after `Main promotion gate` passes on the reviewed PR head and
  the qualification receipt exists. The receipt binds the head and the
  `main` it was dispatched against. A `main` that moved past that base during
  or after the run does not void it: the head lands on the later `main`
  through a conflict-free merge, under the test-once rule every pull request
  lands under (DEVELOPMENT_PIPELINE.md §5). Until 2026-12-20 a moved `main`
  voided it, and every landing during the 2.5-hour run started it over.
  `scripts/land <pr> --head <sha>
  --qualification-run <ci.yml run>` enforces both and refuses an effort head
  without the receipt; a green requested lane alone is not "ready to land".
- Clear every non-CI blocker (reviews, owner sign-off, device QA) before the
  promotion takes the requested lane. The lane and the qualification belong
  together at the end: request the lane and dispatch the qualification on the
  same frozen head, then land at once. A lane spent while the PR still waits
  on people goes stale with the head it tested. The test-once rule in
  "Landing on main"
  governs everything else. A moved effort head is a new head and needs its own
  gate.

**The one bounded exception.** A multi-task project may branch each task from
`main` and merge it there instead, when its implementation plan says so *and*
names the file ownership per task, because an effort branch buys serialised
integration and there is nothing to serialise when no two tasks can touch the
same file. Everything else in this section still applies to such a project —
focused regression per task, the tracked hook, the gate — and the plan carries
the ownership table that makes the exception safe. The playback surface
contract ran this way through eleven task pull requests
([§8 and §9 of its plan](docs/clients/PLAYBACK-SURFACE-CONTRACT-IMPLEMENTATION.md));
ruled 2026-09-13, and recorded here rather than left as two documents that
disagree.

Ordinary independent changes may continue to target `main` and use its
affected-surface validation. The complete commands and rationale live in
[docs/DEVELOPMENT_PIPELINE.md](docs/DEVELOPMENT_PIPELINE.md).
