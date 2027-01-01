# ci/ — the build, the gate, and the agents that use it

The index of `docs/ci/`: every document in this folder, the question it
answers, and its status. Routed from [the docs index](../README.md), which
defines the status words. Add a row here, in the same commit, when you add
a document to this folder.

| File | Answers | |
|---|---|---|
| [CARGO-SOURCE-TIMES.md](CARGO-SOURCE-TIMES.md) | Why a warm Cargo target rebuilt every plurx crate, and what stops it | built |
| [BUILD-STATUS.md](BUILD-STATUS.md) | Whether `main` is currently passing CI and lint, and what its unit coverage is. | live |
| [GUARDED-RUNNER-ADMISSION.md](GUARDED-RUNNER-ADMISSION.md) | UUID/generation-pinned VM admission, shared target-host mutation lock and accepted isolated manual qualification; automatic supervision remains separately qualified in ci-fleet. | built |
| [PLURXD-SPLIT-TOOLS.md](PLURXD-SPLIT-TOOLS.md) | What `scripts/plurxd-split` measures for the plurxd crate split: edge-level census, move proofs, static test count, path-keyed registries and cfg(test) helper inventory, and what each slice PR attaches. | built |
| [CRATE-SPLIT-MEASUREMENT.md](CRATE-SPLIT-MEASUREMENT.md) | Whether splitting `plurx-core`, `plurxd-media-core` or `plurxd-http` would make CI builds faster, with the time and memory of each large crate | done |
| [RUST-GATE-IMAGE.md](RUST-GATE-IMAGE.md) | The Rust gate's image, pool and parallelism, and how a pass is reused | built |
| [MACOS-CROSS-CHECK.md](MACOS-CROSS-CHECK.md) | How the Linux Rust gate type-checks the macOS release binaries without an Apple runner or SDK, and what that does not prove. | built |
| [RUST-TOOLCHAIN-IMAGE.md](RUST-TOOLCHAIN-IMAGE.md) | Why the arm64 package build downloaded a compiler on every run, the pinned toolchain image that replaces the download, how to bump it, and why the Apple-silicon concurrency group was removed. | built |
| [GENERAL-LANE-IMAGE.md](GENERAL-LANE-IMAGE.md) | Why every `general` job runs in the pinned CI image, what that image holds and lacks, and which jobs stay on the host | built |
| [MEDIA-RUNTIME.md](MEDIA-RUNTIME.md) | Publishing the pinned media base separately, consuming it in application builds, and updating or rolling back its digest. | built |
| [UNIT-COVERAGE-REPAIR.md](UNIT-COVERAGE-REPAIR.md) | The 24 baseline failures, owned fixes, added behavioral tests, and the 85–90% coverage target and evidence. | open |
| [DOCKER-HARDWARE-STATUS.md](DOCKER-HARDWARE-STATUS.md) | Automatic Docker GPU passthrough, device groups, NVIDIA libraries, review and validation progress. | open |
| [NATIVE-CI-RECEIPTS.md](NATIVE-CI-RECEIPTS.md) | Authenticated native successes, unchanged source closures, build-specification boundaries and original-run provenance. | built |
| [RECIPE-PINS.md](RECIPE-PINS.md) | Which Makefile rules and workflow jobs CI receipts rely on, and how to record a reviewed change without conflicting with other pull requests. | built |
| [PYTHON-UNIT-PR-RECEIPTS.md](PYTHON-UNIT-PR-RECEIPTS.md) | Once-per-PR Python successes: authenticated journals are adopted, anything else simply runs again — history never blocks a PR. | open |
| [EFFORT-WEB-STATIC-CONTRACTS.md](EFFORT-WEB-STATIC-CONTRACTS.md) | Current-source effort web lint, preserved shape obligations, and explicitly deferred behavioral qualification. | open |
| [STATUS-HISTORY.md](STATUS-HISTORY.md) | Includes the 2026-09-24/25 sections moved on 2026-10-05. Status history: the `STATUS.md` sections for this folder's efforts, moved verbatim on 2026-09-24 and dated by when each was first recorded; `STATUS.md` keeps a one-line row per section pointing here. | done |
| [LEDGER-TEXT-CONTRACTS-AND-RELEASE-TAGS.md](LEDGER-TEXT-CONTRACTS-AND-RELEASE-TAGS.md) | Implementation plan from the 2026-09-20 architecture review: a PR-level regression field bound to the merged tree that replaces per-commit receipts without deleting one, the narrowed corrective rule, the text-contract pruning protocol, the STATUS.md split, and the release-tag restart with `sha-` images kept as deploy identity. | open |
| [ARCHITECTURE-DOC-RECONCILIATION.md](ARCHITECTURE-DOC-RECONCILIATION.md) | Implementation plan from the 2026-09-20 architecture review: every wrong number in ARCHITECTURE.md verified against its constant, the one PR that rewrites it with named constants, the DVR reversal as a dated decision, a `doc_versions.py` extension, and the 46 index rows whose doc header disagrees. | done |
| [RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) | Which Rust unit tests a ready PR runs (content-keyed selection), how passes are reused across runs, how shards fan out over the fleet, and how an authenticated manual source gate resumes reviewed test-only repairs. | open |
| [RUST-UNIT-WORKSPACE-RECEIPT.md](RUST-UNIT-WORKSPACE-RECEIPT.md) | How rust-units.yml runs the whole workspace without adoption for ci.yml, and how `verify-workspace` authenticates its receipt. | open |
| [RUST-UNIT-FANOUT-LOG.md](RUST-UNIT-FANOUT-LOG.md) | Execution log of the Rust unit fan-out: who built each milestone, when, and the measured outcome. | open |
| [RUST-UNIT-KEYS.md](RUST-UNIT-KEYS.md) | Which source files, feature declarations and runtime reads invalidate a Rust test result? | open |
| [TEST-CRASH-EVIDENCE.md](TEST-CRASH-EVIDENCE.md) | Where the native backtrace of a test program that a signal killed is, and how a job makes one | built |
| [RUST-UNIT-DEV-CHECKS.md](RUST-UNIT-DEV-CHECKS.md) | How a Rust unit development check (`ci-fleet compile submit --units`) publishes receipts the requested lane adopts on an exact content-key match, so each test passes once on the code being merged; what authenticates them and why a pull request cannot forge one. | built |
| [RUST-UNIT-ARCHIVE-VM.md](RUST-UNIT-ARCHIVE-VM.md) | How `RUST_UNITS_ARCHIVE=aws` builds the Rust unit archive on a 16-CPU AWS VM launched for that one job: its label, container bounds, Cargo job count, and what happens when no VM can launch. | built |
| [RUST-UNIT-BURST.md](RUST-UNIT-BURST.md) | What a lost Rust unit shard, executor, archive build or run keeps and who starts the retry (§7); and the 2026-12-04 proposal for an archive digest in the plan, an object-store mirror, a cloud archive build and fifty small shards, with what became of each part. | §7 live; §1, §3 built; §2, §4 superseded |
| [PR1592-QUALIFICATION-AUDIT.md](PR1592-QUALIFICATION-AUDIT.md) | Why #1592 landed after a failed source run, which later passes authenticate, and how remaining coverage is closed without replay. | open |
| [RUST-TEST-EXECUTION-POLICY.md](RUST-TEST-EXECUTION-POLICY.md) | Current compile-only ready-Rust policy and recorded known-failure close-out; historical gaps, original failed receipts and source/environment adoption limits remain explicit. | done |
| [SERVICE-LIMITS-CHILD-PRIORITIES-AND-BUILD-HYGIENE.md](SERVICE-LIMITS-CHILD-PRIORITIES-AND-BUILD-HYGIENE.md) | Implementation plan from the 2026-09-20 architecture review: systemd and Compose limits each with its validation step, child priorities and OOM adjustment, CI on the shipped ffmpeg 8, the corrected release profile, and parser fuzz targets. | open |
| [RIPWIRE-PILOT.md](RIPWIRE-PILOT.md) | Measured query cost, source/fixture omissions, and the trial's opt-in verdict (superseded 2026-10-17: Ripwire is the default navigator). | done |
| [RIPWIRE.md](RIPWIRE.md) | Explicit setup, bounded navigation, output meanings, and coverage limits. | live |
| [RIPWIRE-STATUS.md](RIPWIRE-STATUS.md) | Ripwire implementation, measured evidence, decisions, and promotion progress. | open |
| [CI_TEST_OVERHAUL_PLAN.md](CI_TEST_OVERHAUL_PLAN.md) | Fast failures, selective evidence, safe reuse. | open |
| [APPLE-RUNNER-FAILOVER.md](APPLE-RUNNER-FAILOVER.md) | The M4 Apple primary, M3 Max standby, outage detection, installation and job-local DerivedData. | live |
| [CI_EXECUTION_ACCELERATION_PLAN.md](CI_EXECUTION_ACCELERATION_PLAN.md) · [review](CI_EXECUTION_ACCELERATION_REVIEW.md) | Persistent caches, native packaging, exact sharding. | open |
| [AGENT-COMPILE-LOOP.md](AGENT-COMPILE-LOOP.md) | A compiler for a checkout that has none. | live |
| [CI-THROUGHPUT.md](CI-THROUGHPUT.md) | What to run before pushing, why a push cancels the PR's in-flight run, which paperwork the lane fixes itself, and the 2026-11-02..12 failure analysis behind both. | built |
| [REQUESTED-LANE.md](REQUESTED-LANE.md) | How a pull request lands on `main`: pushes run the cheap gate, the `lane` label requests one full run for a head, `scripts/land` lands it; the merge train is retired. | built |
| [PAPERWORK.md](PAPERWORK.md) | Which bookkeeping rules run first — on push and as every pull request's first job — and the fix for each. | live |
| [AI-HARNESS-ASSESSMENT.md](AI-HARNESS-ASSESSMENT.md) | Why agent navigation and dependable feedback should precede new orchestration, and where Ripwire fits. | open |
| [AI-HARNESS-FABLE-ASSESSMENT.md](AI-HARNESS-FABLE-ASSESSMENT.md) | Fable's assessment: fix the compile loop, test evidence, and prompt drift before navigation tooling; positions on Gemini's and Codex's proposals. | open |
| [AI-HARNESS-IMPLEMENTATION-PLAN.md](AI-HARNESS-IMPLEMENTATION-PLAN.md) | Ten milestones, in that order, with exact contracts and acceptance checks: agent-check, tests out of the hotspots, prove-fix, fences, guides, swarm/ alignment, status fragments, PR ledger, Ripwire pilot, first extraction. | open |
| [RIPWIRE-IMPLEMENTATION-HANDOFF.md](RIPWIRE-IMPLEMENTATION-HANDOFF.md) | CLI-first build contract for bounded repository navigation, benchmark evidence, validation integration, and rollout limits. | open |
| [FORGEJO-MAIN-IMAGE-HANDOFF.md](FORGEJO-MAIN-IMAGE-HANDOFF.md) | Publishing the main image from Forgejo. | open |
| [RUNNER-DISK.md](RUNNER-DISK.md) | What fills a runner, what bounds it, how to reclaim it. | live |
| [RUNNER-DISK-OPERATIONS.md](RUNNER-DISK-OPERATIONS.md) | How browser deadlines, cache reports, disk floors and operator cleanup work. | live |
| [RUNNER-JOB-LEFTOVERS.md](RUNNER-JOB-LEFTOVERS.md) | The volumes and simulators a dead job leaves behind, and what reclaims them. | live |
| [MEDIA1-RUNNER-ORPHANED-PROCESSES.md](MEDIA1-RUNNER-ORPHANED-PROCESSES.md) | Why effort preflight leaked stopped children on media1, and how cleanup is proved. | open |
| [MEDIA1-RUNNER-ORPHANED-SLEEP-PROCESSES.md](MEDIA1-RUNNER-ORPHANED-SLEEP-PROCESSES.md) | Evidence for stopped orphaned sleeps in the media1 runner cgroups and the safe cleanup boundary. | open |
