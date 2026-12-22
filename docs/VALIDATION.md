# Validation — make cascading change impact explicit

Companion to [FEATURES.md](FEATURES.md) (what Cinema does) and
[ARCHITECTURE.md](ARCHITECTURE.md) (how it is built) — this is how a behavior
becomes a named contract with an automatic test obligation.
[DEVELOPMENT_PIPELINE.md](DEVELOPMENT_PIPELINE.md) owns the separate question
of *when* a large effort pays for those obligations.

A functionality point is not a test file or a coverage percentage. It is one
user-visible promise, the paths capable of changing that promise, and the
checks that provide evidence for it. The catalog lives in
[`validation/points.toml`](../validation/points.toml); the runner is
[`scripts/validate`](../scripts/validate).

## Start here — the normal development loop

The validator is a coordinator around the checks the repository already has.
It works out which user-visible promises a change could affect, runs the
relevant checks, and records why each check ran.

```bash
make validate-help     # show the short version of this workflow
make validate-plan     # explain what the staged change selects; run nothing
make validate-staged   # validate the staged change before committing
make validate          # validate every point with the normal local profile
make validate-full     # include browser, client, and packaging checks
make validate-nightly  # exhaustive playback, recovery, bounds, and packaging
```

The nightly deep-validation and mutation jobs use `scripts/release-readiness`
to build the tested commit's CI tooling on the same media package selected
by release publication. Their host FFmpeg is irrelevant. Deep validation
retains host-loopback access and task-owned scratch paths for sibling Docker
tests, plus the explicitly configured Live TV device/tuner settings. Missing
hardware prerequisites still fail the strict profile. Mutation setup failures
fail the job; mutation outcomes remain report-only, with their summary and
evidence under `target/mutants`. Both jobs select bounded Incus guests on
non-voter hosts and limit the test container to three CPUs and 8 GiB without
swap. Host-network Live TV fixtures retain only the low-port bind capability
when dropping to the checkout owner.

Use `make validate-staged` during ordinary work. Use `make validate` when the
working tree is complicated or path selection itself is in doubt. Use
`make validate-full` before a risky merge or release; it can take longer and
some checks need browsers, simulators, Docker, or client toolchains.

Task PRs into `effort/**` use `make effort-rust-check` plus affected client and
web compile/static checks instead of a validation profile. That lane is a
deliberate integration proof, not release evidence. The final `effort/**` to
`main` PR runs the full CI fan-out and writes an exact-tree qualification
record. A conflict-resolution branch named `integration/*-into-main` uses the
same qualification lane so resolving the merge does not discard that evidence.
Forgejo keeps final `effort/**` and `integration/*-into-main` qualification
runs alive when a newer event arrives, while ordinary pull requests and main
pushes continue to supersede obsolete work. This is an explicit workflow-level
policy; a child job cannot rescue a cancelled parent workflow.

## CI control plane — Forgejo is authoritative

Forgejo at `http://forge.lan:3000/noirr/plurx` owns repository events,
workflow state, logs, artifacts, packages, and runner assignment. Forgejo
pushes every ref, verbatim, to the public GitHub mirror (`pjunod/cinema`);
GitHub does not send source, credentials, or jobs back into the local
pipeline.

Forgejo discovers CI, mobile beta, and internal publication workflows in
`.forgejo/workflows/`. GitHub discovers the public release, its reusable
macOS qualification, and the public runtime publisher in `.github/workflows/`.
The mirror still carries the entire repository. Keep the Forgejo job-level
server conditions for old refs that use the shared workflow directory.

The server-side `workflow-shadow-guard` protects the effective workflow tree
outside the pushed repository. Preserve the existing reviewed workflow paths
when changing the guard or CI Fleet's exact-path trust policies. The public
mirror must remain isolated from trusted Forgejo runners because a public GitHub
pull request can supply its own workflow and change its job conditions.
First-party actions are qualified to `data.forgejo.org`; third-party actions
use explicit upstream URLs so resolution never depends on an instance default.

`make check` is the mandatory portable repository baseline: catalog lint,
historical regression coverage, operations source contracts, Rust formatting,
clippy, and the Rust test suite. Point-aware validation always includes the
catalog, history audit, and Rust gate, then adds checks for affected surfaces
that Rust cannot see, such as embedded JavaScript, browser structure, Android
code, or release packaging.

## The contract — promise, impact, evidence

Every point has six pieces:

| Field | Meaning |
|---|---|
| `id` | Stable name used in plans and reports, such as `playback.pipeline` |
| `title` | Short operator-facing name |
| `contract` | The behavior that must remain true |
| `paths` | Repository globs that can affect the behavior |
| `checks` | Commands that produce evidence for the contract |
| `depends_on` | Provider contracts whose changes can cascade into this consumer |

One file may affect several points. Impact walks **from provider to consumer**:
a change to the core media model selects the server and every client that
consumes it. A change confined to the embedded web player selects
`web.experience`, but does not rerun upstream database and server contracts as
though the browser supplied them. Shared checks run once even when several
selected points ask for the same gate.

```text
 changed paths
      │
      ▼
 direct point matches ──▶ downstream consumer closure
      │                         │
      └────────────┬────────────┘
                   ▼
       checks allowed by profile
                   │
                   ▼
        deduplicate ──▶ execute ──▶ JSON + JUnit + logs
```

Path selection never suppresses the baseline. `catalog-contract`,
`history-regressions`, and the Rust gate are `always_checks`, so every
commit-profile or CI-profile run still validates the catalog and history and
executes the workspace suite. Impact selection only adds checks; a bad path
mapping cannot quietly make ordinary tests disappear.

The Rust gate has two forms that must never drift apart in coverage, only in
packaging. Local profiles (`commit`, `full`, `nightly`) run `rust-gate` —
`make rust-check`, the one-command fmt + clippy + full-workspace suite. The
`ci` profile and the PR workflow run `rust-gate-ci` — `make ci-rust-gate` —
which owns formatting, Clippy, unit tests, and SQLite contracts in one job.
Four stable verdicts separately own replicated Store semantics, the topology
harness, WAL recovery, and real daemons. The Store verdict selects either the
complete legacy run or two binary-level shards according to
`CI_EXECUTION_MODE`; its required job name does not change during rollout.
Each shard discovers the compiled binary's current inventory, executes one
exact multi-filter invocation, and retains its assignment, outcomes, durations,
candidate tree, compiler identity, and binary digest. The aggregate accepts
only a disjoint exact union from byte-identical binaries. A weekly scheduled
job runs the complete unsharded inventory as an independent backstop. Store and
topology retain independent logs and exact-tree receipts, so a slow or failed
lane is attributable without re-running the other one. Excluding
`plurx-cluster-check` from the fast lane keeps Cargo's feature unification from
compiling those replicated contracts into it. The subset re-runs (`api-wire`,
`security-boundaries`, `user-journey`) stay out of the `ci` profile for the
same reason: there they would re-execute binaries the workspace run already
executed with identical feature resolution.

## Profiles — fast by default, deep when the environment can prove more

### Windows compile, package, and native smoke

Windows compilation checks are disabled as of 2026-10-11 by the maintainer's
request: the cross-build cost slows development for a platform outside the
current priorities. Effort, fast-lane, and full CI allocate no Windows job;
promotion, publication, badges, and qualification receipts require no Windows
result. Full CI also no longer builds or retains a Windows release candidate.
The contract in
`tests/operations/test_contracts.py::test_validation_workflows_do_not_compile_or_gate_windows`
keeps those workflows free of Windows compilation and gate dependencies.

The explicit public-release workflow still builds its Windows archive with
`cargo-xwin`; that packaging job does not run the workspace compilation check.
A release build proves MSVC type and linkage compatibility for the packaged
server, including its long-path-aware manifest. It is not runtime evidence.
Its `windows_tests_build` and `windows_tests` jobs cross-build a fixed set of
library tests (`WINDOWS_TEST_PACKAGES`) and run them on windows-2022 in dry
runs and releases, for code that runs only on Windows. They are evidence, not
a gate: no job waits on them, so publication still needs no Windows result.

`scripts/windows-smoke.ps1` is the native runtime harness. On a Windows x64
host with the pinned Rust toolchain and FFmpeg 6, build the release workspace
and run:

```powershell
scripts/windows-smoke.ps1 `
  -Plurxd target/release/plurxd.exe `
  -Ffmpeg C:\path\to\ffmpeg.exe `
  -Ffprobe C:\path\to\ffprobe.exe `
  -WorkRoot $env:TEMP\plurx-windows-smoke
```

