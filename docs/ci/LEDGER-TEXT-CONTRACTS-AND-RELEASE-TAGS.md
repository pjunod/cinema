# Regression ledger, text contracts and release tags — what the process buys, and what it costs

**Status:** open — M1-M4, M6 and M7's buildable half on `main` since 2026-10-04 (#793); M5 refused by its own protocol; the first release tag is open, and whether to tag the last pre-effort commit awaits Paul's ruling (see the 2026-10-04 relevance pass §2.1) · **Executes:** §4.4 / §4.5 / F-hist-8 / F-hist-9 /
F-build-9 / F-build-15 from
[ARCHITECTURE-REVIEW-2026-09-20.md](../reviews/ARCHITECTURE-REVIEW-2026-09-20.md)
· **Written:** 2026-09-20 against `main` @ `0f02b7ea`

**Board:** row on the [work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) — claim there before starting; record model and session id there and in the Execution log below.

Companion to [VALIDATION.md](../VALIDATION.md) (what the points and checks
mean), [RELEASING.md](../RELEASING.md) (the cut procedure this changes),
[OPERATIONS.md](../OPERATIONS.md) (the fleet registry and the `sha-` rollback
tags) and [RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) (the
lane every check here runs in). Read review §4.4, §4.5 and §7.4/§7.7, then
assessment rows `4.4`, `4.5`, `F-hist-8`, `F-hist-9`,
`F-build-ops-codehealth-9` and `F-build-ops-codehealth-15`, then this
document. Board id **P-03**.

Work it in milestone order. M1 measures, M2–M4 replace the per-commit receipt
with a PR-level field **before** anything stops being written, M5 prunes text
contracts one at a time, M6 moves status prose, M7 restarts releases.
**Two decisions in §7 are Paul's** (the retirement authorisation and the
release cadence); this document recommends and does not decide.

The standing instruction: **if a step seems to require deleting a file under
`validation/regressions.d/`, weakening `tests/operations/test_docs_index.py`
or `tests/operations/test_status_pr_claims.py`, or changing what
`main-fast-lane.yml`'s `preflight` job gates, stop and flag it.** This plan
stops the ledger *growing*, keeps every existing receipt, and adds checks to
the lane rather than removing them.

---

**Correction to the review:** five, one of which changes a milestone. Three
more were found while executing it; they follow the five.

1. **`publish_main` cannot fire on any trigger `ci.yml` declares.**
   `ci.yml:6-9` is `push: tags: ["v*"]` plus `workflow_dispatch`, and
   `publish_main`'s condition (`ci.yml:1471-1473`) is `github.event_name ==
   'push' && github.ref == 'refs/heads/main'`. A tag push has
   `refs/tags/v*`; a dispatch is not a push. So the `sha-<12hex>` image that
   [OPERATIONS.md](../OPERATIONS.md) §"The fleet registry" calls the product of
   "every successful Forgejo `main` run" has had **no producer at all** since
   `3cd127e2` (2026-09-10). §4.5's "keep the `sha-` receipts as the deploy
   identity" is therefore not a status quo to preserve — it has to be restored
   first, which is
   [RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) §3.1(b)'s
   `publish_main` widening. M7 depends on it. **2026-09-29 continuation:**
   Paul delegated the remaining trigger choice. P-01 chose option (a), whose
   no-schedule rule still holds, so `publish_main` is instead reachable only
   from an operator's `workflow_dispatch` on `refs/heads/main`. A merge alone
   still builds and publishes nothing. The full CI fan-out must pass before
   that dispatch publishes the `sha-` image. **2026-12-22:** the owner asked for
   the image on every merge; `publish-main-image.yml` builds and smoke-tests it.
   The no-sweep half of the ruling stands, and `ci.yml` is unchanged.
2. **There *is* a server-side release gate; it is the weekly cadence that
   does not exist.** §4.5 says "nothing equivalent exists for the server".
   `make release-check` (`Makefile:1584-1592`) refuses a dirty tree, an
   already-existing `v$(VERSION)` tag, a missing `## [$(VERSION)]` changelog
   section, and then runs `scripts/validate run --profile ci --all --strict`;
   `.forgejo/workflows/release-readiness.yml` runs it. What is missing is the
   schedule: that workflow is `workflow_dispatch:` only, and
   `tests/operations/test_contracts.py:3081` **asserts** `schedule:` is absent
   from it. [RELEASING.md](../RELEASING.md):178 nevertheless calls it "the
   weekly release-readiness workflow". Option (a) in §3.5 is that sentence
   made true, and it changes that assertion in the same PR.
3. **The ledger's measured size differs from §4.4's numbers.** At `0f02b7ea`,
   with a history shallow since 2026-08-18: 3,954 non-merge commits; 1,015
   touching `validation/regressions.d/` of which **724 touch nothing else**;
   856 fragment files, 6,771 lines, **791 of them eight lines or fewer**, 139
   carrying `ignore = true`. §4.4's 1,240 / 502 are a different range. The
   conclusion is unchanged and the commands are in §2.1 so the next reader
   re-measures instead of quoting.
4. **Narrowing the corrective rule is not cost-free.** §4.4 says the
   assessor's `^fix(` rule gives "same conclusion". It gives a much smaller
   audited set: `ISSUE_RE` (`history.py:21-35`) matches **1,483** subjects,
   `^(fix|perf)[(:]` matches **938**, so **558** commits leave the audit —
   including `feat(scan): add bounded identity repair` and
   `ci: restore complete watch integration preflight`. That is the escape the
   assessment warns about, and §3.2 documents it rather than denying it.
5. **`RELEASING.md` still works `0.2.7` through its examples** while
   `Cargo.toml:21` is `0.3.0`. Cosmetic, but it is the procedure someone
   follows at 1 a.m.; M7 fixes it in passing.


**Found while executing (2026-09-24):**

