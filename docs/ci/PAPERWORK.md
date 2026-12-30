# Paperwork — the bookkeeping rules, checked first

**Status:** live. Owner: `scripts/paperwork`. Added 2026-10-17.

Most CI failures on a pull request here are not about code. A doc was added
without its index row, a real host name slipped into the tree, a `fix(` commit had no
`Regression-Test:` line. Each is a rule with a test behind it, and each used
to be learned by failing a lane 15–40 minutes after pushing — after the
compile fan-out had already been spent.

`scripts/paperwork` runs those rules in about ten seconds, prints the fix
beside every failure, and runs in three places so nobody has to remember it:

| Where | How it runs | When it blocks |
|---|---|---|
| Your checkout | `make paperwork` | never — it reports |
| Your push | pre-push hook from `make hooks` | the push (bypass: `git push --no-verify`) |
| Forgejo | first job of the main fast lane, the effort lane, and `paperwork.yml` for pull requests into effort branches; drafts included | every other job: they `needs:` it, and the gates require it to be `success`. Derivable fixes are published separately (below) |

The CI job is the guarantee; the hook only moves the failure earlier.

## What fixes itself

Some rules have exactly one correct answer. `make paperwork-fix` applies
those fixes to your working tree without committing. PR jobs check and report
failures; they never execute a publisher with a persistent credential:

| Rule | The fix it applies |
|---|---|
| Real host names | `scripts/scrub-infra-names --write`, kept only in Markdown files |
| Missing index row | a row in `docs/<area>/README.md` with the doc's `# ` title and its `**Status:**` word (`open` if none); improve the wording later if you like |

For main-bound PRs, the separate trusted publisher in `noirr/ci-fleet` can
apply the same policy from an explicitly pinned approved commit. It runs that
policy in a credential-free Linux sandbox, independently computes the exact
edits and validates authoritative PR/run identities. A dedicated bot publishes
one child with a lease on the original work-branch head. That ordinary bot push
starts the replacement PR lane; the original failing run is never made green.
A durable intent records the commit before publication, so an uncertain reply
can be observed without creating another fix. Commit trailers are not authority.

Only existing regular files and bounded canonical bookkeeping edits are allowed.
Forks, protected/base/train refs, shared work refs and moved heads are refused.
If the base advances during publication, replacement paperwork must recheck it.
After a bot fix, `git pull --rebase` before your next push.