The harness creates a fixture, boots a fresh server, creates an admin and
library, waits for scan, reads an exact ranged direct-play response, starts
software HLS, drives a control hold and resume, sends Ctrl-C, and refuses any
leftover ffmpeg/ffprobe process. Register a real Forgejo runner before adding
the workflow that invokes it; the runner fleet contract intentionally rejects
an unschedulable label set. Retain both server logs with the eventual receipt.
Do not replace that receipt with a cross-compile claim or put it in ordinary
fan-out without the required runner.

| Profile | Intended use | Additional evidence |
|---|---|---|
| `commit` | Pre-commit and ordinary local work | Mandatory Rust/catalog baseline; shared API wire check; web syntax, contrast, golden, and accessibility when affected |
| `ci` | Main-bound PRs and `main` | Ordinary PRs scope to the diff; `effort/**` and `integration/*-into-main` qualification PRs plus push events enable every surface. Task PRs into `effort/**` use the separate compile-only workflow |
| `full` | Before a risky merge or release | Browser playback; both native-client suites; Android device tests when an explicit disposable device is selected; container startup/restart |
| `nightly` | Scheduled deep regression search | Exhaustive playback and restart matrix; interrupted-production recovery; resource bounds; all runnable full checks; a gating 15-minute PGS parser fuzz campaign; report-only mutation sampling over Rust files changed in the last seven days |

The `commit` profile permits explicitly optional checks to skip when a laptop
lacks their tooling. The skip is printed and recorded; it is not reported as a
pass. `--strict` turns missing tools or files into failures for checks selected
on that platform. A platform mismatch remains a skip because Linux cannot run
XCTest, regardless of strictness.

CI fetches full Git history and selects from the pull-request base. The main
workflow runs mobile release hygiene when applicable, plus the history audit,
catalog and validation unit tests, and operations contracts. The effort
workflow keeps the latter three policy checks but defers mobile release
versioning until final qualification.

Mobile release hygiene reads only the checked-out tree. Both apps' store
build number is derived at build time by `scripts/build-number` — the
first-parent commit count of the `main` commit a build is based on — so there
is no stored counter to compare against a base or a merge target. The check is
that both marketing versions equal the workspace version, that
`CURRENT_PROJECT_VERSION` stays the fixed placeholder `1`, that both Apple
targets stamp `CFBundleVersion` from `scripts/build-number`, and that
`build.gradle.kts` assigns `versionCode` from it rather than from a literal.
Every expensive fan-out job in the main CI workflow waits for that preflight.
A documentation-only pull request stops after those executable documentation
contracts; it does not compile the Rust workspace or provision browsers and
native-client environments. A documentation change may include
`validation/regressions.d/**` and keep this lane because those entries are
consumed only by the history audit that preflight already runs; selector code and
`validation/points.toml` still take the executable-change lane.

For executable changes, the portable Rust and focused Linux contracts remain
one baseline job. Browser layout, Android JVM, Apple simulator, Android device,
release-build, and container checks run as parallel jobs only when the diff can
affect their contracts. Ready pull requests run the unit suite in the fast Rust
lane. After the current-head and base gate passes, it publishes the PR gate
badge; the PR lint badge updates when that PR also ran the Rust lane. Coverage
comes from an explicitly enrolled full Forgejo run on `main`. First dispatch
[sharing-restart-native.yml](../.forgejo/workflows/sharing-restart-native.yml)
on `main` and let it pass. Then dispatch
[ci.yml](../.forgejo/workflows/ci.yml) at the same commit with
`measure_coverage=true` and that commit as `coverage_main_sha`. An unmerged
promotion head cannot be measured, because the native run is admitted only
from `main`. The bounded coverage
job replaces the usual workspace unit invocation and VOD restart tests in
that run and covers the ignored sharing suites, except the daemon restart test
that the native run supplies, and the remaining augmented suites. The
existing Store shards, schema lineage and daemon test jobs contribute their
own profiles. The final job unions executable and hit lines across those
reports. Formatting, Clippy, doctests and ordinary requested PR tests keep
their normal build flags.

The coverage job retains its line report and receipt as Forgejo artifacts.
After merge, [coverage.yml](../.forgejo/workflows/coverage.yml) checks the
qualification run, the artifact's originating job and the landed Git tree.
Only a complete matching report updates Forgejo's dated badge. The
[build status page](ci/BUILD-STATUS.md) uses the mirrored GitHub SVG. A merge without matching evidence keeps the
previous measurement date. Manually dispatch `coverage.yml` on current
`main` to retry publication without running Rust tests.
[CI_TEST_OVERHAUL_PLAN.md](ci/CI_TEST_OVERHAUL_PLAN.md)
records the measured failure history and the remaining suite-splitting,
invalidation, rebase-evidence, and telemetry milestones.

The impact graph selects browser and native unit suites. Explicit path owners
select the narrower environment checks: Android application and build files
justify an emulator; root Cargo manifests and the pinned toolchain justify
cross-target release builds; image, Compose, runtime configuration, and
lifecycle files justify the container smoke test. Ordinary `crates/**`
changes run the fast Rust lane, plus the four cluster verdicts when they touch a
cluster contract. CI routing changes deliberately run those same four Rust
lanes and the static workflow contracts, not every unrelated platform. Final
effort qualification, main pushes, tags, merge-group events when enabled, and
the nightly workflow retain the full fan-out before release.

One routing path is judged by content rather than by name. The replicated
Store lane costs 26-29 minutes, and forcing it on every `validation/points.toml`
edit charged that to diffs that could not have affected it: three of the four
pull requests that took a full `ci` run in a four-day sample selected the lane
by the routing rule alone rather than by touching cluster code. When
`validation/points.toml` is the **only** routing path a diff touches, the lane
is now forced only if the catalog edit could actually hide it — that is, if
between the base revision and the working tree the edit changed the `paths` or
`checks` list of `cluster.auth`, `cluster.membership`, or `cluster.page-reads`,
added or removed one of those points, or changed any field of the `cluster-auth`
check. Those are exactly the fields `resolve_scope` reads to select the lane, so
an edit that changes none of them cannot suppress cluster evidence. A `contract`
string is prose that documents a point rather than selecting it, and editing one
no longer buys a half-hour job. Removing a path from `cluster.auth` still runs
the lane, because that is precisely the suppression the routing rule exists to
catch.

Everything else about the rule is unchanged. The Rust gate stays forced for
every routing path, `validation/points.toml` included. A diff that also touches
`ci.yml`, `effort-ci.yml`, `lint.yml`, `validation/ci_scope.py`, or
`validation/runner.py` still forces the cluster lane unconditionally: a change
to the job graph or to selection itself is not reducible to a catalog
comparison. The comparison fails open in the same direction as the rest of
scope selection and more loudly — an unreadable base blob, a base or working
catalog that will not parse, an unexpected shape, or any other exception prints
one `ci-scope:` line to stderr and enables the lane. That asymmetry is
deliberate: a wasted half hour is recoverable, and silently dropped cluster
evidence is not.

`Main promotion gate` waits for every selected main-workflow job and accepts an
unselected job only when Forgejo records it as skipped. An effort qualification
is stricter: scope enables every surface and the qualification writer refuses
any result other than `success`. `Effort development gate` separately waits
for policy plus every affected compile/static job. Configure only those two
aggregates in Forgejo branch protection: `Main promotion gate` on
`main`, and `Effort development gate` on `effort/**`. Individual jobs remain
visible evidence but do not become permanent branch rules. Pushes and tags
enable all surfaces, and an absent or invalid
pull-request base also enables all jobs. Impact optimization therefore fails
open: a bad diff base costs time; it never suppresses tests. The scheduled
workflow still runs the `nightly` profile.

### Runner boundary — every workflow is local

Every `runs-on` declaration includes `self-hosted` and the exact lab capability
labels it needs. There is no hosted-runner switch or automatic fallback. A
missing local capability therefore leaves a visible queued job instead of
moving trusted repository code to an external execution boundary.

The one exception is not CI: `.github/workflows/github-release.yml` runs only
on the public GitHub mirror, on GitHub-hosted runners, to build the release
downloads ([RELEASING.md](RELEASING.md) "GitHub release downloads"). Every one
of its jobs is gated on `github.server_url`, so Forgejo skips it without a
runner, and `test_github_only_workflows_never_reach_the_fleet` holds it to
that; the self-hosted contracts exempt exactly that file.

### The runner roster — a label is a claim about a machine