6. **The fast lane does not check out the merge candidate.** §2.3 and §3.1
   say the `pull_request` checkout is the merge candidate. On this Forgejo it
   is the branch head: the preflight of
   [run 2797](http://forge.lan:3000/noirr/plurx/actions/runs/2797) (task
   11298, PR #480) runs `git checkout --progress --force
   refs/remotes/pull/480/head` and lands on `117213a20`, the PR's head. So
   `validation/regression_field.py` builds the candidate itself with
   `git merge-tree --write-tree <base> <head>` and judges the field there,
   falling back to the head (and saying so) only when the merge conflicts.
   This is M2's re-verification, done from a real run's log rather than from
   a run of this branch.
7. **M5's pre-authorised replacement cannot see the invariant it replaces.**
   `/var/lib/apt/lists` is emptied by the Dockerfile's own
   `rm -rf /var/lib/apt/lists/*`, not by `apt-get clean`; and the
   `debian:bookworm-slim` base ships `/etc/apt/apt.conf.d/docker-clean`,
   whose `DPkg::Post-Invoke` deletes every downloaded `.deb` after each
   install. Built both ways (`--target runtime-assets`, 2026-09-24), the stage
   with and without the second `apt-get clean` has 0 apt-list entries, 0
   cached `.deb`s and the identical size, 853,963,414 bytes. The replacement
   passes on the revert, so §3.3 step 2 cannot be satisfied and the text
   assertion stays (M5 row).
8. **§3.1's two carriers need one rule for "corrective", and it is the
   commit's.** §3.1 step 4 asks whether the pull request's *commits* contain
   a corrective one; the landing audit as first written judged only the
   landing commit's *title*. Past the boundary a corrective commit is now
   evidenced by the landing commit that brings it in, whatever that PR is
   titled — which is what makes the phase table's "the only evidence for the
   post-boundary range" true. It also sets the real volume (§7.5).
   **Found by PR #485's review (finding 3), and now true:** a
   `tests/client-fixes.toml` row pulls its commit into the audit whatever its
   subject, and phase B still demanded a landing line of it, while the pull
   request check asks `CORRECTIVE_RE` alone — so an anchored `refactor(`
   commit (`d49a079b` on `main`) passed before its merge and failed every
   history check after it. Past the boundary the landing line is now
   demanded exactly when `is_corrective` holds; the anchor row is the rest's
   evidence.
9. **The weekly run must tag the release commit, not `main`'s tip** (PR #485
   review, finding 1). After a release lands every later commit keeps its
   version and dated section, so "untagged and dated" says a release is
   waiting, not which commit it is. `scripts/release-cut --pending` names the
   commit on the first-parent line that brought the dated heading in — on
   `main`, the release pull request's landing commit. On this repository's
   own history that rule picks exactly the commits `v0.3.0` (`e1876cce`) and
   `v0.2.8` (`5b7ba9c9`) were tagged on, and from today's tip it still picks
   `e1876cce` for 0.3.0. The run gates and tags that commit; it refuses one
   the changelog does not describe (version, `[Unreleased]` entries, a
   section edited since).
10. **The shared test-marker check had both errors** (PR #485 review,
    finding 4): a `test…` name counted as its own marker in every language,
    admitting this tree's 69 Rust `fn test_*` fixture builders, and a
    declaration had to start its line, refusing all 32 Kotlin tests written
    `@Test fun name()`. The name is now the marker only for XCTest's
    parameterless `func test…()` and unittest's `def test…`, and a same-line
    annotation counts. Over every routine declaration in the tree exactly
    those 101 verdicts change.
---

## 1. Objective

Board id **P-03**. Three separate things, each with its own end state:

1. **The regression ledger stops growing** — a per-PR field bound to the
   merged tree replaces per-commit short-SHA receipts, and no receipt is ever
   deleted. Rebasing a branch stops producing re-mapping commits.
2. **The text-contract suite shrinks only where something stronger exists** —
   one test per PR, each with a demonstrated runtime replacement, with a named
   keep list that is never touched.
3. **Releases resume** — semantic tags with a `CHANGELOG` rollover, the
   `sha-<12hex>` image kept as deploy identity, and a written path from "this
   node reports build X" to "these changelog entries".

Done means: `make history-check` is green under the merge-trailer audit with
`validation/regressions.d/` frozen; `STATUS.md` is under 400 lines with every
retired section owned by a per-effort doc; a semantic tag exists on `main`
newer than `v0.3.0`; and [RELEASING.md](../RELEASING.md) describes what the
repository actually does.

---

## 2. Contract today

Re-verify at build time. Every number below is a command.

### 2.1 What the ledger costs, measured

```sh
git log --no-merges --format=%H | wc -l                      # 3954
git log --no-merges --format=%H -- validation/regressions.d | wc -l   # 1015
ls validation/regressions.d/*.toml | wc -l                   # 856
cat validation/regressions.d/*.toml | wc -l                  # 6771
grep -l 'ignore = true' validation/regressions.d/*.toml | wc -l       # 139
git log --no-merges --format=%s -- tests/operations | grep -cE '^fix' # 138
wc -l STATUS.md                                              # 2689
```

724 of those 1,015 commits change nothing but the ledger (each commit's
`diff-tree --name-only` is entirely under `validation/regressions.d/`). Eight
carry `remap`/`rename` in the subject — the rebase tax the fragment naming
rule (`history.py:151-160`: a file must be named after its first mapped
commit) makes unavoidable while the key is a short SHA.

#### Re-measured 2026-09-23 at `fad591a4` (M1)

Same commands, a history that is no longer shallow, and 1,445 more non-merge
commits than the reading above. The conclusion is unchanged and every number
moved, which is why the commands are here rather than the numbers alone.

| Quantity | `0f02b7ea` (as written) | `fad591a4` (M1) |
|---|---|---|
| non-merge commits | 3,954 | **5,399** |
| commits touching `validation/regressions.d/` | 1,015 | **1,081** |
| fragment files | 856 | **925** |
| fragment lines | 6,771 | **8,069** |
| fragments carrying `ignore = true` | 139 | **147** |
| `^fix` subjects under `tests/operations` | 138 | **153** |
| `STATUS.md` lines | 2,689 | **2,889** |

The two M1 additions:

- **`make history-check` wall clock on the `general` runner: 44.4 s**, in
  the preflight of [run 2797](http://forge.lan:3000/noirr/plurx/actions/runs/2797)
  (task 11298, 2026-09-24: checkout done 07:01:12.24, `history ok` printed
  07:01:56.61, a 2,212-corrective-commit walk). On lab3, `/usr/bin/time -p
  make history-check` at this branch's merge of `main` read 85.7 s; the first
  pass read 92.5 s on its author host. The audit reads every corrective
  commit's `diff-tree` and `show`, so the cost is linear in history length
  and paid on every pull request, inside a five-minute preflight.
- **Corrective landing commits in the 30 days to 2026-09-24: 77 by pull
  request title, 211 by what they bring in** (398 landing-shaped commits,
  286 of them on `main`'s first-parent line; the rest are
  `Merge plan/X (#N) at <sha>` integration merges). 77 is 18 a week, between
  §7.5's thresholds. 211 — landings whose title is corrective **or** that
  bring in at least one `fix(`/`perf(` commit, which is the set correction 8
  makes carry a line — is **49 a week, at §7.5's "over fifty" line**. See
  §7.5.

**A fifth correction to §3.2's arithmetic, found while implementing it.** The
narrow rule is not a subset of `ISSUE_RE`. At `fad591a4`, `ISSUE_RE` matches
2,028 subjects and `^(fix|perf)(\([^)]*\))?[:!]` matches 1,241, so 809 leave
the audit — but **22 subjects match the narrow rule and not `ISSUE_RE`**:
every `perf(<scope>):` commit in the repository, because `ISSUE_RE`'s `perf`
alternative is `^(?:perf(?:\([^)]*\))?:|address|…)\b` and the trailing `\b`
applies to the whole group, where a `:` followed by a space is not a word
boundary. Applying the narrow rule to the whole history would therefore make
22 already-landed commits newly corrective and newly unevidenced — commits
nobody can amend and for which §3.1's phase table forbids writing a fragment.
This is why the rule is selected **per commit at the boundary** rather than
swapped wholesale; see the M4 row in the execution log.


### 2.2 How a commit becomes "corrective"

`validation/history.py:21-35`, `ISSUE_RE`. It matches a subject prefix set
(`^fix`, `^perf(`, `address`, `harden`, `route`, `scope`, …), a body-word set
(`keep`, `bound`, `remove`, `preserve`, `truth`, `free each`, …) and three
whole-subject forms. A `docs:` commit whose subject contains "keeps" is
corrective. `discover_issues` (`:399-445`) then collects each matching
commit's paths, the catalogue points those paths select, and whether the diff
added anything test-shaped (`TEST_ADDITION_RE`, `:36-40`).

`audit_history` (`:452-608`) is the gate. A corrective commit passes if it has
a functionality point **and** direct test evidence, or a
`validation/regressions.d/<sha>-<slug>.toml` entry naming points and checks
that are evidence for those points, or a `tests/client-fixes.toml` anchor.
Past `client_fixes.enforce_after`, a corrective commit touching `crates/`
**must** have an explicit mapping or anchor — direct test evidence is no
longer enough (`:583-596`).

The fragment format, one entry per file so two branches never collide
(`:227-233`):

```toml
version = 1

[[coverage]]
commits = ["0022fc43"]
points = ["validation.framework"]
checks = ["history-regressions"]
reason = "…"
```

`0022fc43-activity-ledger.toml` is the self-referential class §4.4 names: a
ledger-only commit mapped to the validation framework so that the check which
demanded it is satisfied by it.

### 2.3 Where the checks run

`main-fast-lane.yml:80-106`, the `preflight` job, on every non-draft PR into
`main`:

| Step | Command |
|---|---|
| Audit corrective-history evidence | `make history-check` → `scripts/history-audit` |
| Catalog and static contracts | `make validation-lint`; `tests/validation` |
| CI, deploy and shipping contracts | `make operations-check` → `tests/operations` |
| Shared player input contract | two Node tests |

That job is the merge-time hook this plan needs — but, per correction 6, the
`pull_request` event on this Forgejo checks out the **branch head**, not a
merge candidate. The field check therefore builds the candidate tree itself
(`git merge-tree --write-tree`) rather than trusting the checkout.

### 2.4 The text-contract surface

`tests/operations/test_contracts.py` is 3,579 lines and 64 tests in one class.
Its reads are 14 × `ci.yml`, 6 × `scripts/ui-baseline`, 6 × `Dockerfile`,
5 × `Makefile`. 209 commits have touched it. The review's example is real:

```python
self.assertEqual(dockerfile.count("&& apt-get clean"), 2)   # :1077
```

The two the assessment insists on keeping do something a link checker cannot.
`tests/operations/test_docs_index.py` enforces **inventory** — every tracked
Markdown file under `docs/` appears in `docs/README.md`, with five exempted
record directories (`:24`). `tests/operations/test_status_pr_claims.py`
enforces **status truth** — no status page pairs a merged `#N` with an
in-flight phrase, judged against `main`'s own landing commits in two shapes
(`Merge pull request #N` and `title (#N)`, `:87-90`), matched per joined
paragraph because the two real defects were line-wrapped (`:26-30`).

### 2.5 Release state

`Cargo.toml:21` is `0.3.0`; the newest tag is `v0.3.0` (2026-08-31);
`git describe --tags` reads `v0.3.0-2979-g0f02b7ea`; 2,237 non-merge commits
sit past the tag; `CHANGELOG.md`'s `[Unreleased]` is 340 lines. The build
stamp is `git describe --tags --always --dirty=-dirty`
(`crates/plurxd/build.rs:117-119`), surfaced on `GET /api/v1/server`,
`GET /api/v1/system` and `plurx_build_info{version,build}`
(`crates/plurxd/src/http/system.rs:5037-5039`). `scripts/registry-push:24-26`
builds `sha-${FULL_SHA:0:12}` and moves `:main`; the Forgejo cleanup rule
keeps the ten newest (OPERATIONS.md §"Rollback by digest-bearing tag"). Per
correction 1, nothing calls that script automatically.

---

## 3. Change

### 3.1 A PR-level regression field, bound to the merged tree

The field, repeatable, one test per line:

```text
Regression-Test: crates/plurxd/src/transcode.rs::the_producer_releases_on_late_arrival
```

`<path>::<name>` — a repository-relative path and a test function name. Not a
SHA, so a rebase cannot invalidate it.

**Two carriers, because they answer different questions.**

*Pre-merge*, the PR description carries it. The fast lane reads
`${{ github.event.pull_request.body }}` into an environment variable — payload
data, no API call and no credential — and `validation/regression_field.py`,
run from `preflight`, checks against the **checked-out merge candidate**:

1. every `<path>` exists in that tree (`Path.is_file`);
2. `<name>` occurs in that file adjacent to a test marker (`fn <name>` under
   `#[test]`/`#[tokio::test]`, `func test…`, `@Test`, `it(`/`test(` for the
   Node suites) — the same marker set `TEST_ADDITION_RE` already uses, lifted
   into one shared module so the two cannot drift;
3. `<name>` is in the set the fast lane actually executes. That set is derived
   from the lane's own step list, not hardcoded; **under today's compile-only
   Rust gate the only executable set is the Node and Python preflight suites**,
   so a Rust path is accepted with a printed warning until
   [RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) M2 lands
   option (a) or (c). That dependency is named in §7, not hidden;
4. if the PR's commit range contains a corrective commit under §3.2's rule and
   the body carries no field, the job fails with the subject it objected to.

*At merge*, the landing commit carries the same line as a trailer. `main` is
never force-pushed, so a landing commit is immutable and so is its tree —
which is the exact-tree binding the assessment requires. `history.py` gains
`audit_merge_regressions`:

- collect landing commits on `main` past a boundary, using
  `test_status_pr_claims.py:87-90`'s two shapes so squashed PRs are covered as
  well as merge commits;
- for each, read `Regression-Test:` trailers with
  `git interpret-trailers --parse`;
- for each trailer, `git cat-file -e <landing>:<path>` and then check the name
  against `git show <landing>:<path>` — **the blob as it was at that merge**,
  not as it is today;
- a corrective landing commit with no trailer, or a trailer whose path or name
  does not resolve in its own tree, is an error.

**The ledger of merge commits → tests is generated, not tracked.**
`scripts/history-audit --report` already writes
`target/validation/history.json`; it gains a `merges` array of
`{landing, pull, tests[], resolved}`. Nothing new is committed per merge, which
is the whole point.

**One tracked exception file**, `validation/merge-errata.toml`, append-only,
one row per landing commit whose trailer is wrong: `{commit, reason}`. A
landing commit cannot be amended, so a typo that reaches `main` is permanent;
the pre-merge check in step 1–3 above exists precisely so that typos are
caught while they can still be fixed. Expect this file to stay near-empty; if
it does not, the pre-merge check is broken and that is the signal.

**Retirement, and why nothing is deleted.** The assessment's requirement —
"define durable exact-tree evidence and merge enforcement" before retiring
receipts — is honoured by never retiring one:

| Phase | `regressions.d/` | Merge trailers |
|---|---|---|
| A (M2–M3) | required, unchanged | checked, advisory |
| B (M4, Paul's call) | **frozen**: the loader refuses a new fragment whose lead commit is newer than the boundary | required past the boundary |
| C (steady state) | read-only evidence for the pre-boundary range, forever | the only evidence for the post-boundary range |

The directory stops growing. The 856 existing fragments keep auditing the
2,000-odd commits they were written for, because nothing else ever will.

### 3.2 Corrective = `fix(` / `perf(` prefix only

`ISSUE_RE` becomes `^(fix|perf)(\([^)]*\))?[:!]` — Conventional Commit
prefixes, nothing else. Measured at `0f02b7ea`: 1,483 subjects → 938.

**The accepted escape, stated plainly and documented in the tree.** 558
commits stop being audited. Some of them are genuinely corrective
(`feat(scan): add bounded identity repair` carries a repair;
`ci: restore complete watch integration preflight` restores a gate). A
behaviour fix mislabelled `chore(` or `refactor(` now passes the audit without
evidence. This is accepted because the alternative — a regex that matches
"keeps" — makes every prose commit a corrective commit and produced the
self-referential receipt class in §2.2. Three mitigations, each cheap:

- AGENTS.md's focused-regression rule gains one sentence: *if the change
  alters behaviour a user could observe, its subject is `fix(` or `perf(`.*
- `preflight` prints the PR title's prefix alongside the field check, so a
  reviewer sees `feat(` on a PR whose body describes a repair.
- The prefix set lives in one constant with the escape written above it, so
  the next person to widen it reads why it is narrow first.

### 3.3 Prune text contracts one at a time, each with a replacement

The protocol, one PR per test, no exceptions and no line target:

1. State the invariant the test encodes, in one sentence, in the PR body.
2. Build the replacement and prove it distinguishes the production change with
   `scripts/prove-fix` — the replacement fails when the production line is
   restored from a base revision, and the text contract fails the same way.
   Two checks failing on the same revert is the demonstration that they cover
   the same invariant.
3. Delete the text assertion in the same PR, naming the replacement.

**Never pruned** (security posture, plus the two the assessment names):
`test_external_actions_are_immutable_and_checkout_drops_credentials` (:180),
`test_live_tv_ffmpeg_clears_inherited_environment` (:202),
`test_private_origin_fetches_use_only_step_scoped_credentials` (:210),
`test_fleet_registry_variable_always_carries_its_fallback` (:3046),
`test_forgejo_workflows_do_not_declare_ignored_github_permissions` (:3142),
`test_ci_jobs_use_the_intended_runner_trust_boundary` (:3175),
`test_workflows_have_no_hosted_runner_escape` (:3448), and the whole of
`test_docs_index.py` and `test_status_pr_claims.py`.

**First candidate, and the only one this plan pre-authorises.**
`test_docker_build_frees_each_ffmpeg_download_before_the_next`'s final line,
`assertEqual(dockerfile.count("&& apt-get clean"), 2)` (:1077). The invariant
is "the shipped image carries no apt lists"; the replacement is an assertion
in `scripts/container-smoke` that `/var/lib/apt/lists` is empty in the built
image. The three ordering assertions above it stay until the smoke check also
proves the second download cannot be resident at the same time as the first.
Every later candidate is proposed in its own PR against this protocol.

### 3.4 Status prose out of `STATUS.md`

`STATUS.md` is 2,689 lines and 50 `##` sections. New shape:

- the newest ten sections stay in full;
- every older section moves **verbatim**, under a dated heading, into the
  subject folder's status document (most exist already — the `features/`,
  `streaming/`, `playback-control/` and `cluster/` folders each have one);
- `STATUS.md` keeps a one-line row per moved section: date, one sentence, and
  a link to the document that now owns it.

**The guard must follow the prose.** `test_status_pr_claims.py:42-46`'s
`STATUS_PAGES` is three entries. Every document that receives moved prose is
added to it in the same PR, or the check's reach shrinks silently while the
diff looks like a tidy-up — which is the failure mode the test's own docstring
describes. A new operations test asserts `STATUS.md` is under 400 lines and
that `STATUS_PAGES` contains every document `STATUS.md`'s index rows link to.

### 3.5 Release tags, changelog rollover, and node → changelog

**The decision is Paul's** (§7.2). Both options assume correction 1 is fixed
first, because both want `sha-` images to exist.

**(a) Weekly tag from a green scheduled run.** `release-readiness.yml` gains
`schedule: cron: '0 6 * * 1'`; `test_contracts.py:3081`'s
`assertNotIn("schedule:", readiness)` becomes an assertion of that cadence in
the same PR. A green run is the evidence for a tag; the tag then fires
`ci.yml`'s full sweep once a week instead of once a deploy.

**(b) A `v0.3.x` tag per fleet deploy.** Honest about cost: every deploy pays
one full `ci.yml` sweep including the cluster lanes.

**Either way**, `scripts/release-cut` (new, Python, tested in
`tests/operations`) does the mechanical half and refuses the unsafe half:

1. refuse an empty `[Unreleased]`;
2. rewrite `## [Unreleased]` to `## [Unreleased]` + `## [X.Y.Z] — <date>` and
   append the two link definitions `RELEASING.md` step 3 asks for;
3. bump `Cargo.toml`'s `[workspace.package] version` and run `cargo build` so
   `Cargo.lock` follows;
4. run `make release-check` and print its `git tag -a` line rather than
   running it — tagging stays a human act, as RELEASING.md step 5 requires.

**`sha-<12hex>` stays the deploy identity.** Nothing in `deploy/.env`,
`make docker-image-up` or the rollback procedure changes. A release tag is a
communication artefact; the immutable image is the rollback artefact. Both
exist, and OPERATIONS.md says which answers which question.

**Node → changelog.** `GET /api/v1/server` already returns
`{version, build}` with `build` from `git describe`. Once tags resume, a node
reports `v0.3.4-12-gabc1234`: the prefix names the `CHANGELOG.md` heading to
read, and a nonzero commit count means also reading `[Unreleased]`.
OPERATIONS.md gains that as a three-line procedure beside the existing
`curl … | jq '{version, build}'`, and `plurx_build_info{version,build}` is
named as the fleet-wide form of the same question.

---

## 4. Guardrails (non-goals)

- **Do not delete a `regressions.d` fragment.** §3.1's phase table freezes the
  directory; the pre-boundary range has no other evidence. A deletion is a
  silent loss of the audit's history.
- **Do not retire per-commit receipts before the trailer audit is green on a
  real merge.** The assessment's condition, and M3's acceptance is exactly it.
- **Do not replace `test_docs_index.py` or `test_status_pr_claims.py` with a
  Markdown link checker.** A link checker proves neither inventory nor status
  truth; §2.4 says what each enforces and §3.4 extends the second rather than
  narrowing it.
- **Do not prune a text contract to a line-count target.** One test, one PR,
  one demonstrated replacement (§3.3). "The suite is too big" is not a reason.
- **Do not touch the keep list in §3.3.** Those encode security and
  cross-file policy that no runtime test observes.
- **Do not treat production counters as the replacement for a regression
  test.** They supplement (review §5.3, assessment row 4.4); a counter reports
  the field, a test refuses the merge.
- **Do not add a `push: branches: [main]` trigger** to `ci.yml` to make
  `publish_main` reachable. That is the ruling DEVELOPMENT_PIPELINE.md records; the bounded
  alternative is the schedule in
  [RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) §3.1(b).
- **Do not make a release tag the deployment qualification.** The `sha-` image
  with its startup-budget proof remains what a voter runs (assessment row
  F-build-ops-codehealth-15).
- **Do not move status prose into a document the status guard does not
  read.** §3.4's second paragraph.
- **No in-code feature gate anywhere in this plan.** Nothing here needs a
  switch; if a step seems to, it is a settings key surfaced in
  Settings → Developer, and that is a flag to raise, not a decision to take.

---

## 5. Milestones

One PR per milestone, draft into `main` under the fast lane, except M5 which
is one PR per pruned test.

### 5.1 M1 — measure, change nothing

Run §2.1's commands on `main` and record the output under a dated heading in
§2.1. Add two: the wall-clock of `make history-check` on the `general` runner
(it walks the whole history on every PR), and the count of landing commits on
`main` whose subject matches `^(fix|perf)[(:]` in the last 30 days — the
volume the trailer requirement will actually carry.

Acceptance: §2.1 carries a second table with those two numbers and a Forgejo
run URL for the timing.

### 5.2 M2 — the field, its checker, advisory in the lane

`validation/regression_field.py` per §3.1 steps 1–4, wired into
`main-fast-lane.yml`'s `preflight` with `continue-on-error: true`. In the same
PR, re-verify on a real run that the `pull_request` checkout is the merge
candidate: the step prints `git rev-parse HEAD` and its two parents, and the
PR body records that they are the branch head and `main`'s tip.

Acceptance: `python3 -m validation.regression_field` with a body naming a real
`<path>::<name>` exits 0; with a misspelt name it exits 1 naming the file it
searched; with a path absent from the tree it exits 1; a run URL shows the
merge-candidate parents.

### 5.3 M3 — the merge-trailer audit

`audit_merge_regressions` in `validation/history.py` per §3.1,
`validation/merge-errata.toml` (empty, with a header comment stating that a
row is permanent), the `merges` array in the audit report, and the boundary
setting. Advisory for this PR: report, do not fail.

Acceptance: `make history-check` green; `scripts/history-audit --report
target/validation/history.json` and `jq '.merges | length'` returns the number
of landing commits past the boundary; a synthetic landing commit in a fixture
repository with a trailer naming a deleted path is reported as an error;
`python3 -m unittest discover -s tests/validation` green.

### 5.4 M4 — narrow the rule, freeze the directory (**Paul's authorisation**)

`ISSUE_RE` → `^(fix|perf)(\([^)]*\))?[:!]` with §3.2's comment above it;
`load_coverage` refuses a fragment whose lead commit is not an ancestor of the
boundary; the trailer audit becomes an error rather than a report; AGENTS.md
and [VALIDATION.md](../VALIDATION.md) gain the subject-prefix rule and the
escape.

Acceptance: `make history-check` green on `main`; `scripts/history-audit`
prints a corrective-commit count within 5 of 938; adding a new fragment file
for a post-boundary commit fails with the message naming the trailer instead;
removing a trailer from a fixture landing commit fails the audit; a full week
passes with no `remap` commit in `git log --format=%s -- validation/`.

### 5.5 M5 — first text-contract prune

`scripts/container-smoke` gains the apt-lists assertion; `test_contracts.py`
loses line 1077 only. The PR body carries the two `scripts/prove-fix`
transcripts §3.3 step 2 requires.

Acceptance: `make operations-check` green; `scripts/container-smoke` fails on
an image built from a `Dockerfile` with the second `apt-get clean` removed,
and the PR body shows it failing; `git diff --stat` touches exactly two files.

### 5.6 M6 — `STATUS.md` split

Move every section older than the newest ten, add the index rows, extend
`STATUS_PAGES`, add the two new assertions.

Acceptance: `wc -l STATUS.md` under 400; `make operations-check` green
including the new length and coverage assertions; `python3 -m unittest
tests.operations.test_status_pr_claims` green with `STATUS_PAGES` listing
every linked target; `python3 -m unittest tests.operations.test_docs_index`
green (every moved document is indexed).

### 5.7 M7 — releases resume (**Paul's cadence decision**)

`scripts/release-cut` and its tests; the `release-readiness.yml` schedule and
the `test_contracts.py:3081` update if option (a);
[RELEASING.md](../RELEASING.md) corrected to `0.3.x` throughout with the
chosen cadence written into "Cutting a release"; OPERATIONS.md's node →
changelog procedure; the first tag cut.

Acceptance: `make release-check` green on the release PR's merged commit;
`git describe --tags` on `main` reads `v0.3.1` with no commit suffix at the
tag; `curl -s <node>/api/v1/server | jq '{version, build}'` on a deployed node
returns a `build` whose tag prefix names a dated `CHANGELOG.md` heading;
`grep -c '^## \[' CHANGELOG.md` is one higher than before;
`docker buildx imagetools inspect forge.lan:3000/noirr/plurxd:0.3.1` resolves
to a two-platform index.

---

## 6. Verification and rollout

Python gate for M2–M7: `make operations-check` plus
`python3 -m unittest discover -s tests/validation -p 'test_*.py'`. History
gate for M3–M4: `make history-check`. No Rust changes anywhere in this plan,
so no Rust gate beyond what the lane already runs; no device or client change,
so no GPT prompt for M1–M6.

M7 is the exception. The fleet half cannot be proved from here:

> **GPT prompt (M7, fleet).** On media1 and lab1–lab6, after the `v0.3.1` tag
> has published: for each node run
> `curl -fsS http://127.0.0.1:32400/api/v1/server | jq '{version, build}'` and
> `docker inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' $(docker compose -f /opt/noirr/plurx/deploy/docker-compose.yml ps -q plurxd)`.
> Report, per node: the reported `version`, the reported `build`, the image
> revision label, and the `PLURX_IMAGE` line from that node's `deploy/.env`.
> Do not change any node. The question is whether `build`'s tag prefix names
> the changelog section a reader would need, and whether every node's image
> label matches the revision its `build` string claims.

Rollout order: M1 → M2 → M3 → **Paul's §7.1 decision** → M4, then M5 and M6 in
either order, then **Paul's §7.2 decision** → M7. M4 is the only irreversible
step (a frozen directory is a policy other branches immediately depend on);
M7 depends on `publish_main` having a trigger again, which belongs to
[RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) M2.

If Paul declines §7.1, M2, M3, M5, M6 and M7 still land: the trailer audit
runs as a report beside the existing receipts, and the only loss is that the
ledger keeps growing.

---

## 7. Open questions

1. **Retirement authorisation (Paul) — ANSWERED 2026-09-23: yes.** Paul
   authorised freezing `validation/regressions.d/` at a boundary commit and
   narrowing `ISSUE_RE` to `^(fix|perf)`, accepting the subjects that leave
   the audit (§3.2; re-measured at `fad591a4` as 809, not 558). Recorded on
   the [work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md)'s
   P-03 row. M4's machinery is built against that answer; what remains is
   writing the boundary down, which needs a commit that does not exist yet
   (§7.4).
2. **Release cadence (Paul), review §7.7 — ANSWERED 2026-09-23: weekly tags
   from a green scheduled run**, option (a) of §3.5, not a tag per fleet
   deploy. Recorded on the work board's P-03 row. M7's buildable half is
   implemented against it (`scripts/release-cut`, the Monday schedule and a
   tag job that only a green scheduled run of a pending release reaches).
   The `sha-` publisher is now reachable by a deliberate full-CI dispatch on
   `main` (correction 1's 2026-09-29 continuation). It is not an automatic
   schedule. The first tag still waits for that exact-tree dispatch and
   qualification, a release pull request, and an operator-provided
   `RELEASE_TAG_TOKEN`; `v0.3.0` stands until those steps are complete.

3. **Whether a Rust path may be named in the field before the fast lane runs
   Rust tests.** §3.1 step 3 accepts it with a warning. If
   [RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) §7.1 is
   answered "keep compile-only", the field's third condition can never be
   satisfied for a Rust test and the warning becomes permanent — which is
   worth knowing before M2 rather than after.
4. **The boundary commit for M4 — named, not yet set.** It is **the first
   landing commit on `main` after the pull request carrying M3 and M4
   merges**, exactly as this question says. It cannot be written down from
   the branch, because that commit does not exist until the merge happens,
   and an earlier one would demand trailers on landing commits made before
   the trailer existed and which nobody can amend.
   `validation/merge-errata.toml` therefore ships with `enforce_after`
   commented out, which is phase A and changes nothing (proved on eight
   `main` commits, M4 row). Starting phase B is one small pull request made
   once that commit exists, and it changes two lines that
   `tests/validation/test_regression_field.py` refuses to see apart: it sets
   `enforce_after` to that landing commit and removes `continue-on-error`
   from the fast lane's field step. From then on every pull request whose
   commits or title are corrective must carry a `Regression-Test:` line, and
   whoever merges it must put that line in the landing commit's message
   (`python3 -m validation.regression_field --body-file <body> --landing-lines`
   prints exactly the lines to paste). A landing commit that misses it turns
   the next pull request's `make history-check` red until a
   `validation/merge-errata.toml` row records it.
   **Set 2026-09-25 to `448e803da`, not to `995b60f3e`** (the landing
   commit of #489, which carried M3 and M4). The switch-on came fifteen
   landing commits after that merge, and phase A was in force for all of
   them: corrective commits landed without lines and new fragments were
   written for commits past `995b60f3e`. With the boundary there, `main`
   gave 62 errors — 34 fragment mappings the freeze refuses, which no
   erratum can excuse and §4 forbids deleting, and 28 corrective commits
   each needing a permanent erratum. This question's own reason (no
   boundary before a commit that could not have carried the trailer)
   applies to every commit landed under phase A, so the boundary is the
   last of them: `main`'s tip when the switch was made. It was first
   written as `8251d14f7`; #500 (`259d087ed`) and #496 (`11d1f3d7c`) then landed while phase A was still in force: their pull request bodies carried `Regression-Test:` lines, but their landing messages did not (they were merged with the default title-only message) and both added `validation/regressions.d/` fragments for their fixes, all correct under phase A. With `8251d14f7` the merged branch gave 7 errors (4 fragment mappings past it, 3 corrective commits without a landing line), so before merging the boundary moved to `448e803da`, `main`'s tip after them, for the same reason.
5. **How many landing commits per week actually carry a corrective change —
   measured, and the answer sits on the line this question draws.** By pull
   request title, 18 a week. By what a landing brings in — the rule §3.1 step
   4 and correction 8 use — **49 a week**, one short of "over fifty". Most of
   that volume is the integration waves: a plan branch full of `fix(`
   commits merged as `Merge plan/X (#N) at <sha>`. The pre-merge check is
   advisory until the boundary is set, so nothing blocks yet; **whether phase
   B starts with that volume, or with a narrower "title only" rule that §3.1
   step 4 would then also have to adopt, is a question for Paul before the
   boundary pull request**, not a choice this branch made.
   **ANSWERED 2026-09-25:** Paul approved switching phase B on as built
   ("p-03 is fine"), so it starts with the rule §3.1 step 4 uses, not a
   title-only one.


---

## Execution log

Executing sessions append one row per milestone PR (see the
[work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) for the
claim protocol). **Model** is the runtime's exact model identifier;
**Session** is the session id or URL; the same two values are commit
trailers `Agent-Model:` / `Agent-Session:` on every commit of the branch.

| Date | Model | Session | Milestone | PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M1 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Done.** §2.1's second table re-measured every number at `fad591a4` (first pass, 2026-09-23). The two additions: `make history-check` takes **44.4 s on the `general` runner** ([run 2797](http://forge.lan:3000/noirr/plurx/actions/runs/2797), task 11298) and 85.7 s on lab3; **77 landings in 30 days are corrective by title, 211 by what they bring in** (49 a week — §7.5). The first pass also found that the narrow rule is not a subset of `ISSUE_RE` (22 `perf(<scope>):` subjects), which shaped M4. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M2 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Done, advisory.** `validation/regression_field.py` in the fast lane's `preflight` with `continue-on-error: true`. §5.2's re-verification came back negative and is correction 6: the lane checks out the branch head, so the module builds the merge candidate with `git merge-tree --write-tree` and judges the field there. One resolver serves both carriers (`history.resolve_regression_test`) and reads a git tree, refusing absolute and `..` paths; a pull request is corrective by its title or any of its commits; `--landing-lines` prints the checked lines for the merge message. Acceptance by test: a real `<path>::<name>` exits 0, a misspelt name exits 1 naming the file searched, an absent path exits 1. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M3 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Done, reporting.** `audit_merge_regressions`: landing commits past the boundary in three shapes (Forgejo merge, squash, and the `Merge plan/X (#N) at <sha>` integration merge `main` actually carries), `Regression-Test:` lines read from the whole landing message with the same parser as the PR body, each resolved in **that commit's own tree**; `merges` in `target/validation/history.json`; `validation/merge-errata.toml` empty and append-only. `jq '.merges \| length'` is 0 on this branch (no boundary) and 27 with a boundary at `d74ac817a` on real `main`. The fixture test deletes the named test after landing and the line still resolves. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M4 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Built and proved; not in force (§7.4).** Rule chosen per commit at the boundary (`ISSUE_RE` at or before it, `^(fix\|perf)(\(…\))?[:!]` past it) — a recorded deviation, because a wholesale swap would make 22 unamendable `perf(` commits newly unevidenced; so §5.4's "count within 5 of 938" is not met by design. This pass repaired the first pass's phase B, which demanded a `regressions.d` mapping for every runtime fix past the client-fix boundary while refusing every new fragment — every runtime fix would have been unlandable. Past the boundary a corrective commit is now covered by the resolving lines of the landing commit that brings it in; one still on a branch is reported as awaiting its landing; one that reached `main` outside any landing is an error an erratum can excuse; the freeze refuses any post-boundary commit in any fragment. **Real history:** phase A is identical to `main`'s own checker (exit code, every error, every commit's coverage class) at eight `main` commits from `30d422727` to `fff9e94da`; a synthetic `fix(plurxd)` with no evidence and a deleted fragment fail under both; with the boundary at `fff9e94da` the result equals phase A, a synthetic fix awaits its landing, lands red without a line or with a misspelt one, green with a resolving one, and a new fragment for it is refused; with the boundary at `d74ac817a` the audit reports 36 errors on real `main` (23 corrective commits that landed without a line, the one corrective landing title, six fragments written past it). 31 production hunks each fail their pinning test when reverted (PR body). |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M5 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Not done — refused by §3.3's own protocol** (correction 7). The pre-authorised replacement (`/var/lib/apt/lists` empty in the image) passes with the second `apt-get clean` removed: both `runtime-assets` builds have 0 list entries, 0 cached `.deb`s and the identical size, because the lists are removed by `rm -rf /var/lib/apt/lists/*` and the base image's `docker-clean` hook deletes each `.deb` after install. No final-image check can observe a build-time peak, so `test_contracts.py`'s `count("&& apt-get clean") == 2` stays. Next candidate needs its own PR. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M6 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Done, with one deviation.** `STATUS.md` 2,890 → 382 lines: the eight newest sections stay (the ten newest alone are now 407 lines, so §3.4's ten and M6's 400-line bound cannot both hold; the bound wins), a new P-03 section, and 46 index rows. The 46 older sections moved verbatim into `docs/{ci,clients,cluster,features,playback-control,streaming}/STATUS-HISTORY.md` under headings dated by the commit that first recorded each; only relative link targets were re-based (checked mechanically). `STATUS_PAGES` gains all six; `tests/operations/test_status_page_shape.py` asserts the length and that every index-linked document is guarded. Each document is indexed with a `**Status:**` header. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M7 | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | **Buildable half done; the first tag is blocked, and no tag was cut.** `scripts/release-cut` (refuses an empty `[Unreleased]`, an existing tag or section; dates the changelog and its links; sets the workspace version, both native marketing versions and both build counters; relocks `Cargo.lock` and the spike lock; **corrected after review:** the first dry run checked only `make spike-lock-check` and `cargo metadata --locked`, and the tree it left failed `make operations-check` because the status documents still quoted the old build counters — the cut now rewrites them, see the review-fix row), `release-readiness.yml` on `0 6 * * 1` with a `tag` job that only a green scheduled run of a pending release reaches, `test_contracts.py`'s readiness assertion inverted, `RELEASING.md` on `0.3.x`, OPERATIONS.md's node → changelog procedure. **Blocked:** `publish_main` still cannot fire (`ci.yml` is `push: tags: [v*]` + dispatch; the job needs a push to `main`; unchanged since `3cd127e2`), so per §6 no release PR should merge before RUST-TEST-EXECUTION-POLICY §3.1(b) lands. **Owed by an operator:** a `RELEASE_TAG_TOKEN` repository secret (a run-token tag push starts no workflow). The fleet acceptance is §6's GPT prompt, after the first tag. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | review fixes (M3, M4, M7) | [#485](http://forge.lan:3000/noirr/plurx/pulls/485) (draft) | The single adversarial review ([comment 4256](http://forge.lan:3000/noirr/plurx/pulls/485#issuecomment-4256)) raised one P1 and three P2s; all four are fixed, each pinned by a test that fails with its production hunk reverted. **P1:** `--pending` names the release commit, not HEAD (correction 9); the workflow checks it out before `make release-check` and the tag job re-resolves it (`test_pending_names_the_release_commit_never_main_s_tip`, the reviewer's own reproduction). **P2:** the cut rewrites every status line quoting the version or a build counter, the Apple ones through `validation/apple_build.py`, whose status-line anchors now follow the tree being read (`test_the_cut_real_tree_passes_the_build_claim_sweeps`); `scripts/release-cut` run on this head in a scratch worktree, lockfiles included, leaves `make operations-check` and `make spike-lock-check` green. **P2:** phase B asks a landing line only of corrective commits (correction 8, `test_an_anchored_commit_that_is_not_corrective_needs_no_landing_line`); with the boundary at `99d4abf8c` on this head the pre-fix checker reports 28 errors and the fixed one 27, and the one difference is the anchored `refactor(apple)` commit `d49a079b`. **P2:** the test-marker rule (correction 10, three tests in `tests/validation/test_test_markers.py`). `origin/main` @ `07fe785d3` merged (one conflict, the work board). |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | phase B | `ci/p03-enforce` | **Phase B in force**, on Paul's 2026-09-25 approval. `validation/merge-errata.toml` sets `enforce_after = "8251d14f7…"` and the fast lane's field step loses `continue-on-error` in the same change (`test_the_lane_blocks_on_the_field_exactly_when_a_boundary_is_set`). **Deviation from §7.4:** the boundary is `main`'s tip at the switch-on, not #489's landing commit `995b60f3e`; with `995b60f3e` `make history-check` exits 2 on `main` with 62 errors (34 fragment mappings past it that the freeze refuses and no erratum excuses, 28 corrective commits landed without a line), all made while phase A was in force (§7.4's note). With `8251d14f7`: `make history-check` EXIT=0 (`0 landing commits past the boundary`). No errata rows. |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | phase B boundary | [PR #514](http://forge.lan:3000/noirr/plurx/pulls/514) | **Boundary moved from `8251d14f7` to `448e803da`** on merging `origin/main` into the branch. #500 (`259d087ed`) and #496 (`11d1f3d7c`) then landed while phase A was still in force: their pull request bodies carried `Regression-Test:` lines, but their landing messages did not (they were merged with the default title-only message) and both added `validation/regressions.d/` fragments for their fixes, all correct under phase A. With `8251d14f7` the merged branch gave 7 errors (4 fragment mappings past it, 3 corrective commits without a landing line), so before merging the boundary moved to `448e803da`, `main`'s tip after them, for the same reason (this question's own reason). With `448e803da`: `make history-check` EXIT=0. No errata rows. Whoever merges from now on puts `--landing-lines` output in the landing message; the promotion helper does it from the pull request body. |
| 2026-09-29 | gpt-6-sol | agent:/root/next_independent_work | M7 `sha-` prerequisite | local source checkpoint, not pushed | **Paul's delegated trigger decision:** P-01 option (a) forbids a runtime-test schedule, so only a manual `ci.yml` dispatch on `refs/heads/main` may reach `publish_main`; a tag push, a dispatch on another branch, and an ordinary merge may not. The publisher retains its validation fan-out and registry authentication. A static operations regression pins the exact condition and the no-main-push/no-schedule triggers. No workflow ran, registry image was published, release cut was made, or tag was pushed. M7 still needs a qualified `main` dispatch and operator-provisioned `RELEASE_TAG_TOKEN` before the first scheduled tag can fire. |
| 2026-09-30 | gpt-6.1-sol | codex://threads/01a0c165-d718-73a1-93e9-e81380017705 | M7 preflight budget correction | [#624](http://forge.lan:3000/noirr/plurx/pulls/624) into the architecture effort | Manual effort run 3594 passed history and 252 validation tests, then its three-minute job budget killed the operations sweep without an assertion failure. The effort and full-release preflights now match the main fast lane's existing ten-minute budget; no check, gate or publication condition is removed. `test_preflight_budgets_allow_full_history_and_contracts` fails on both old budgets and passes on the correction. Final exact-head effort gate and a qualified main publication remain required; no image or tag is claimed. |
| 2026-09-30 | gpt-6.1-sol | codex://threads/01a0c165-d718-73a1-93e9-e81380017705 | Effort browser provisioning | [#624](http://forge.lan:3000/noirr/plurx/pulls/624) into the architecture effort | Run 3596 passed policy, Rust, Windows, Apple and Android checks, but web-check failed because the installed Playwright package lacked its Chromium bundle. The effort web job now uses the existing pinned Playwright 1.62.0 action and matching browser cache before every unchanged web-check. `test_effort_web_provisions_pinned_browser_before_contracts` fails on the old setup and passes with provisioning. A fresh exact-head gate remains mandatory; this is no release or fleet acceptance claim. |