Paul installs the dedicated publisher account, token and service outside PR
runners. Source implementation and installation acceptance are distinct: until
that installation and its disposable-PR canary pass, use the local fixer.
Effort-bound PRs currently use the local fixer; their CI job checks without
publishing. See the [ci-fleet publisher runbook](http://forge.lan:3000/noirr/ci-fleet/src/branch/main/docs/PAPERWORK-PUBLISHER.md).
Never add `PAPERWORK_PUSH_TOKEN` to a PR workflow: adding a secret alone does
not establish this trust boundary.

Rules that need a decision (a `Regression-Test:` line, a functionality point,
a doc split, a status move) still fail, with the fix printed under them. A
session that never ran `make hooks` still meets the rules within a minute of
opening its pull request, before any compiler job is allocated.

PR workflows read the complete description from the runner-owned event file.
They set `PR_BODY_FROM_EVENT=1`; paperwork and the regression-field validator
require a valid `GITHUB_EVENT_PATH` with a string or null `pull_request.body`.
This keeps large effort histories out of individual process environment values,
which Linux limits separately from the total environment. Missing or malformed
selected event data fails the check. Local `--body-file`, explicit `PR_BODY`
and `--body` inputs keep their existing precedence; no fields are truncated.

## The rules

`scripts/paperwork --list` prints this table from the script itself.

| Rule | Checked by | The fix |
|---|---|---|
| Every governed file maps to a functionality point | `scripts/validate lint` | map the file in `validation/points.toml` |
| A `fix(`/`perf(` commit carries `Regression-Test: <path>::<test>` in the PR description | `validation.regression_field` (locally a reminder; in CI against the description) | add the line; whoever merges copies it into the landing commit (`--landing-lines`) |
| Both marketing versions equal the workspace version; no build number is stored (`CURRENT_PROJECT_VERSION` stays `1`, `versionCode` comes from `scripts/build-number`) | `validation.mobile_versions` | fix the version; never bump a build number — it is derived at build time |
| Every doc under `docs/` has an index row; no reference names a missing `docs/` path | `test_docs_index` | add the row to the doc's folder index in the same commit |
| The tree names no real host, address, home or SSH user | `test_infra_names` | `scripts/scrub-infra-names --write`, or an allow-list row with its reason |
| `docs/API.md` lists every route | `test_api_doc_routes` | add or delete the route entry |
| No status line or Apple note quotes a build number | `test_apple_build_claims`, `test_mobile_build_claims` | remove the number (status lines name `scripts/build-number`); a user-visible Apple change gets a `docs/apple-builds/<issue>-<slug>.md` fragment with an `Issue:` line and no `Build:` line |
| A PR into `main` carries `Changelog: <Section> — <entry>` lines (or `Changelog: none`) in its description, and never edits `CHANGELOG.md` outside a release cut | `validation.changelog_field` via `check_changelog` | add the lines to the description; `scripts/release-cut` writes `CHANGELOG.md` from the landing commits |
| `docs/status/STATUS.md` and new `tests/client-fixes.toml` rows change only through their folders; a `chore(fold):` pull request is exactly a fold of its base | `scripts/fold` via `check_folded_pages` (`verify` for a fold) | edit your effort's `docs/status/<date>-<slug>.md`; put a new fix row in `tests/client-fixes.d/<id>.toml`. The fold workflow rewrites the pages after merge. A page brought by merging `main` passes: `STATUS.md` while it is exactly `main`'s copy at the newest `main` commit the branch contains, the ledger while every row's `id` is in that copy or the branch's base |
| `docs/status/STATUS.md`, as folded from the entries beside it, stays short and indexes what moved out | `test_status_page_shape` | retire the oldest `docs/status/` entries per [status/README.md](../status/README.md) |
| No status page calls a merged PR open | `test_status_pr_claims` | update the quoted prose |
| Doc `**Status:**` headers make possible claims | `test_doc_status_audit` | correct the header |
| Every client carries the current diagnostic code list | `test_diagnostics_codes` | run `scripts/diagnostics-codes --embed` |
| Every Node web test is in a lane | `test_web_test_inventory` | add the file to `make web-unit-check` |
| Every `scripts/` Python file parses | `test_script_syntax` | fix the syntax error |
| The cluster-facade census only tightens: no higher `CEILING` or pin, no new (file, class) pin, no wider `EXEMPT` (in a crate the base counted) or `NOT_CLUSTER`, no shorter name list, no daemon crate the base counted left uncounted; an unresolvable base fails under CI | `test_cluster_facade_ratchet` (HEAD against the merge base, and the merge with main's tip against the tip) | ask `state.cluster` instead ([CLUSTER-FACADE-BUILD.md](../cluster/CLUSTER-FACADE-BUILD.md)) |
| Docs stay under 40 KB; the shrink-only list only shrinks (running `*_LOG.md` logs, STATUS-HISTORY files, the project backlog and tool-maintained docs are outside it) | `test_doc_size_budget` | move a status doc's dated log into a sibling `*_LOG.md`, or split the doc; never add to the allowlist |
| Every corrective commit keeps its evidence: `tests/client-fixes.toml` anchor rows (each commit anchored once, each anchor still in its file), `regressions.d` mappings, and the `Regression-Test:` lines on landing commits | `validation.history` via `start_history`/`check_history`, on the commit landing would make (HEAD merged into the base's tip), minus the base's own errors; run beside the other checks (~15 s) | `make history-check` prints each gap and its fix; an error the base already has is a note here, never a failure (main's landing check owns it) |
| A new web file is registered everywhere; Developer cards graduate | `tests/web/asset-*.test.js`, `settings-sections.test.js` (only when web files changed) | file + `WEB_ASSETS` row + shell tag + [WEB-SHELL-LAYOUT.md](../clients/WEB-SHELL-LAYOUT.md) row, one commit |

The corrective-history audit is asked three times, each of a commit that
cannot change under it ([CI-THROUGHPUT.md](CI-THROUGHPUT.md) §2a): here, on
every push; by `scripts/land`, of the exact landing commit against the main
it lands on; and on every push to `main` by the landing check, which audits
main whole and fails on any error. The operations suite (~110 s) stays in
the preflight job. Paperwork is the subset that fails for a missing piece of
bookkeeping rather than a behavior.

## Batching is unaffected

Paperwork checks the range from the merge base to the head, so a pull request
that batches many commits to run the unit suites once is checked once, and a
corrective commit anywhere in it is listed by name.

## Adding a rule

A new bookkeeping rule goes in `TEST_RULES` in `scripts/paperwork` with its
one-line fix, and in the table above. Keep the whole run under about fifteen
seconds: a slow check belongs in preflight, not here.