[`validation/runner-fleet.toml`](../validation/runner-fleet.toml) lists every
self-hosted runner registered to this repository, the physical host it sits on,
and the labels it carries. It mirrors `pjunod/ansible`'s
`github-runners/inventory/` plus the two hand-registered ARM64 laptop VMs, and
it must be updated in the same change that changes the fleet — a roster that
has drifted from reality proves nothing.

It exists because a `runs-on` naming a label nothing carries is not an error
Forgejo reports. The job queues, indefinitely, and is eventually cancelled
having never started. That failure has happened twice here: the required Store
lane spent a day at 45 attempts, 15 started and 27 cancelled while queued with
waits reaching 234 minutes, because exactly one runner carried `ci-store`; and
`store-shards.yml` pinned a shard to `ci-store-shard-1`, a label the fleet has
never had, which would have parked every pull request the moment the
accelerated path became required.

`make operations-check` now parses every `runs-on` in every file under
`.github/workflows/` — new files included, automatically — and fails when a
self-hosted label set no rostered runner can satisfy appears. So **adding a
label to a workflow means adding it to a runner first**: change the ansible
inventory, apply it, then add the runner to the roster in the change that
teaches a workflow to ask for it.

The roster also carries two invariants the same check enforces. `ci-store` and
`ci-topology` each select a three-voter hiqlite test, so at most one runner per
physical host may carry either, and neither may sit on a production Cinema
voter. Two heavy replicated-cluster runs on one loaded host is the quorum flake
that produced the artwork-fence failures.

Today that means three `ci-store` slots — `gha-lab1-general-01` on `lab1`,
`gha-lab5-general-02` on `lab5` and `gha-lab2-android-01` on `lab2` — and
one `ci-topology` slot on `gha-lab5-general-01`.

The Store shards no longer need a slot each: `store-shards.yml` builds the
test binary once on a `ci-nonvoter-store` slot and runs each shard in a fresh
one-job CI Fleet Firecracker VM (2 vCPU / 5 GiB; the container gets 2 CPUs and
3 GiB, and two whole CPUs is the floor below which a three-voter startup times
out) on a non-voter slot that the fleet's Store policy lists. The slot's
budget is what keeps several shards on one machine from oversubscribing it.
The worked example below is from when the
shard count was bounded by the slots.

#### A runner is not a slot until the lane passes on it

`gha-lab2-android-01` was made the third slot on 2026-09-02 and immediately
failed `replicated Store contracts (legacy)` three runs in a row — 2840, 2842
and 2845 — about twelve seconds into each job, before compiling anything:

```text
warning: failed to write cache, path: /home/runner/.cargo/registry/index/
index.crates.io-1949cf8c6b5b557f/.cache/as/yn/async-trait,
error: Permission denied (os error 13)
Permission denied (os error 13)
##[error]Process completed with exit code 2.
```

`gha-lab1-general-01` (run 2838) and `gha-lab5-general-02` (run 2837) ran the
same lane green in the same hour, so it was the host and not the lane. The
label was revoked, and the shard count had to drop with it — the roster edit
alone, with the workflow still asking for three shards, failed preflight with
`2 not greater than or equal to 3: the Store shard count exceeds the number of
ci-store slots`. That is the bound working: a fleet that loses a slot cannot
leave an unschedulable shard behind.

The cause was on the guest: `/home/runner/.cargo` was owned `root:root` and
`/home/runner/.cargo/registry` did not exist, because the runner role seeds
only the `bin` subdirectory and leaves the root-owned parent alone. Both are now
`runner:runner`, matching the actions-runner service user (uid 1000, gid 1001).

The label came back only after the lane was proved **on that exact runner**:
run 2840 attempt 3 was re-run while both other slots were busy so it had to
land there, and it passed in 27.9 minutes — in family with
`gha-lab1-general-01` (25.7–29.1 min) and `gha-lab5-general-02` (21.8–22.7
min). An ownership fix, a successful write probe and a convincing explanation
are not together evidence that a 27-minute three-voter hiqlite test will run on
a machine. One green run of that test is. **Add a `ci-store` label, then prove
it, then raise `SHARD_COUNT` — in that order.**

### Execution mode — fail-safe rollout without renaming the gate

`CI_EXECUTION_MODE` controls how eligible heavyweight lanes execute. It accepts
`legacy`, `shadow`, or `accelerated`; an unset or unknown value resolves to
`legacy`. In legacy mode the complete Store command is required and shards are
not scheduled. In shadow mode the complete command remains required while the
shard graph records comparison evidence through a separate reusable-workflow
call that no required job depends on; an offline shadow runner therefore cannot
delay the Store verdict or promotion gate. In accelerated mode the
verified shard union becomes required and the legacy job is skipped. The
stable `replicated Store contracts` verdict translates those internal results,
so branch rules and the promotion gate never depend on rollout-only job names.

```bash
scripts/ci-execution-mode status
scripts/ci-execution-mode legacy
scripts/ci-execution-mode shadow
scripts/ci-execution-mode accelerated
```

Changing the mode affects only new runs. The Store lane fans out to one shard
per `ci-store` slot — three today — and every shard selects the same label set
the legacy lane and the weekly backstop already use, so the sharded path
schedules on verified non-voter hosts rather than waiting on a label nobody has
assigned. Two is the floor `validation/store_shard.py` enforces, so the count
tracks the fleet up and down without ever collapsing into a single unsharded
job wearing the sharded lane's name.

Three shards on three slots trades throughput for latency, and it is worth
being clear which. One pull request's Store lane should finish in a fraction of
its present 22–29 minutes, but it occupies the whole `ci-store` pool while it
does; with several pull requests in flight the shards interleave as slots free
and aggregate throughput is roughly unchanged. The sharded lane has never run,
so the per-shard figure is unmeasured — and each shard builds its own test
binary, a fixed cost sharding does not divide. Rehearse with
`workflow_dispatch` and read the real numbers before flipping the variable. The weekly `replicated Store backstop` workflow is
unsharded in every mode and remains the assignment-independent safety net.

Prove the sharded path before flipping the variable, not after. `replicated
Store shards` accepts `workflow_dispatch` with an `execution-mode` input that
defaults to `shadow`, so a manual run exercises the same jobs on the same fleet
while `continue-on-error` keeps the result advisory:

```bash
# Forgejo → plurx → Actions → replicated Store shards → Run workflow
# Set execution-mode to shadow.
```

The dispatch entry point is only visible once the workflow is on the default
branch. A rehearsal that schedules, shards, and produces an aggregate receipt
is what earns `scripts/ci-execution-mode accelerated`; it is not a substitute
for the shadow campaign, only the cheapest way to find out whether the graph
can run at all.

Eligible packaging changes require both rows of the `package_smoke` matrix.
The arm64 row selects the self-hosted Linux/ARM64 `ci-arm64` VM pool. It proves
both the kernel and Docker engine are native `aarch64`, then performs the same exact-candidate binary
export, runtime-only image build, identity checks, health probe, and stop/start
smoke as amd64 without QEMU. Its manifest and digests are retained as required
qualification evidence, and `Main promotion gate` depends directly on the
complete matrix.

At least one `ci-arm64` VM must therefore remain online for self-hosted
qualification. The ARM package row and the Apple tests run on the same laptop
and are not serialized: Forgejo enforces a concurrency group on a run, not on
a job, so the job-level group they used to name never held one back
([RUST-TOOLCHAIN-IMAGE.md](ci/RUST-TOOLCHAIN-IMAGE.md)). The package build
takes its Rust toolchain from a digest-pinned image in the fleet registry
and downloads no compiler.

Persistent lab runners verify their pinned ffmpeg, Playwright, XcodeGen, KVM,
and cross-compiler dependencies but do not mutate themselves; Ansible remains
the source of truth for installed toolchains.

### Which ffmpeg the profiles assume

The ready-PR fast Rust gate retains **ffmpeg 6** in its Ubuntu 24.04 job
container. It runs `make unit`, including the live session test in
`crates/plurxd-media-core/src/transcode/tests/chunk_05.rs`: the ahead-window and
suspend-resume assertions run on a build that honours
`-readrate_initial_burst`, rather than being skipped on ffmpeg 8. The nightly
deep-validation lane also remains on its `ffmpeg-6` runner label.

The four full-sweep jobs in `ci.yml` — `check`, `cluster_daemon`, `web_layout`
and `vod_web` — use one digest-pinned CI container built from the
Dockerfile's `runtime-assets` stage. That stage supplies the same
`jellyfin-ffmpeg8` package as the shipped image; its CI layer adds the pinned
Rust 1.97.1 toolchain, Node 22, and Playwright/Chromium. Both the daemon's
`PLURX_FFMPEG` and shell-invoked `ffmpeg` resolve to the Jellyfin binary.
The container image is built and published before its immutable digest is
written into the workflow; a missing image is not a runner capability label.
`./.github/actions/ffmpeg` records the resolved executable, banner and apt
package in the job summary, and refuses any major other than the job's one
declared major.

This is a deliberate choice rather than an inherited default, because the two do
not agree. **ffmpeg 8 declares `-readrate_initial_burst` and then ignores it**,
which costs the copy path its startup burst — the burst-then-hold behaviour
[PLAYBACK.md](PLAYBACK.md) promises — with no warning, because the capability
probe sees the option advertised. That is [#380](https://github.com/pjunod/plurx/issues/380),
and the plurxd side of it is #386. Before this pin, no CI job had ever run
ffmpeg 8; the gate was green by accident of whichever image `ubuntu-latest`
resolved to that week, and a promotion past 24.04 would have turned `main` red
in one silent step with no diff to blame.

Weekly release readiness builds the candidate's CI tooling on the media
stage selected by release publication and runs the strict CI catalog by the
resulting immutable image ID. For amd64 sources with the audited package
export, it builds that export and inherits `runtime-assets-dolby-amd64`;
otherwise it inherits `runtime-assets`. The production Dockerfile is unchanged.
The audited runtime's system ELF hashes must still match after adding CI tools.
It checks both the daemon's explicit FFmpeg/ffprobe paths and bare shell resolution before executing any checks;
a host's installed FFmpeg is never used as release-readiness evidence.

The nightly `ffmpeg8-pacing` job remains a separate capability contract on
Ubuntu 26.04's distro ffmpeg 8. It is not a substitute for the full-sweep
jobs on the shipped Jellyfin build: the two builds can differ despite sharing
a major. `tests/operations/test_contracts.py` enforces the two-major
arrangement, the full-sweep image digest, and the retained fast-lane
`make unit` coverage.

### Base syncs — convention keeps the qualified tree current

The private repository's current account plan does not expose branch
protection or rulesets, so GitHub cannot require an up-to-date head. Before
final qualification, merge `main` **into** the shared effort branch. Never
rebase that branch: rewriting every integrated task commit creates avoidable
review and recovery work.

`Main promotion gate` tests the Forgejo candidate tree at the base current when
the run starts and records that exact tree. Immediately before it writes a
qualification receipt, it fetches the live head and base refs and compares
both with the event-time SHAs. If either moved, the finished run remains useful
diagnostic evidence but cannot issue a current-candidate success receipt. The
operator merges current `main` into the effort and qualifies again. This is
presently the "pretty please" rule: Paul controls every merge and does not
merge a pending, red, or stale candidate. If strict branch protection becomes
available, the same aggregate becomes the one required status check without
changing the workflow contract.

## Load-sensitive cluster checks — a timeout is not a verdict

One check drives real replicated infrastructure rather than a library, so the
host it runs on is part of the experiment:

| Check | Point | What the host can change |
|---|---|---|
| `hiqlite-vendor-clippy` (`make hiqlite-vendor-clippy`) | `cluster.auth` | Compiles the excluded vendored Hiqlite production snapshot-transport matrix with warnings denied. It runs in the effort Rust compile job and the main topology job, so a vendored refactor cannot bypass Clippy merely because the crate is outside the root workspace. |
| `cluster-auth` (`make cluster-check`) | `cluster.auth` · `persistence.upgrades` | Three voters run as separate processes and every call carries a three-second per-operation deadline (`STORE_TIMEOUT` in `crates/plurx-core/src/store/hiqlite.rs`). Under a full `make validate` those voters compete with every other check for the same cores, and that deadline is reachable by scheduling pressure alone |

The catalog gives this aggregate check a 3,600-second outer budget. That budget
covers the cold vendor builds, the serial replicated-store sweep, the live
topology workloads, and the daemon activation tests that `make cluster-check`
contains. It does not relax any production operation deadline. A 1,800-second
outer budget was too small on a loaded development host: the durable-store and
topology contracts completed successfully, but the runner terminated the
following activation suite partway through. The activation suite then passed
7/7 in isolation in 73.83 seconds on the same candidate.
On POSIX, the runner first proves that its process census is available, then
starts every check in a new session. If the outer budget expires, one bounded
cleanup deadline covers discovery, termination, direct-shell reap, and output
EOF; half of its remaining time is reserved for final kill, reap, and proof.
The runner immediately stops the root process group, discovers both the
launch session and retained-parent child sessions, stops newly observed groups
until a complete stopped closure is confirmed unchanged by two subsequent
censuses, and sends `SIGKILL`
deepest-first without resuming the tree. A bounded post-kill census then proves
that every recorded live process identity disappeared; zombies are accepted as
non-executable and left to their owning system reaper. The runner reaps only
its owned shell and does not claim to reap grandchildren. Exit 124 is recorded
only when the closure, kill, live-identity proof, reap, and output drain all
succeed. Census, convergence, signal, reap, identity, or EOF failure aborts
validation as an infrastructure error. Linux uses a bounded `ps` enumeration,
then binds each candidate to the parent, group, session, state, and
boot-relative start ticks read atomically from `/proc/<pid>/stat`. The initial
anchored root-group stop is numeric; Linux stops discovered child identities
and performs every final kill through pidfds, never through a reusable numeric
group at final teardown. Darwin preserves a stable PID/start identity across
ordinary parent or state changes, retries relevant group/session ambiguity,
commits a numeric group only after a matching stopped identity is observed,
and refuses to signal a final group containing an unowned identity. Every
group for which a stop was attempted remains in the final cleanup ledger even
when its confirming census fails. A detected unowned stopped replacement
aborts with an explicit warning that operator recovery may be required; it
never becomes a timeout verdict. Darwin's unavoidable
census-to-signal interval is accepted only under this trusted-host contract;
it is not pidfd-grade containment against hostile PID churn. Windows uses
bounded `taskkill /T /F`, and every launch error, nonzero, timed-out, or
incomplete result likewise aborts instead of producing a timeout verdict.

The final fallback also kills the still-owned root process group, never just
the shell PID. This matters when the census itself fails after the initial
`SIGSTOP`: killing only the shell abandons any stopped same-group child under
PID 1. The root group is safe to address here because `_run_shell` created it
as a new session and its unreaped live leader still owns that numeric identity.
The Linux-only regression injects this exact census failure, binds fixture
identities through `/proc` start ticks and pidfds, and requires the child PID
to be gone or non-executable before the test returns. The media1 incident and its
process-to-run correlation are recorded in
[MEDIA1-RUNNER-ORPHANED-PROCESSES.md](ci/MEDIA1-RUNNER-ORPHANED-PROCESSES.md).

This is ownership for trusted validation checks, not containment for hostile
code. A check may create process groups and sessions, but every live child
session must retain a parent in the check tree. Checks must not double-fork,
daemonize, deliberately orphan a child session, or launch an unowned host
service. A harness that needs background service behavior must retain and reap
its controller or use its own kernel/container ownership boundary. The current
cluster controller's separate process group and the decoder probe's retained
`setsid()` child obey this contract; arbitrary detached-session containment is
not claimed on Darwin.

**What a timeout there means.** `Database("replicated store operation timed out")`
is the host reporting that it could not finish an operation in three seconds.
It is not durable-state evidence in either direction: nothing was proved and
nothing was found broken. The production deadline stays at three seconds
because it is a server safety bound, so the suite absorbs load by re-attempting
a deadlined step from a reset target instead of by relaxing it.

**Why this check reaches that deadline before the others do.** The import
contract and the production bound push against each other by design. The
byte-budget transaction builder (#282) sizes every transaction as close to the
WAL payload capacity as it can, because a transaction that stays comfortably
small would not prove the bound it exists to prove. Maximising the payload also
maximises how long one replicated operation takes, so this check spends most of
its time on operations deliberately sized to sit near the three-second ceiling.
That is not only a test-harness concern: a real library import on a busy server
runs the same builder against the same fixed bound, so an operator seeing this
timeout in production is seeing the same interaction, not a different bug.

**How to tell it from a real regression.** The failures look different at the
client, and the check now says which of these three it saw:

- A **replicated deadline** names itself, states that the bound was neither
  proved nor violated, and points back at this section. Rerun `make
  cluster-check` alone on an idle machine; it takes about ten seconds.
- A **durable-state or size violation** carries the contract's own verdict.
  An oversized Raft transaction, for example, is refused by `hiqlite-wal` in
  the leader (`` `data` length must not exceed `wal_size` ``) and reaches the
  client as `ClientWriteError: panicked` — a byte comparison that reports
  identically on an idle and a saturated host.
- A deadline whose voter then **fails a consistent readiness read** is treated
  as the violation, not as load: a busy voter still answers that probe, while
  a leader killed by an oversized transaction does not.

Never re-diagnose a red `cluster-auth` from elapsed time. Read which of those
three the failure text claims, and reproduce it in isolation before treating it
as a durable-state regression.

### A live process without quorum is not ready to serve mutable media

`cargo run --locked -p plurx-cluster-check -- serving-partition` starts three
real voters plus a distinct serving process. Raw TCP cut-points isolate only
the serving process's remote Hiqlite client; the controller retains direct
access to every voter. The retained contract requires:

- with every cut-point enabled, leadership moves to another voter, the prior
  one-second authority lease ages out, and media admission recovers through a
  different member of the original configured proxy pool;
- closing an already-authenticated watermark stream through the first proxy
  advances that DB stream's pool cursor and obtains a later quorum watermark
  while the first proxy remains unavailable;
- `/healthz` remains 200 while `/readyz` changes to 503 from the expired
  production quorum watermark;
- mutable HLS capability traffic changes to a topology-free 503 with
  `Retry-After: 1`;
- the serving process reaps its live media child without another Store call;
- the intact voter majority commits a write and every voter process observes
  it from its own local replica during the serving partition; and
- restoring the cut-points returns readiness and capability traffic to 200;
  a newly admitted media child is then fenced by a second cut, proving proxy
  reconnect cannot escape the same boundary.

The proof compiles the daemon's `serving_fence.rs` directly. A harness-only
boolean would show that the test can notice its own partition, not that the
production readiness and teardown authority does.

The distinct process has no local Raft replica. Its monitor therefore renews
only the bounded quorum authority proof: it neither polls a remote management
metrics endpoint nor fabricates an applied index or apply-lag value. This mode
may gate serving readiness but is never eligible for bounded replica reads.

### A busy port is not an un-migrated store

A voter's raft and API ports are chosen by binding port zero, reading the
port, and releasing the listener. Nothing holds them: the process that binds
them for real is a child started afterwards, and hiqlite binds its own sockets
from an address string, so there is no listener to hand over. Under
gate-parallel load another process can claim one of those ports in between,
and that is an environment fact rather than durable-state evidence.

It used not to read as one. hiqlite serves both listeners from detached
`tokio::spawn` tasks that `.unwrap()` the serve future
(`hiqlite-0.14.0/src/start.rs:148` and `:231`), so a losing bind panicked a
background task and nothing else: `start_node` had already returned `Ok`,
`wait_until_healthy_db` probes only the *local* database, and the voter
announced readiness with a dead listener. The collision then surfaced as
whatever the crippled voter failed at next:

| Port lost | What the gate used to print |
|---|---|
| raft | `no such table: cluster_meta` — a linearizable read reaching a state machine that never applied the schema batch, which is exactly what a genuinely un-migrated store looks like |
| API | `replicated store operation timed out`, then `auth store has not been opened` |

Both of those are contract verdicts, and the first is a serious one. Neither
was true. A voter now proves both of its listeners accept before it announces
readiness, and a bind failure is reported as `port collision: …` and stops the
voter, so a busy port cannot go on to be reported as durable-state damage.
Cluster starts reallocate their ports up to five times on that classification
and on nothing else — see `is_port_collision` and `with_port_retry` in
`crates/plurx-cluster-check/src/lib.rs`.

**How to tell them apart.** Read the verdict, never the elapsed time. A `port
collision:` failure names the loopback address that collided and means nothing
was proved; rerun the check alone. Anything else is the contract's own answer
and is reproducible on an idle host. Note that the API-port case above shares
its `replicated store operation timed out` text with an ordinary replicated
deadline — the difference is that a collision now says so first, so a timeout
arriving on its own is still the deadline it has always been.

### PortReservation — the listener is held until the voter starts

The residual race between `allocate_nodes` (which binds, reads the port, and
releases the listener) and the child process binding the same port from its
address string cannot be eliminated on a general OS: the child is a separate
process, and there is no mechanism to hand a listening socket across
`Command::spawn`. The race is made as short as possible in two ways:

1. **`PortReservation`** (`crates/plurx-cluster-check/src/lib.rs`, added for
   issue #381). `allocate_nodes` now returns a `PortReservation` whose
   listeners are held alive until the caller consumes it. The site that starts
   the child process — `ClusterProcesses::start` — holds the reservation
   through the `NodeSpec` construction and drops it immediately before
   spawning, so the window between "port released" and "child binds" is the
   narrowest possible sequence of `drop` + `Command::spawn`.
2. **`start_cluster_with_port_retry`** wraps every start in `with_port_retry`,
   which retries the entire allocation up to five times on `is_port_collision`
   and on nothing else. A collision on a transiently occupied port is
   self-healing; a collision on a permanently held port fails with a message
   naming the collision, never a durable-state verdict.

The two mechanisms are complementary: `PortReservation` closes the window as
far as the OS allows, and the retry loop answers any collision that still
manages to slip through before the child binds.

### Previous instances of the same defect shape

This is the fourth issue whose root cause is a check that cannot tell its
environment from the contract it asserts:

- #315: benchmark wall clock reported as a performance regression.
- #368: replicated deadline reported as a WAL-size violation.
- #374: data-directory lock reported as a second daemon.
- #381: port collision reported as an un-migrated store (this issue).

## The UI golden — a saved answer key, not a magic test

“Golden” is testing jargon for a reviewed, known-good output saved in the
repository. The test makes the same output from the current application and
compares the two:

```text
known-good UI structure ──▶ tests/ui-structure.golden
current UI structure    ──▶ target/ui-baseline/structure.txt
                                      │
                    same ── pass ◀────┴────▶ different ── fail + readable diff
```

In Cinema, the committed golden is **not a screenshot**. For every supported
layout, route, and viewport, it records portable structural facts:

- which DOM shapes and accessibility states exist, and how many;
- the keyboard tab order;
- the API method and path calls made while rendering; and
- the registered layouts and the surfaces on which they are allowed.

The same browser pass also fails on deterministic accessibility defects:
duplicate IDs, broken ARIA references, unnamed interactive controls, and
images with no `alt` contract. Those rules are direct assertions, not saved in
the golden; the golden preserves the larger structure and keyboard/request
behavior after those assertions pass.

It deliberately excludes pixels, timestamps, local paths, and arbitrary page
text. Pixel rendering changes with the browser, fonts, and machine, so
screenshots and their hashes stay under `target/ui-baseline/` for optional
same-machine before/after comparison. They are never the committed golden.

The golden is needed because the web app is generated in the browser from one
large embedded HTML/JavaScript file. Rust can compile and pass its tests while
a class, `aria-disabled`, tab stop, route request, or entire JavaScript-rendered
screen has changed. The saved answer key gives those browser-visible contracts
something automatic to compare against. It is not required by the validation
framework in general; it is evidence for the `web.experience` functionality
point specifically.

There are two legitimate outcomes when `make ui-check` reports drift:

| What happened | What to do |
|---|---|
| The UI change was accidental | Fix the UI and rerun `make ui-check` |
| The UI change was intentional | Run `make ui-golden`, inspect the golden diff, then commit it with the UI change |

Never regenerate the golden merely to make a failure disappear. Rewriting the
expected answer without reviewing the diff turns the check into an automatic
approval of whatever the application did.

The repository contains the activated `tests/ui-structure.golden`: 130
captures — five registered layouts, thirteen routes, desktop and mobile
viewports. Registering a layout adds its captures and its registry line, so a
new layout is an intentional change that needs `make ui-golden`. A check
rebuilds `plurxd` first so it cannot accidentally serve an old embedded web
app, then runs a real browser sweep. It needs Python Playwright with Chromium,
`ffmpeg`, and a buildable `plurxd`; expect it to take minutes rather than
seconds. The generated player media includes a synthetic audio track so the
browser exercises a real media timeline, but validation browsers always launch
with host output muted and operating-system media-key integration disabled.
Audio is still decoded and selectable; the gate neither sounds the workstation
speakers nor claims macOS Now Playing.

```bash
make ui-golden          # capture the current reviewed UI as the answer key
git diff -- tests/ui-structure.golden
make ui-check           # prove a fresh capture matches it
```

`make ui-golden` is only for an intentional reviewed UI change. Ordinary local
and CI runs use `make ui-check`; they never rewrite their own expected answer.

## Run it — plan first when the impact is surprising

```bash
scripts/validate list                                      # inventory every point
scripts/validate lint                                      # schema + path coverage
scripts/validate plan --profile commit --staged            # explain a staged change
scripts/validate run --profile commit --staged             # what the hook runs
scripts/validate run --profile full --point playback.pipeline
make validate-help                                         # Makefile-oriented guide
make validate-plan                                         # staged plan, no checks
make validate-staged                                       # staged commit profile
make validate                                              # commit profile, every point
make validate-full                                         # every runnable deep check
make validate-nightly                                      # exhaustive scheduled tier
make history-check                                         # every past fix has evidence
make operations-check                                      # deploy/CI/ship contracts
```

**How to read the plan:** `because path:...` is a direct match;
`because consumer:...` was pulled downstream from a changed provider. “No check in
this profile” means the contract is known but its evidence belongs to a deeper
or platform-specific profile. It does not mean the point passed.

**How to read the result:** `passed` means the command returned zero · `failed`
means the command or a required prerequisite failed · `skipped` names an
unavailable tool, file, platform, or explicit skip variable. Point status in
`report.json` is `passed` · `failed` · `partial` · `not-covered` · `not-run`.
Only executed evidence earns `passed`.

Install the pre-commit hook once:

```bash
make hooks        # installs scripts/pre-commit and scripts/pre-push (paperwork)
```

The hook deliberately runs only `make precommit-check`: validation-catalog
lint, Rust formatting and Clippy, and embedded JavaScript syntax. It does not
run tests, history or operations audits, or point-specific checks. Run
`make validate-staged` explicitly when you need evidence selected from the
staged diff.

## Behavior fixes — prove the test distinguishes the correction

A corrective pull request should leave behind at least one test that passes on
the pull request and fails when only the production correction is restored from
the base tree. `scripts/prove-fix` performs both runs inside a disposable local
clone; it never rewrites the checkout in which it was invoked.

```bash
# Rust: filter one retained test and restore one or more production files.
scripts/prove-fix origin/main repaired_case crates/plurxd/src/example.rs

# Swift: use the same protocol on macOS with the shared simulator suite.
scripts/prove-fix --command 'make apple-test' origin/main - \
  clients/apple/Sources/PlayerView.swift
```

Both proof runs compile into an isolated cargo target directory, never the one
an ordinary `cargo` or `make validate` invocation uses. This is mandatory, not a
convenience: the second run compiles reverted source, and cargo's freshness
check is mtime-based, so a shared target directory leaves the pre-fix artifact
newer than the corrected checkout and the next gate silently reuses it. The
isolated directory is a sibling of the inherited `CARGO_TARGET_DIR`
(`<dir>-prove-fix`), so proofs still reuse each other's dependency builds and
pay one cold workspace build rather than one per invocation; with no inherited
value it is a directory inside the disposable clone, matching what cargo would
have done anyway. `tests/validation/test_prove_fix.py` asserts the isolation so
a refactor cannot quietly reintroduce the sharing.

The first run must be green. The second run must be red after the named
production paths are taken from the base revision. A test that stays green is
evidence that the patch touched a test, not that the test protects the fix.
Pull requests may opt into the first-month report-only CI job with the
`fixes-behavior` label. It applies the protocol to changed Rust production
files and writes the result to the job summary; Swift uses the documented
manual command because Linux cannot run XCTest.

Corrective client commits also add or update a row in
[`tests/client-fixes.toml`](../tests/client-fixes.toml). Each row binds the
commit to a current production symbol and a current test symbol. Removing or
renaming either anchor fails the validation inventory. This is deliberately
stronger than accepting any test edit in the same commit: an unrelated test
cannot satisfy the post-review history policy.

The scheduled workflow adds a second, exploratory layer. `cargo-mutants` is
limited to Rust files changed in the previous seven days, gives each mutation
300 seconds, and has a 60-minute job cap. Its report is uploaded from
`target/mutants`; surviving mutants are summarized but do not fail the nightly
workflow during the first signal-gathering month.

## Historical fixes — every scar names the check that guards it

Path ownership answers which promise a change can affect; it does not prove
that the checks reproduce bugs already encountered. `make history-check`
closes that gap by walking every non-merge corrective commit reachable from
`HEAD`—including conventional `fix` commits, plain-English correction verbs,
compatibility corrections, and `perf` fixes—and requiring one of two forms of
evidence:

- for older commits, the fixing commit added or changed a surviving test or assertion;
- for client corrections after the review baseline, a client-fix anchor names
  the production-to-test relationship;
- for other runtime corrections after that baseline, an explicit regression
  mapping or anchor names the current evidence; or
- a fragment in [`validation/regressions.d/`](../validation/regressions.d)
  explicitly maps the commit to a current functionality point and runnable
  check.

The explicit mapping is for checks whose evidence lives outside the fixing
patch: both Apple platforms compiling, a real container completing its
non-root lifecycle, the browser playback matrix, or the UI structural sweep.
It is not an exemption. Unknown commits, checks, and points fail; duplicate
claims fail; and a new corrective commit with neither a test nor a mapping
fails the baseline.

### A moved file keeps its history: `validation/moves.toml`

The audit maps a corrective commit to points by the paths it touched, as the
commit spelled them, with no rename detection. A move therefore took a fix's
points away: before the move table, a slice of the plurxd crate split kept
every moved file's former path in `points.toml` (and in
`allow_unmatched_globs`) by hand, and a missed one went unseen unless a ledger
row's points stopped intersecting.

[`validation/moves.toml`](../validation/moves.toml) records where files went.
The audit matches each path under its own spelling and under the one the table
resolves it to (following chains and folder moves), and a test the commit
added is still found in the file where it lives now. So `points.toml` names
only current paths. The table is fail-closed: a path under its `watch` globs
that a corrective commit touched and that the tree no longer has must be
moved to a path the tree has, or retired with a reason; otherwise the audit
fails, naming the path and the first commit that touched it. Paths already
gone at the table's `since` commit are outside the rule. In pull request mode
the gap is the change's own, so the move's pull request is what fails.

After a move, let Git propose the rows instead of writing them:

```bash
python3 -m validation.history --record-moves
```

It appends a row for each rename, commit by commit, since `since` (or the
fork point, in a table without one), collapsing chains; a move that already
landed without its rows is found too. Review the rows like any other diff: the
audit judges the table, not the detection, and a file rewritten as it moved
(which rename detection misses) still fails until its row is written by hand.

### A pull request may not take a point away from a fix

The move table is checked by mechanism; the merge-target guard checks the
result. In pull request mode (`--merge-target`, `scripts/paperwork`, the
landing check) every corrective commit the merge target audits must keep every
point it has there. That closes, in one comparison, each way a move could
still drop a fix's evidence: a shim left at the old path while the glob moves
on, a deleted move table, a bumped `since`, a narrowed `watch`, a moved file
retired, or a glob simply dropped. A loss that is meant (the guarded code is
gone) is acknowledged by a reviewed row in `validation/moves.toml`:

```toml
[[acknowledged_point_loss]]
point = "playback.pipeline"
commits = ["45e2da44"]   # omit to acknowledge the point's loss for every commit
reason = "the Windows child supervisor was removed with its tests"
```

The baseline is each commit as the merge target maps it; a fix new in the
change is mapped under the target's catalog and table, and a commit that is no
longer audited at all has lost every point. The rows are a record: every row
the change's history had (its fork point's rows) must stay exactly as it landed
(deleting or rewording one is an error; rows the merge target gained after the
fork are not the change's to keep), and a landed row admits nothing again. A row the change adds is
new, even when a landed row names the same point and commit: that is how a
point restored to a fix and then lost again is acknowledged a second time. A
new row must admit a real loss against the merge target, and a row without
`commits` is only for a point the catalog no longer has. If the merge target cannot be audited, the guard fails
rather than passing what it never compared. Gaining points is never an error.

### One mapping, one file

The mapping ledger is a directory, not a file. Each entry lives in its own
`validation/regressions.d/<first-commit-prefix>-<slug>.toml`, holds exactly one
`[[coverage]]` table, and repeats `version = 1`. The audit loads every `*.toml`
there in file-name order and treats them as one ledger; entry order carries no
meaning.

```toml
# validation/regressions.d/a1b2c3d4-playback-pipeline.toml
version = 1

[[coverage]]
commits = ["a1b2c3d4"]
points = ["playback.pipeline"]
checks = ["rust-gate"]
reason = "One sentence naming the current check that exercises the defect."
```

The file name is not cosmetic. The audit rejects a fragment whose name does not
begin with its own first mapped commit, so two corrective changes can never
choose the same path. That is the whole point of the directory: a single
append-only `validation/regressions.toml` put every new entry at the same
offset, so each merge to `main` conflicted every other open pull request
carrying a mapping — and clearing that conflict with a rebase rewrote the SHAs a
reviewer had pinned an approval to, spending a review cycle on nothing. Adding a
file collides with nothing. The loader refuses to run while a shared
`validation/regressions.toml` exists, so the hotspot cannot come back.

[`validation/regressions.d/README.md`](../validation/regressions.d/README.md)
carries the field-by-field format next to the entries themselves.

### The boundary, and what replaces a fragment past it

A short SHA is a poor key. Rebasing a branch changes it, the fragment has to
be renamed to follow (the file name must begin with its first mapped commit),
and the repository has paid for that in commits that change nothing else:
1,081 of 5,399 non-merge commits at `fad591a4` touch
`validation/regressions.d/`, and 925 fragments now hold 8,069 lines. So past a
**boundary commit**, a corrective change records its regression on the pull
request instead, one line per test:

```text
Regression-Test: crates/plurxd/src/transcode.rs::the_producer_releases_on_late_arrival
```

A repository-relative path and a test name — never a SHA, so a rebase cannot
invalidate it. The line has two carriers and one resolver
(`validation.history.resolve_regression_test`):

- **Before merge**, the pull request description carries it and the fast
  lane's `preflight` runs `python3 -m validation.regression_field`. The lane
  checks out the branch head, not a merge candidate, so the module builds the
  merge candidate's tree with `git merge-tree --write-tree` and judges the
  line there: the path must be a file in that tree and the name a test in it
  (`validation/test_markers.py`). A pull request whose title or any commit is
  `fix(`/`perf(` and that carries no line fails.
- **At merge**, the landing commit's message carries the same lines —
  whoever merges pastes the output of
  `python3 -m validation.regression_field --body-file <description> --landing-lines`
  into it. `make history-check` resolves each line **in that landing
  commit's own tree**; `main` is never force-pushed, so that tree never
  changes under it. The landing commit may be a Forgejo merge
  (`Merge pull request '<title>' (#N) …`), a squash (`<title> (#N)`), or an
  integration branch's `Merge plan/X (#N) at <sha>`.
- **The default merge message.** `.forgejo/default_merge_message/MERGE_TEMPLATE.md`
  keeps Forgejo's own subject line and adds `${PullRequestDescription}` and
  the `Reviewed-on:`/`Reviewed-by:` lines as the body. Forgejo 16 reads it
  from `main`'s tip. The **web** merge form is prefilled with both halves
  and posts both, so a web merge carries every `Regression-Test:` line of
  the description. The **API** merge (`POST …/pulls/<N>/merge`) takes only
  the template's first line when no `MergeTitleField` is given and discards
  its body (`routers/api/v1/repo/pull.go`); only `MergeMessageField` adds a
  body there. An API merge of a corrective pull request must therefore
  still pass the `--landing-lines` output as `MergeMessageField`.
  `tests/validation/test_merge_template.py` renders the template the way
  Forgejo does and runs both landings through the audit.

The pre-merge check is what makes a typo fixable: once a landing commit
exists it cannot be amended, and the only remaining remedy is a permanent row
in [`validation/merge-errata.toml`](../validation/merge-errata.toml).

The boundary lives in that same file as `enforce_after`, and it decides,
**per commit**, which rule applies:

| | at or before the boundary | past the boundary |
|---|---|---|
| Corrective when | the legacy `ISSUE_RE` matches — `fix`, correction verbs, body words | `^(fix\|perf)(\(…\))?[:!]` matches |
| Evidence is | a `validation/regressions.d/` fragment, a client-fix anchor, or a direct test change | resolving `Regression-Test:` lines on the landing commit that brings it in (a client-fix anchor is still required for `clients/`) |
| On a branch, before it lands | judged as always | reported as awaiting its landing; the pull request's field check owns it |
| New fragments | already written; nothing is ever deleted | refused — a fragment may not name any commit past the boundary |

A corrective commit past the boundary that reached `main` without passing
through a landing commit (a direct push) is an error once a later landing
commit has it as an ancestor; an errata row naming that commit is the only
way past it, exactly as for a landing commit whose line is wrong. An errata
row that names no commit past the boundary is itself an error.

Nothing is retired. The 925 existing fragments keep auditing the commits they
were written for, because nothing else ever will, and the directory simply
stops growing.

**Narrowing the rule is not free, and the boundary is why it is bounded.**
Measured over the whole history at `fad591a4`, `ISSUE_RE` matches 2,028
subjects and the narrow rule matches 1,241; 809 subjects would stop being
audited, and some of them carry real repairs. Worse, the two rules are not
nested: 22 subjects match the narrow rule and not `ISSUE_RE` — every
`perf(<scope>):` commit in the repository, because `ISSUE_RE`'s `perf`
alternative is followed by a `\b` that a `:` and a space cannot satisfy — so
applying the narrow rule to the whole history would make 22 already-landed
commits newly corrective and newly unevidenced. Choosing the rule at the
boundary avoids both: no commit loses evidence it already has, and no commit
is asked for evidence nobody can now add. The accepted escape is only
forward: a behavior fix mislabelled `chore(` or `refactor(` is not audited,
and AGENTS.md's subject-prefix rule is what answers that.

While `enforce_after` is unset, none of this is in force — every commit is
judged by the legacy rule, fragments are still accepted, the merge audit
reports nothing, and the fast lane's field step is advisory. Setting the
boundary and removing that step's `continue-on-error` are one change;
`tests/validation/test_regression_field.py` refuses either without the other.
**Phase B has been in force since 2026-09-25:** `enforce_after` is
`448e803da` (why that commit and not the audit's own landing commit is
written in the file's header), and the field step blocks. Whoever merges a
corrective pull request pastes the output of
`python3 -m validation.regression_field --body-file <body> --landing-lines`
into the landing commit's message.

```bash
make history-check
# history ok: 288 corrective commits · 213 direct test changes ·
#             75 explicit current-check mappings · 4 client-fix anchors ·
#             9 non-runtime corrections
```

The exact counts grow with the repository. Read the result as a coverage audit:
every corrective commit must have direct test evidence, an explicit executable
check mapping, a client-fix anchor, or a reason proving that it changed only
documentation, comments, or ignored generated state. The evidence counts cover the number
audited. The machine-readable inventory is written to
`target/validation/history.json`, including the subject, functionality points,
and coverage route for every commit.

Operations get a second, focused layer because several real failures were
valid shell/YAML that pointed at the wrong target. `make operations-check`
pins the Compose project and state mount, configurable HTTP/discovery ports,
discovery networking, build stamp, real Apple/Android ship targets, concrete
CI simulators, container port/state/cleanup behavior, and copy-video reporting.

The same operations gate reads the status lines of the Apple and Android
READMEs, the Apple parity document, and the status page, and refuses any that
quotes a current build number: the number is derived, so a mirrored copy could
only be wrong. Each status line names `scripts/build-number` instead.

The READMEs and the parity document each carry exactly one anchored `> Status:`
line, so the gate reads one paragraph from each. `STATUS.html` has no such
anchor — it is prose, and every Apple build number in it is treated as a
current claim, which is refused. That page also has to narrate history, and a
sentence like "build 52 corrected the reported iPad mini failure" stays true
while a regex cannot see its tense. Mark such a mention explicitly:

```html
<span data-build-history>Apple build 52</span> corrects the reported iPad mini failure
```

Marking is the exception, never the default. An unmarked mention is still swept,
so a status page that quotes a current build number is red; the only way to exempt
one is to write the marker around it, which is a reviewable edit. Use it only
for mentions that are genuinely about a past build — rewording a true sentence
to dodge the sweep degrades the page for its readers.

The exemption is granted only by the marker itself: a bare `data-build-history`
attribute — or one with an empty value, which is how a formatter serializes a
boolean attribute — on a real `<span>` element that closes around its own
sentence. The gate parses the page rather than pattern-matching its text, so the
marker is recognized only at attribute-name position on a tag the HTML tokenizer
actually produces. A name match alone also fires on markup that is not the
marker, and these all read as ordinary mentions and stay swept:

```html
<span title="data-build-history">Apple build 52</span>   <!-- a value, not the marker -->
<span data-build-history-note>Apple build 52</span>      <!-- a different attribute -->
<span data-build-history="false">Apple build 52</span>   <!-- the marker takes no value -->
<span data-build-history/>Apple build 52</span>          <!-- malformed opening tag -->
```

Marker-shaped characters that are not an element grant nothing either. A comment,
another element's quoted attribute value, and `<script>` or `<style>` text can
all spell an opening or closing tag without being one; the build number between
them is still on the rendered page, so it is still a claim:

```html
<!-- <span data-build-history> --><p>Apple build 52</p><!-- </span> -->
<div title="<span data-build-history>">Apple build 52</div>
```

Everything else fails closed the same way and returns the mention to the sweep:
an unclosed marker span, the marker on any element other than `<span>`, and a
marker that drifts across a nested `<span>` and so no longer wraps its own
sentence. In the other direction, HTML's own insignificant variation is honored,
so a formatter cannot turn a correctly marked sentence red: attribute order,
attribute-name case, surrounding whitespace and line breaks, and a quoted
attribute value containing `>` all still match. `tests/operations/test_mobile_build_claims.py`
pins both lists.

Android needs no equivalent. Its build claim is read only from the anchored
`> Status:` line in `clients/android/README.md`, and no whole-file sweep runs
against Android numbers anywhere, so a historical Android mention cannot break
the gate. `STATUS.html`'s Android build numbers are consequently unvalidated —
the opposite gap, and out of scope here; adding that coverage would mean
adopting the same marker for the historical Android mentions the page already
carries.

### Who owns the build number

No file does. `scripts/build-number` derives it at build time, the Xcode
targets' "Stamp derived build number" phase writes it into the built
`Info.plist`, and Gradle assigns it to `versionCode`. A pull request therefore
never raises, claims or mirrors a number, and two client pull requests cannot
conflict over one. A change's build number is known from its landing commit:
`scripts/build-number --explain` on that commit.

Per-build narrative lives in `docs/apple-builds/`, one file per change, named
after the issue. Before issue #509 that narrative sat at a shared insertion
point in the two `> Status:` blockquotes and in a growing parenthetical on the
`👤 Paul` item, so any two concurrent Apple branches conflicted on all three.
Builds through 78 are archived verbatim in
`docs/apple-builds/history-through-build-78.md`. A fragment carries an
`Issue:` line and no `Build:` line (`tests/operations/test_apple_build_claims.py`).

The relocation is enforced, not merely documented: neither anchored `> Status`
blockquote may contain a `Build <n> …` sentence. The ban stops at the
blockquote. Body prose may still narrate a past build — `APPLE-CLIENT-PARITY.md`
explains under its own headings how a behaviour came to be — because those
sentences never accumulate at a shared offset, and banning them would push
authors to reword true prose, which is the same failure `data-build-history`
exists to prevent on `STATUS.html`.

The four `👤 device` acceptance items in `STATUS.html` deliberately no longer
name a build. They are forward-looking instructions rather than evidence, so
"on the current Apple build" is both truer and one fewer copy to drift.

## Add a functionality point — define the behavior before its command

Identify the promise and the code that could break it. Use the smallest existing check that proves it. Add a command only for behavior those checks cannot observe.

```toml
[[points]]
id = "search.results"
title = "Cross-library search"
contract = "A viewer sees authorized movies, series, and episodes ranked by a stable query."
paths = [
  "crates/plurxd-http/src/http/browse.rs",
  "crates/plurx-core/src/store/sqlite/media.rs",
  "clients/**/Search*",
]
checks = ["rust-gate", "search-contract"]
depends_on = ["identity.access", "library.catalog", "server.api"]
```

Checks are declared once and reused:

```toml
[[checks]]
id = "search-contract"
title = "Search API contract cases"
command = "cargo test --locked -p plurxd-http --lib http::tests::local_search_defaults -- --nocapture"
profiles = ["commit", "ci", "full", "nightly"]
requires = ["cargo"]
missing = "fail"
timeout_seconds = 120
```

The supported path syntax is repository-relative `*` · `**` · `?` · brace
choices such as `{watch,trakt}.rs`. Keep globs narrow enough that the plan
explains a real cascade, but broad enough that a newly added file cannot evade
the contract.

Run these acceptance checks after editing the catalog:

```bash
scripts/validate lint                                      # no orphan source files
python3 -m unittest discover -s tests/validation -p 'test_*.py'
scripts/validate plan --profile ci --paths path/you/changed.rs
```

`lint` audits every governed tracked or untracked source file. Its coverage
target is exact: 100% of `settings.audit_paths` must match at least one point,
and 100% of points must name at least one valid check. This is catalog
coverage, not a claim that every behavior is exhaustively tested.

## Current inventory — what is actually validated

| Functionality point | Commit / CI evidence | Full-profile addition |
|---|---|---|
| `core.media` | Workspace Rust tests, formatting, and clippy | Scheduled resource-bound checks reach downstream consumers |
| `persistence.upgrades` | Focused historical migrations, reopen persistence, and refusal of future schemas | Same focused contract |
| `server.api` · `api.contract` | Seeded read/write journeys plus one canonical JSON fixture checked against live Rust responses and decoded by Swift and Kotlin | Native simulator suites exercise their decoders too |
| `library.catalog` · `metadata.enrichment` | Scan, browse, matching, retry, and user-owned metadata tests | Downstream browser/client surfaces run when a provider changes |
| `identity.access` | Focused anonymous/viewer/admin/scoped-key boundaries | Same contract across native client suites |
| `playback.pipeline` | Rust decision, delivery, stream, HLS, and session tests | Risk-weighted browser matrix; nightly exhaustive quality/restart and interruption recovery |
| `watch-state.sync` | Seeded progress/watched/settings journey plus store and Trakt tests | Same journey through deeper consumers |
| `offline.viewing` | Store/API contracts cover ownership, quotas, stable hashed leases, expiry, package media, and recovery; Swift and Kotlin suites cover client contracts | Native simulator/device transfer restoration, cache-only playback, and disconnected physical-device evidence |
| `plex.compatibility` | Plex discovery, metadata, media, playback, and timeline tests | Browser playback when shared delivery changes |
| `web.experience` | JavaScript syntax, theme contrast, 36-capture structural golden, keyboard/request invariants, and accessibility smoke | Risk-weighted shipped-player matrix; nightly exhaustive quality and restart cases |
| `apple.client` | Dedicated iOS and tvOS simulator CI, sharing one XCTest source | Local/full simulator run on macOS |
| `android.client` | JVM models/policies and lint plus dedicated instrumented Compose/TV-focus CI | Explicit disposable-device run for `full` |
| `operations.packaging` | Compose, CI, ship-target, port, state, build-stamp, and report contracts plus release builds | Image must start non-root, become healthy/ready, expose metrics, restart, keep its instance identity, and clean up |
| `validation.framework` | Catalog schema, historical-fix coverage, cycles, duplicate IDs, glob/audit coverage, staged renames, cascade selection, timeout/fail-fast, and report tests | Same contract |

The cross-client fixture is `tests/contracts/native-api.json`. It is not a
second server implementation: Rust compares representative keys and JSON types
with live handler responses, while Swift and Kotlin decode the same bytes with
their production models. Adding a field remains compatible; renaming a field
or changing its type fails at the consumer boundary where the drift matters.

Line coverage remains a diagnostic badge, not the acceptance target. A high
line percentage can execute code without asserting its behavior; the catalog
instead makes each important promise name the evidence meant to protect it.

## Evidence — enough detail to reproduce the failing layer

Every run writes under `target/validation/`:

| Artifact | What it answers |
|---|---|
| `report.json` | Which points were selected, why, their profile coverage, and each check result |
| `junit.xml` | CI-ingestible pass, failure, and skip cases |
| `logs/<check>.log` | Complete combined output for the check command |
| `history.json` | Every corrective commit and whether direct tests or an explicit current check cover it |

CI uploads that directory even when a check fails. Read `report.json` first to
find the affected promise, then the named log to diagnose the failing layer.

## Non-goals — what the framework does not pretend to prove

- **It does not infer behavior from code.** Humans define the contract and its
  path boundary; the audit only prevents governed files from having no owner.
- **It does not replace focused regression tests.** A point routes tests. The
  test itself should reproduce the bug and assert the intended result. The
  historical ledger is reserved for evidence that necessarily lives in a
  platform, browser, or runtime check outside the fixing patch.
- **It does not make hardware interchangeable.** Browser playback, simulators,
  and JVM tests cannot prove Dolby Vision on a physical Apple TV or TV remote
  focus on every Android device. Keep those device observations explicit.
- **It does not use line coverage as a release verdict.** Coverage locates dark
  code; functionality points say which promises matter when that code changes.
