# Operation progress wait map — durable library work from claim to reply

**Status:** source-traced for model design · **Source base:** `caf93319ce833f3d8f20f3a7bcbadcbae9c1c42a` · **Written:** 2026-10-21.

This map supports [Operation progress](../../docs/cluster/OPERATION-PROGRESS-IMPLEMENTATION.md). It follows one `library_scan` or `metadata_refresh` job through the worker and names what must progress before a durable library request has a useful result. [Source anchors](source-anchors.json) record exact strings and whole-file hashes for load-bearing paths.

## HTTP crate extraction — scoped source correspondence on 2026-12-12

Table 44 now points to [`spawn_background_loops`](../../crates/plurxd-http/src/lib.rs#L693).
The source pinned before the split matches tree `d65e01491706e795aea3c9feb726bb4e05329312`.
Compared with that source, Phase 5 supplies explicit dependencies to the
search and classification tasks. Compared with `ef91428fe677e985adc04f00d97b6a4b94d2589a`,
the moved function has the same body and drops the old crate-wide
`plurx_dv_segment_probe` lint condition. The scheduler and background worker
still spawn in the same order, each with the existing transcode handle as
its only argument. Neither takes a shutdown token. Table 44 retains its
exact source anchor. The existing model, configurations and historical
source snapshot remain tied to their prior evidence.

## Ordinary finite collector — scoped source correspondence on 2026-11-04

Codex parent `/root` compared collector candidate `9ea38401cae75fea34035560711f5a3021b35a85`
with effort base `4bb7606d31c281f408b7ea48115930b0243eed8a`. Manager construction
adds Linux delegates for ordinary collector startup and shutdown; the mapped
`admit_fragment` body is unchanged. Startup initializes that collector before
listener publication and retains its external lifecycle authority. Shutdown
awaits the same original collector and includes actual support release in the
clean-stop decision. A failure remains an unclean stop with ownership held.
The mapped library-worker spawn and its arguments are unchanged.

Only Tables 41 and 44 whole-file pins follow these reviewed bytes. Their exact
anchors remain unique. The selected library-worker claim, authority, lock,
renewal, settlement and publication paths are unchanged. The new collector is
outside this finite library-worker model's scope. Models, configurations,
properties, fairness premises and historical review identities are unchanged.
This source correspondence supplies no new TLC or runtime qualification; the
collector's native regression receipts remain separately scoped.

## Effort/main integration — source correspondence on 2026-11-02

Claude (claude-opus-5-5) merged main `7ea74370b` into effort `ca95fde57` on
task branch `claude/adaptive-integrate-main`. Main replaces the inline library
worker with the shared `plurx_worker_control::library_driver` and its
`library_work/env.rs` environment; its re-pointed rows (`env.rs`,
`library_driver.rs`, `publication.rs`) are kept. The effort's original
admission ownership is ported into that environment: it holds the same
`Arc<FragmentAdmission>`, and the work future runs inside
`with_original_work_keeper`, so native and filesystem workers keep that
admission until they return. The effort's `finish_original_controller` anchor
and the `drop.admission` last-alias gap stay authoritative; main's
move-consuming `finish(mut self)` anchor does not exist in the merged source.
Two durable-job citation rows into the removed inline controller are dropped
with main, because their anchors no longer exist.

`bounded.rs` keeps the effort's original pipe keeper and carries main's
selected-stderr reader through that same owner. `Cargo.lock` is main's lock
plus the effort's plurx-core `wasmtime`/`wat` edges; plurx-core's macOS
Wasmtime pin follows main to `=50.0.0`. The other refreshed pins are files
changed on both sides that merged without a textual conflict (Store queue,
Hiqlite, SQLite, conformance parent, membership, `state.rs`, `main.rs`, manager
construction). `state.rs` also gains main's sharing log buffer in its
test-only store projection.

Only whole-file pins move. Every exact anchor is unique; models,
configurations, properties, bounds, validators and earlier review identities
are unchanged. Offline `check-mapping` passes for all three packages. No
model, behavioral or qualification result is claimed.

## Linux-only title helper correspondence — 2026-10-28

A source-only comparison of `state.rs` at `e1d42fb2afc0` and `947b9f86d`
finds exactly three cfg changes: `TITLE_SCAN_INDEX_WAIT` and
`title_scan_awaits_index_pass` become Linux-only, and the test setter
`set_local_index_pass` becomes `all(test, target_os = "linux")`. The resulting
file is byte-identical in composed effort `9ff0fb7b6` and candidate `78a3a4e3e2f6`.
The consumers are in the already Linux-gated `source_probe::title_work` module
and its test child; the helper bodies themselves do not change.

> Later change: the node-local index pass is deleted, so `TITLE_SCAN_INDEX_WAIT`,
> `title_scan_awaits_index_pass` and `set_local_index_pass` named here no longer
> exist. Analysis comes only from the durable cluster queue. This section is a
> dated record of the 2026-10-28 comparison.

The selected library scheduler/worker, authority, claim, bind, renewal,
settlement, fenced publication and token/publication lock ordering are
unchanged. Existing anchors remain unique. Only the affected whole-file pins
are refreshed; earlier review identities and exclusions are retained. Models,
configurations, bounds, fairness premises, action/check/test inventories and
validators do not change. This correspondence audit runs no model or
behavioral tests and grants no native closure, progress or new qualification.

## Pipeline v2 request status (T4) — scoped correspondence review on 2026-11-08

Claude (`claude-opus-5-5`) reviewed PR #1407
(`claude/pipeline-v2-m5-t4-status`) against its parent T3. This is an author
review awaiting an independent check, not execution evidence.

| T4 behaviour (source) | Model action or property | Still holds? | Model change |
|---|---|---|---|
| `scan_request` joins the request record with its v2 sidecar (`waiting_on`, `files`); `scan_request_creator` reads the creating key ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs)) | None; read-only observation by the HTTP caller | Yes: reads only; no queue, domain, binding or publication state changes | None |
| The status projection reports `running` for a pending request whose job holds a live claim, and `code: path_unreadable` for a failed request whose error says so ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs)) | None; derived from the durable record | Yes: pure projection of existing fields | None |

Whole-file pins only are refreshed; models, configurations and properties are
unchanged.

## Pipeline v2 request handler (T3) — scoped correspondence review on 2026-11-08

Claude (`claude-opus-5-5`) reviewed PR #1406
(`claude/pipeline-v2-m5-t3-handler`) against its parent T2. This is an
author review awaiting an independent check, not execution evidence. T3
adds typed path outcomes, `request_key` replay, `wait_ms` and
`expected_files` to `POST /api/v1/scan`.

| T3 behaviour (source) | Model action or property | Still holds? | Model change |
|---|---|---|---|
| `request_scan_v2`: admission through `enqueue_library_work_v2` (reviewed with T1); a colliding `request_key` answers with the existing request; an advisory `queue_position:<n>` write when the request joins a running targeted job ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs)) | None in the worker models: each starts with one selected durable request already admitted | Yes: admission creates or joins demand through the unchanged `ENQUEUE_SQL`; the replay read and the advisory write change no queue, domain, binding or publication state | None |
| `await_scan_request`: the HTTP caller waits on a per-request local `Notify` with a bounded re-read of the durable record, then forgets the signal | None; caller-side waiting outside the worker | Yes: the worker's completion transaction and its waiter settlement are unchanged; the durable record stays the authority | None |
| A target under a root that cannot be read becomes `TargetError::Unreadable`, recorded as the request's failed result; a target outside every root stays `OutsideRoots` ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs), [`scan/mod.rs`](../../crates/plurx-core/src/scan/mod.rs), new `scan/containment.rs`) | Durable jobs `ApplyPublication` (none happens); operation progress `CompleteSend`/`StoreApply` (`complete_library_work` records the per-request result); worker refinement `CompleteSend` | Yes: the scan publishes nothing for that target and completes the request through the same fenced `complete_library_work` path that already recorded `OutsideRoots` failures | None |
| `ScanAdmission` re-export ([`state.rs`](../../crates/plurxd-http/src/state.rs)) | None | Yes | None |

Whole-file pins only are refreshed; models, configurations and properties are
unchanged.

## Pipeline v2 targeted job (T2) — scoped correspondence review on 2026-11-08

Claude (`claude-opus-5-5`, the pipeline-v2 builder) reviewed PR #1405
(`claude/pipeline-v2-m5-t2-targeted-job`, T2 of `effort/pipeline-v2`) against
its parent T1 `dd22ccd21` and main `1d11f0cdf`. This is an author review
checked independently in #15422 and revised for the decision in #15516; it
is not execution evidence or a refinement theorem. Contract v2 §5.1 adds a
targeted library request as its own job: kind `library_scan`, generation
`library-targeted-v1`, dedupe `library:targeted:{id}`, priority 3. It claims
with a probe-only admission and no background source reader, and the
per-library fence serialises it against a running full scan of its own
library.

| T2 behaviour (source) | Model action or property | Still holds? | Model change |
|---|---|---|---|
| Targeted enqueue: new generation, priority 3, own dedupe key, optional sidecar in the command body ([`background_jobs_library.rs`](../../crates/plurx-core/src/store/background_jobs_library.rs)) | Durable jobs `SendClaim`…`DeliverClaim`, S1–S8; `ENQUEUE_SQL` and `CLAIM_SQL` unchanged. The model does not represent kind, generation or priority | Yes: claim CAS, attempt and reservation triggers, binding, renewal and settlement are the existing ones for `library_scan` | None |
| Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4): a `library_scan` job of generation `library-targeted-v1` requires no `source_io` key; provider keys and every other kind are unchanged ([`subtitle_managed_resources_v5.sql`](../../crates/plurx-core/src/store/subtitle_managed_resources_v5.sql)) | Durable jobs `ApplyClaim` (reservation trigger), `ApplyRenew`, `LoseResource`; durable jobs states the claim-rule scope on its `ApplyClaim` operator row | Yes: a dropped requirement only removes a refusal; the targeted job's reservations still go through the same claim and renew triggers, and existing reservations stay owned until their ordinary retirement. A drifted v4 predecessor refuses without advancing the ordinal | None |
| `claim_library` accepts the targeted generation beside `library-work-v1`, through main's dispatch-turn readiness ([`background_jobs.rs`](../../crates/plurxd-admission/src/background_jobs.rs)) | Operation progress `ProbeReturn`, `Admission`, `ClaimSend`; worker refinement `Admission`/`ClaimSend` (eligibility over-approximated) | Yes: same `claim_with_resolution`, `ActiveBackgroundJob` and shared library driver; an unknown generation is still skipped | None |
| Probe-only admission: no heavy permit and no CPU/GPU bundle; `fragment_worker_idle` is always true for it, so heavy-lane occupancy never raises pressure ([`construct.rs`](../../crates/plurxd-media-core/src/transcode/manager/construct.rs)) | Operation progress `Admission`, `DropAdmission`, `AdmissionUntilJoined`, `AttemptCleanup`; durable jobs `PauseSource`/`ResumeSource`; worker refinement boundary `select.admission_pressure` | Yes: the admission is still one owned object, held in the environment's `Arc` through `JoinWork` and dropped after release. Removing heavy-lane pressure only removes optional pause and pressure schedules; a subset of the modeled schedules keeps S8 and the safety results. Foreground source pressure still reaches the Linux source driver. Operation progress's `Admission` premise (try-only) describes the `library-work-v1` path; the targeted path skips `admit_fragment` and `Tick` pressure cancel and does not instantiate it | None |
| A targeted candidate this node does not claim: skipped before the claim while playback protection is set (`background_yield_reason()`) or this node may not run cluster jobs (`may_run_cluster_jobs`), or refused by `CLAIM_SQL` at the two-holder provider cap or on a lost race. While the job is still queued (protection, the provider cap), `refresh_targeted_wait` rewrites `waiting_on` to `full_scan:<library>` when its own fence's lease is visibly live, otherwise to empty ([`background_jobs.rs`](../../crates/plurxd-admission/src/background_jobs.rs) `claim_library`, `library_candidate_readiness`) | No modeled transition: operation progress `StoreApply` claims unconditionally and has no claim-refused outcome | Yes: the job holds no claim, domain or binding; the probe-only admission is dropped at `continue`. The lease read is a local hint (`lease_expiry_hint`) and the write is advisory sidecar state, holding no lock | None |
| Fence refusal of a targeted job: advisory `waiting_on = full_scan:<library>`, yield with not-before `min(driver, now+250 ms)`; acquired fence clears `waiting_on`; a non-targeted release wakes the local library loop ([`env.rs`](../../crates/plurxd-app/src/library_work/env.rs)) | Durable jobs `AcquireDomain`, `RefusalRelease`, `RefusalSettle` (`notBefore = sample + YieldMs`); operation progress `PeerAcquire`, `CallerReturn` (domain refused), `Wake`; worker refinement `DomainSend`/`DomainApply`, `Wake` | Yes: the refusal still releases nothing it does not own and yields with a positive not-before. `YieldMs` (2) is an abstract positive delay; the model keeps no duration ratio (its `LeaseMs` is 1). The concrete 5 s and 250 ms both map to it. The local wake only shortens polling, a fairness premise | None; the bind-refusal row now names both delays |
| Targeted scan with `expected_files`: forced probe of the named files and per-file placed reports written to the sidecar ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs), [`scan/mod.rs`](../../crates/plurx-core/src/scan/mod.rs) `scan_path_targeted`) | Durable jobs `BindAttempt` → `FacadePrecheck`/`Submit`/`ApplyPublication`; operation progress `ScanStart`…`ScanFinish`, `ItemSend`, `CompleteSend`; worker refinement `ScanStart`, `ItemSend` | Yes: it publishes through the same bound `PublicationStore` and `insert_item_fenced` after binding (bind-before-work unchanged). The report write is advisory sidecar state | None |
| Local completion signals for `wait_ms` and the targeted scan returning placed reports ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs)) | None; caller-side waiting outside the worker | Yes: node-local `Notify`; the durable request record stays the authority | None |
| At the start of a targeted pass, `process_library_requests` clears the requests' `waiting_on` ([`library_work.rs`](../../crates/plurxd-app/src/library_work.rs)) | None; inside `ScanStart`'s bound work, before any publication | Yes: a plain sidecar write through the Store, not the publisher; it holds no queue-token or publication lock across the await and changes no authority state | None |

**Isolation from a running scan.** The targeted job requires no source
reader, so `CLAIM_SQL`'s second-reader clause never refuses it. Beside a
running scan of its own library it is claimed, the per-library fence refuses
it, and the fence refusal writes `waiting_on = full_scan:<library>`. Beside a
running scan of another library in the same storage domain (or with an
unmapped root, whose generic `source_io` key conflicts with every domain) it
runs. `library_scan` also requires `provider:tmdb` and `provider:anilist`,
each with two reservation slots (`background_job_claim_effects`). One running
scan leaves one slot free; two running scans of other libraries hold both, and
`CLAIM_SQL` refuses the targeted claim until one settles. The regressions
assert the written `waiting_on`, the claim beside another library's scan in
one domain, and the rewritten `waiting_on` behind the provider cap.

What bounds a targeted job once it no longer reserves a reader is not the
64-entry `expected_files` cap, which bounds only the files it force-probes:
it walks the request path's whole subtree and probes every new or changed
file there, and one job drains up to 256 requests. Its bounds are one serial
walker per job, one library job per node at a time, playback protection,
which keeps it from starting while a viewer needs the source, and the
provider cap. Curator names one publication directory per request, so in
practice the walk is that directory.

A fence-blocked targeted job is now claimed, gets an attempt row and yields
on every due poll, where `CLAIM_SQL` used to refuse it outright; attempt
compaction bounds those rows, and each yield sends one idempotent
`waiting_on` write.

An earlier author revision (218fa2f93) had the reader clause refuse the
targeted job and wrote `waiting_on` from the refusal. It said a running scan
always holds its library's reader; #15422 corrected that the reader is the
storage domain's, or the generic `source_io` key for an unmapped root. The
reader reservation does not protect a running scan's reconciliation:
known-minus-seen pruning is per library, and the per-library fence already
serialises a targeted job against its own library's scan.

**Limits.** No model or configuration byte changes, and no TLC run is
claimed for these sources. Pins are refreshed by whole file; their
`review_basis` notes ([now in reviews/HISTORY.md](reviews/HISTORY.md)) name
the behaviour each changed anchor gained.
Progress for a targeted request is not proved: operation progress has no
claim-refused transition and its `Admission` premise describes only
`library-work-v1`. It rests on a running scan of its own library finishing,
the premise the models state for a domain peer.

## Pipeline v2 targeted-scan sidecar — scoped author audit on 2026-11-08

Claude (`claude-opus-5-5`, the pipeline-v2 builder) compared PR #1404 (task T1
of `effort/pipeline-v2`) with main `1d11f0cdf`. This is authored
correspondence, not independent review or an execution receipt.

| Reviewed changed dependency | Correspondence and limit |
|---|---|
| `background_jobs.rs` | Six new trait methods delegate to the [sidecar module](../../crates/plurx-core/src/store/scan_request_v2.rs); no existing method body changes |
| `background_jobs_library.rs` | `enqueue` routes through `enqueue_with`, which validates an optional contract-v2 seed, refuses it for anything but `Targeted` input and adds it to the enqueue command body. `ENQUEUE_SQL` and the selected claim, binding, renewal, cancellation, settlement and `insert_item_fenced` paths are unchanged |
| `hiqlite.rs`, `sqlite/mod.rs` and [the v125 SQL](../../crates/plurx-core/src/store/scan_request_v2.sql) | The sidecar installs as an independent extension (SQLite v125; Hiqlite after dispatch turns). Its admission trigger writes only when the enqueue command carries a `scan_request_v2` object, so full scans and metadata refresh are unaffected; a `(key_id, request_key)` collision aborts only that targeted admission. The census pins its two committed-authority reads; the unannotated ceiling is unchanged |
| `store_contract.rs` | A test module, the six methods in its inventory, a replicated sidecar check and the sidecar import-plan name. The [shared fixtures](../../crates/plurx-core/tests/support/source_extensions_fixture.rs) validate and remove the exact empty v125 sidecar before main's v122–v124 source rewind, and refuse drift or retained rows before mutation |

Only whole-file pins change. Anchors, models, configurations, properties and
qualification identities keep their bytes; fresh mapping and smoke results are
separate execution evidence.
## Promotion merge of main into effort/pipeline-v2 — scoped review on 2026-11-08

Claude (`claude-sonnet-5-5`) reviewed the authority-source drift left where
main and `effort/pipeline-v2` both changed pinned files, against each side's
last reviewed bytes. This is an author review awaiting an independent check,
not execution evidence.

| Changed source | Change | Model action or property | Still holds? |
|---|---|---|---|
| `plurx-core/store/background_jobs.rs`, `store/sqlite/mod.rs`, `store/hiqlite.rs` (main) | Adds read-only `analysis_source_admission` and `analysis_completions_executed_by` queue reads and their SQL; no claim, settle, release or fence write changes | None; the library claim/settlement protocol the model covers is unchanged and the effort's targeted-claim edits are separate hunks | Yes |
| `plurxd/state.rs`, `plurxd/background_jobs.rs`, `transcode/manager/construct.rs` (main) | Playback and analysis state wiring, two lines in `background_jobs.rs`, one line in `construct.rs` | None; no library worker claim, wait or lock-order change | Yes |
| `plurx-core/tests/store_contract.rs` (main) | Test-only additions | None | Yes |

No model, configuration or property changes; only whole-file pins are
refreshed.

## Main direct-push source drift — scoped review on 2026-11-08

Claude (`claude-opus-5-5`) reviewed the authority-source drift that direct
pushes left on main `ce11e8fd2`, against the last reviewed bytes. This is an
author review awaiting an independent check, not execution evidence.

| Changed source (commit) | Change | Model action or property | Still holds? |
|---|---|---|---|
| `plurxd/background_jobs.rs` (4f417e852) | Test-only: inside `#[cfg(test)] mod tests`, the fixture `lost_claim_acknowledgement_resolves_the_original_attempt` stops the heartbeat and settles joined source custody before reading the candidate | None; no production code changes. `ReplayClaim`/`ResolveClaim` correspondence and every claim/settlement body are unchanged | Yes |
| `plurxd/main.rs` (d9a0ebc76) | `spawn_background_loops` also starts `worker_status_cache_loop`, a read-only, cancellable once-per-interval refresh of local worker capacity for Activity | None; the selected worker spawn, its wait/lock order and the queue/domain authority paths are unchanged | Yes |
| `plurxd/transcode/manager/produce.rs` (0a33ddc02) | One `tracing::warn!` gains `target: "plurxd::transcode"` | None; no control flow change | Yes |

No model, configuration or property changes; only whole-file pins are
refreshed.

## Source custody replay on 2026-11-07

Compared with `cc2ca1338`, scheduler upkeep preserves the interval from a
live owner's registration to activation. An armed owner requires settlement
evidence, including after its authority expires. The cleanup transaction
rechecks the current owner after its initial read. The selected library
worker's token and publication-lock waits retain their existing order.
The focused Store regression covers the activation and renewal interleavings.

## Scan stack and canonical bootstrap — scoped source audit on 2026-11-04

Codex agent `/root/recovery_design_audit` compared the frozen corrections with
`460d8e6d3ec494f2335ed4bbdfa6601f54bfa380`. The previous whole-file pin for the
[library environment](../../crates/plurxd-app/src/library_work/env.rs) matches
that base, and its selected acquisition anchor remains unique. Refresh only
that one existing row; the authored review is not independent review or an
execution receipt.

The non-async `probe_work` factory heap-pins the producer before the generic
probe-input/admission wrappers receive it. Work still runs by direct await,
under the same task-local budget, cancellation and pause scopes. The same
outer future owns publisher/domain references through `JoinWork`; selection
priority, cancellation, admission retention, release, retirement and field drop
order are unchanged. This removes native stack amplification without adding a
worker action, detached task, deadline, retry or new completion premise.

The related [Hiqlite bootstrap](../../crates/plurx-core/src/store/hiqlite_background_jobs.rs)
correction recognizes an already exact canonical version-4 layout and marker
in both success branches. It does not weaken shape validation, replace the
managed view or change SQL authority guards. That startup dependency is pinned
and audited by the [durable contract](../durable-jobs/CONTRACT.md#scan-stack-and-canonical-bootstrap--scoped-source-audit-on-2026-11-04),
not modeled here. The model still assumes a running backend rather than
proving startup, schema installation or host recovery terminates.

The PR's future-size regression, ordinary-stack empty-library scan and real
one-voter bootstrap/identity regression are runtime evidence with their own
scope. An empty scan proves neither media parsing nor the full UI; a future
size proves neither total native poll-stack use nor whole-daemon liveness.
No model/configuration, bound, property, fairness premise, selected schedule
or historical receipt identity changes. New source pins do not renew the
earlier formal qualification or cover these external failure mechanisms.

## Verified host-reboot recovery — scoped source audit on 2026-11-04

Codex agent `/root/recovery_design_audit` compared `88fa37663` in
[PR #1378](http://forge.lan:3000/noirr/plurx/pulls/1378) with
`edf6d08faf549554b9892dee582406ff79af1c97`; all five affected previous
whole-file pins match that base. The agent participated in implementation,
so this authored audit is not independent Astra review or execution evidence.

[Core claiming](../../crates/plurx-core/src/store/background_jobs.rs) only
adds an exact-owner custody lookup to the trait/adapter; selected claim,
renewal, binding and publication guards do not change.
[Resource helpers](../../crates/plurx-core/src/store/background_jobs_resources.rs)
retain the existing immutable key algorithm and add the consistent read.
[Queue cleanup](../../crates/plurxd-admission/src/background_jobs.rs) now passes its
Store into custody journal cleanup without changing the selected token,
heartbeat, publication or domain-release lock order.

[Startup](../../crates/plurxd/src/lib.rs) registers the exact Store/backend
and awaits verified recovery (`crates/plurxd/src/source_custody/recovery.rs`, removed)
before producers. In the reviewed tree, the scheduler in `state.rs` retries
recovery before ordinary settled-source replay. The new path clones its Store context
before filesystem/Store work; its registry mutex is not held across an await.
It may still await filesystem durability and authoritative Store replies.
The existing finite worker model does not include these startup/scheduler
steps, active-reader journals, abort cleanup, or physical custody states.

The mapping refreshes 11 existing rows and adds four external dependency pins:
the exact resource lookup, [custody integration](../../crates/plurxd-media-core/src/source_custody.rs),
the recovery module, and challenge preparation (`scripts/source-custody-recovery`, removed).
This expands drift detection, not modeled coverage. Trusted host identity,
changed-kernel-boot proof, terminated descendants, fsync publication,
exact-Store/fallback isolation and lost-ack abort reconciliation remain
separate runtime obligations in the
[recovery plan](../../docs/server/JOB-QUEUE-ROOT-CAUSE-AND-FIX.md). Same-boot
or missing proof remains a legitimate indefinite obstruction; the filesystem,
backend and runtime return premises do not imply a reboot or discharge it.

**Identity-source corrections (2026-11-04):** subsequent recovery-module
dependency refreshes require both actual-host inputs, read-only bound at
`/run/plurx-host-machine-id` and `/run/plurx-host-boot-id`, for native services
and containers alike. Missing container markers do not justify image-local
`/etc/machine-id`; a namespace's `/proc` boot UUID is not host-reboot proof
either. Machine identity must be nonzero and host boot identity a canonical
nonnil UUID. Missing or invalid input keeps recovery unproved and custody
held. These remain external runtime obligations, not model progress evidence.

Retain the historical `source-anchors.json`, all selected action/wait anchors,
model/configuration bytes, bounds, properties, fairness and receipt identities.
No historical schedule or temporal result gains a host-recovery, whole-daemon
liveness or scan-completion guarantee. Static validation, fresh TLC smoke and
runtime tests are distinct evidence.

## Playback startup custody — scoped source review on 2026-11-03

Codex agent `/root/other_formal_correspondence` compared base
`bd213c81942175f591912e4bb0a2cc10f2a7a195` with source candidate
`594210a783986d4da5ec7184f0895433ffe98b90`. All prior live mapped source
fingerprints match that base. This is an authored correspondence audit,
not an independent review or an execution receipt.

[Queue ownership](../../crates/plurxd-admission/src/background_jobs.rs) now registers
and activates source custody before starting the heartbeat. Its existing
`finish` order still joins the heartbeat and retires the token; it then
awaits joined-source settlement before returning. Journal persistence,
replicated settlement proof and exact custody deletion retry until they
succeed. [The environment](../../crates/plurxd-app/src/library_work/env.rs)
retains physical admission through an `Arc` owned by the processing future;
`JoinWork` consumes that future before domain release, queue retirement and
`DropAdmission`. Physical admission is distinct from the durable source slot:
[the source driver](../../crates/plurxd-media-core/src/source_probe.rs) can pause that
slot after verified quiescence and reacquire it before resuming reads.
[Library probe inputs](../../crates/plurxd-app/src/library_work/probe_input.rs)
close and join their private source bridge before reporting probe completion.

These are additional source dependencies, not new modeled transitions.
Custody registration/activation, pause/reacquisition, byte pacing, private
source input, process-group quiescence and journal/settlement replay are
outside this finite protocol argument. The existing external-return premises
do not prove those mechanisms terminate: a failed journal write or unsettled
custody can retain physical admission indefinitely after queue retirement.
The model's cleanup and useful-progress results therefore supply no progress
or starvation-freedom guarantee for these new paths. No historical schedule
or model receipt is extended to cover them.

[Core queue SQL](../../crates/plurx-core/src/store/background_jobs.rs) adds
custody/foreground occupancy to claim eligibility and accepts exact paused
reservations during renewal; it preserves the selected voter-only kind
boundary. Those additional eligibility and reservation states are not modeled.
[The Hiqlite facade](../../crates/plurx-core/src/store/hiqlite.rs) adds source
and managed-v4 schema installation; mapped transaction timeout bodies remain
unchanged. [Bounded processes](../../crates/plurx-core/src/process/bounded.rs)
retain the cancellation scope and add owned pause/group-join behavior, whose
termination is outside this package's filesystem-return premise.

The selected domain/token/publication bodies, library iteration/reconciliation
body, try-only physical admission, worker-loop signatures and main worker
spawn anchor remain. The library entry file adds a probe-input module;
[manager construction](../../crates/plurxd-media-core/src/transcode/manager/construct.rs),
[state](../../crates/plurxd-http/src/state.rs) and
[startup](../../crates/plurxd/src/lib.rs) wire source identity, custody replay
and modules around those retained boundaries. This audit does not establish
whole-daemon lock ordering or liveness. Only reviewed whole-file fingerprints
follow the candidate; exact anchors, historical `source-anchors.json`, model,
configurations, properties, bounds, fairness and toolchain remain unchanged.
Static mapping validation is separate from TLC or runtime qualification.

## HTTP-to-HTTPS redirect — scoped source audit on 2026-11-01

Codex landing agent `/root/triage_ready_prs` compared PR #1308's integrated
[startup source](../../crates/plurxd-http/src/lib.rs) with main
`eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc`. The delta validates the
boot-active redirect port and wraps only the public HTTP router after the
separate HTTPS and Jellyfin listeners retain the original router. The mapped
`background_work_loop` spawn and argument, selected worker bodies and shutdown
consumers are unchanged. Redirect validation, public listener startup and
HTTP request latency remain outside this finite library-worker guarantee.

Only Table44's whole-file hash follows these inspected bytes. The exact anchor
remains unique; model, configurations, toolchain, properties, bounds, fairness
premises, scope and historical receipts retain their identities. This authored
source audit is not a second independent adversarial review and supplies no
runtime, TLC or qualification evidence. The PR's original independent review
and focused HTTP-to-TLS regression remain separately scoped evidence.

## Local main integration — source correspondence on 2026-10-29

The repair source `59c648db` is combined locally with main `5ac9d8f25`.
Both parent audits below retain their historical source identities. Incoming
Cargo.lock and `main.rs` pins follow the reviewed macOS runtime update and
bounded test-only fork stress. The merged Store and caption fixtures retain
both parents' closed shape, marker, retained-data and atomic refusal checks,
including schema 121 with managed v3. Their live whole-file hashes follow the
resolved source; selected formal-publication and library-worker anchors remain.

This reconciliation changes no model, configuration, property, fairness
premise, validator or historical qualification receipt and supplies no new
runtime or TLC evidence. The frozen `59c648db` measurement and this integration
candidate are separate source identities; neither substitutes for the other's
required validation.

## Main metadata integration — scoped reconciliation on 2026-10-29

Codex agent `coverage_review` reconciled repair parent `6eaa9c72d` with
main `85910425c`. Both parents' startup and repair audits below are retained.
Incoming main changes since `6c8c98c79` affect no Rust/Cargo or served-asset
bytes; current mapped source pins and exact anchors therefore stay unchanged.
This reconciliation changes no model, configuration, validator, fairness
premise or historical receipt and supplies no new runtime or TLC evidence.

## Sharing startup integration — scoped source review on 2026-10-29

Codex agent `coverage_review` compared main `66a33d723` with incoming main
`10f45ae5f2619ab3e807b5576bf6ffb39ade6e86` and the repair worktree.
Startup adds a [read-only Sharing host capability command](../../crates/plurxd/src/lib.rs)
and [separate host-reconciliation and invitation-network loops](../../crates/plurxd-http/src/lib.rs) using the existing background shutdown token. The mapped
`background_work_loop` call, selected library scheduler/worker bodies and
token/publication wait and lock order are unchanged. Sharing host setup and
invitation-network lifecycle, including their child work and shutdown, remain
outside this selected-worker model. This review does not prove their resource
contention or liveness.

[The translation schema test](../../crates/plurx-core/src/store/subtitle_translation_schema.rs)
changes only its upgraded-version expectation from 119 to 120. Its production
recognizer and upgrade guards are unchanged. Two whole-file row pins follow
the reviewed bytes; retained exact anchors remain unique.

This agent authored the mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties,
scope, validators and historical source receipts remain unchanged. This
review ran no builds, tests or TLC and supplies no new runtime, refinement,
liveness or qualification evidence.

## Combined-source integration — scoped author audit on 2026-10-29

The repair is combined with main `66a33d723096ee931ce2e05e860f51f8f3671513`.
Retain its reviewed resource-admission v2 schema and mapping inputs. The
historical rewind now validates schema 119 with managed v1, or schema 120
with managed v2, before any mutation; crossed pairs are refused atomically.
The conformance parent retains the selected `formal_publication` module and
combines the independently reviewed strict caption/continuity teardown with
main's exact managed shape/data planner. Relative to this main, `state.rs`
adds only the test-module declaration; mapped production bodies are unchanged.

Only affected whole-file pins follow the combined source; anchors, models,
configurations, properties, bounds and historical source receipts retain their
identities. Independent Codex agent `coverage_review` reviewed the merged source pins, both parents' anchors and the combined ownership census, finding no blockers. That source review ran no builds, tests or TLC. This is a
source correspondence audit and supplies no new runtime or TLC qualification.

## Unit-coverage repair — scoped author audit on 2026-10-28

Codex agent `/root/diagnose_core_failures` compared immutable base
`24d1bad72bed328b6de9a568a3537f375f9c206f` with runtime/test source
`d03c8abdf17dea7147e112a32fec274834151fca`. Previous pins match the base.
This agent authored the core SQL repairs; this audit is source-author
correspondence, not independent review of that implementation. Independent Codex agent `coverage_review` reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers. That review ran no builds, tests or TLC checks and supplies no new qualification claim.

[Membership](../../crates/plurx-core/src/cluster/membership.rs) corrects
Hiqlite parameter binding in maintenance lease consumption, heartbeat
acknowledgment and status capability/active-session projection. Exact
node/claim/lease, maintenance and active-session predicates remain; values
now reach their intended predicates in first-appearance order. Tables 31–32
retain byte-identical `ClusterJobAuthority` and `may_run_cluster_jobs`
bodies: local maintenance and absent committed-voter authority still refuse
selected library work. Membership lifecycle, status and drain behavior are
outside this selected-worker model; this audit does not prove them.

In the audited tree, `state.rs` added only a `cfg(test)` backfill module
declaration. The fixture is now mounted in the
[job manager](../../crates/plurxd-app/src/job_manager.rs). Tables 42–43 retain the scheduler/worker bodies, selected
claim/bind/renew/settle/publication flow and token/publication wait and lock
ordering. Four whole-file row pins follow this source; exact anchors remain
unique. Model/configuration/toolchain bytes, bounds, fairness premises,
properties, scope, validators and historical source-anchor snapshots are
unchanged. This audit supplies no new runtime or TLC execution, refinement,
liveness, physical acceptance or qualification; earlier receipts retain only
their recorded source identities. Fresh affected execution is separate.

## macOS parser runtime — scoped lock refresh on 2026-10-29

Wasmtime 50.0.0 includes the [upstream Mach receiver fix](https://github.com/bytecodealliance/wasmtime/pull/14414).
The macOS-only runtime and required Cranelift dependencies change; native traps,
epoch deadlines, memory/stack limits and import restrictions remain. Tokio
1.53.1 and Hiqlite 0.14.0 remain pinned. Refresh only the live Cargo.lock
whole-file hash. Selected library-worker behavior, historical anchors, models,
configurations, toolchain and qualification identities are unchanged. This
source correspondence adds no formal execution or progress claim.

The bounded native fixture stress changes only its test module in `main.rs`.
Four workers still accompany all 300 fixture executions, with 1,200 checked
fork attempts and joined ownership on failures. The selected worker spawn,
argument, shutdown protocol and model scope remain unchanged; Table 44 gets
only its live whole-file correspondence update.

## Current validation fixtures — scoped refresh on 2026-10-29

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged. Refresh only live Table44 correspondence. No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

## Historical schema fixtures — scoped refresh on 2026-10-29

Compared with `d5cd473536`, the caption schema source changes only the
[v115 migration test](../../crates/plurx-core/src/store/subtitle_translation_schema.rs):
it expects the current composed schema and verifies the managed v2 resources.
The production recognizer and migration SQL remain unchanged. Refresh its one
whole-file pin while retaining the exact anchor and historical source anchors.

The [SQLite fixture rewind](../../crates/plurx-core/tests/support/queue_fixture.rs)
now validates the exact empty v120 text/caption tail, continuity layout and
managed v2 marker before planning any mutation. Unknown objects, marker drift
and retained work refuse without changing DDL, versions or data. Historical
SQLite layouts retain their legacy translation witness; the published
replicated fixture witnesses remain separate. This closes the SQLite v115-only
limitation recorded in the earlier scoped review, without claiming a general
downgrade or complete replicated-schema qualification.

The consistent-read census records existing committed-authority reads and keeps
its unannotated ceiling at 237. No selected library claim, publication,
reservation, lease or progress behavior changes. Models, configurations,
properties and qualification identities retain their bytes; fresh mapping and
smoke results are separate execution evidence.

## Sharing host startup — scoped refresh on 2026-10-28

Compared the pinned `main.rs` from `2975dec487d2` with `10f45ae5f`.
The additions declare sharing host/network modules, expose a host-capability
probe and start independent sharing loops using the existing cancellation
token. Table 44's selected `background_work_loop` spawn and its argument are
unchanged. These sharing loops are outside this selected library-worker model;
this review adds no fairness, shutdown or liveness claim for them.

Refresh only Table 44's whole-file hash. The exact anchor, model, configurations,
bounds and historical source anchors stay unchanged. This records source
correspondence; it does not claim a new formal execution or qualification.

## Metadata-only title analysis — scoped refresh on 2026-10-28

Codex compared PR #1301 source `7d2d4a9c7` with main `77e985827`.
The two title-only trait/delegation additions preserve Table 30's selected
library/metadata authority arm. Stale-FEL selection is a read; the analysis
publisher uses title source/scanner/generation checks and the existing title
trigger with `job_id` NULL, matching no queue/waiter settlement rows.

`state.rs` adds fresh-title timestamps, local-index mode and an analysis-result
offer. The selected scheduler/worker, claim/bind/renew/settle/publication paths
and token/publication lock ordering are unchanged. Title scanning, local index
waiting, FEL requalification and analysis publication remain outside this
selected-worker model and add no admission fairness or liveness guarantee.

Three whole-file pins are refreshed; their exact anchors remain unique.
Models, configurations, bounds, fairness premises, toolchain and historical
source anchors retain their identities. This is source correspondence only;
fresh affected smoke receipts remain separate from historical qualification.

## Current main and adaptive effort source binding — 2026-10-28

The merge of current main `77e985827` into effort `48eccfd74` preserves both
source audits below. The selected library controller retains its original
heartbeat registration/join and token-state retirement mutex; failed joins and
ambiguous settlement keep their recorded Unknown limits. Main's caption-kind
queue predicates and independent schema extensions do not change selected
library kinds. Speech and the queued fragment index pass remain competitors
on the shared heavy gate, outside the model's admission fairness assumptions.
The mapped unextended `admit_fragment` body remains try-only. Exact source
hashes follow the merged files. Models, configurations, selected actions,
checks, test inventories and validators are unchanged. This source-only
reconciliation runs no model or behavioral tests and grants no native closure,
last-alias release, global progress or new qualification.

## HTTPS and adaptive effort source binding — 2026-10-26

This source audit covers the resolved union of effort `8eee8a897` and Main
`656a85540`. Its source pins read the final formatted integration files before
the merge commit; the historical sections below keep their original source
and evidence identities. Current wait-map companion rows bind this resolved
source rather than transferring an old source snapshot to it.

The retained heartbeat/token guards, failed-join and ambiguous-retirement gaps
remain those recorded by the accepted adaptive source audit. Main's new
fragment checks precede enqueue receipt reuse only when fragment/analysis
fields are present; ordinary selected library inputs omit both fields. The
identity-repair classifier permits zero-to-many rows only for its guarded
annotation set-copy and retains full-vector/all-other-exact-one checks. That
repair, managed-schema bootstrap and public TLS ownership remain excluded;
selected publication, worker admission, wait and settlement paths retain their
existing scope. The unextended library admission still claims `(0, threads)`.

Title requalification is separate: its active-job read and later `bind` remain
two calls, so a newly queued title job can still race them. Main's fragment
receipt fix supplies no title-race proof. Models, configurations, action/check
and test inventories, validators and qualification claims are unchanged. This
metadata resolution runs no model or behavioral tests and claims no native
closure, last-alias release, global progress or new acceptance.

## VOD index recovery — scoped refresh on 2026-10-27

`construct.rs` adds `admit_fragment_queued`, a FIFO wait on the shared heavy
gate followed by the same `admit_source_work_with_heavy` refusal, used only by
the node-local fragment index pass, plus `fragment_must_yield` and
`background_yield_reason` predicates for that pass. The gate has one permit
and other heavy workers only try-acquire it, so a waiter takes the next turn
ahead of all of them: the pass waits once per pass, holds the gate for one
file at a time, and otherwise try-acquires like the rest (a queued speech pass
goes first). Like the speech queue, it is a competitor on the heavy gate,
outside this model, and establishes no admission fairness for the selected
library worker. `admit_fragment`
(Table 41) is byte-identical and still try-only. `state.rs` changes the local
index pass, the analysis-request resolver (learners resolve targeted
requests) and copy-preparation priority; `membership.rs` retires a removed
node's analysis requests in `finalize_node_removal`. None of them touches the
selected library claim, renewal, binding, wait/lock order, settlement or
fenced publication, `schedule_loop`, `background_work_loop` or the mapped
`may_run_cluster_jobs` authority arms. Hashes refreshed; anchors, model,
configurations and worker correspondence unchanged.

## HTTPS and Linux-player integration — 2026-10-26

The merge of HTTPS `67b09d29c` with main `167af4616` retains both scoped
source reviews below. The new FEL trait/delegation methods, off-boot VA-API
probe and independent handoff-pruning loop do not alter selected library
claim, renewal, binding, wait/lock, settlement or fenced-publication paths.
The Store parent retains strict historical fixtures and inventories; its
`formal_publication` module is unchanged. Reviewed whole-file pins follow
the composed source; models, configurations, anchors and scope do not change.
FEL, handoff lifecycle, identity repair, historical migrations and public TLS
remain outside these guarantees. This is source correspondence, not new
execution, physical acceptance or qualification. Other historical explanatory
anchors in `source-anchors.json` retain their recorded historical identity.
Row 41 also follows the Linux-only guard on `extend_fragment_admission`;
the selected `admit_fragment` body and try-only admission order are unchanged.

## Completion identity-result correspondence — 2026-10-25

Source `5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9` changes identity-repair result classification
inside the shared publication file. Only its existing guarded annotation
set-copy permits zero-to-many rows; full-vector and all other exact-one checks
remain. Identity repair is outside the selected library-worker progress model
and **is not proved here**. `atomic_publication` renewal, authority binding,
wait/lock order, selected publication SQL/anchors and worker cancellation and
settlement are unchanged. Two whole-file pins track this reviewed correspondence.
No model, configuration, source-anchor, validator or scope changes are made;
this adds no liveness, runtime, theorem, physical or qualification guarantee.
Affected smoke receipts remain separate source-bound evidence.

## HTTPS integration — scoped refresh on 2026-10-25

Codex reviewed source `f18c39e66954b71fcedcf8f463914f112498a518` against
`9bcfa9ca1f792d214122762981c84c85ba5b3e64`; the parent coordinator approved
the scoped disposition. Four drifted whole-file inputs cover five table rows.

| Binding | Source-backed disposition |
|---|---|
| Library authority (30) | Fragment enqueue guards now precede receipt reuse, but ordinary library inputs omit both fragment/analysis fields. The selected authority arm, claim/bind/publish/renew/cancel/settle paths and worker wait order are unchanged. General fragment receipt admission remains outside this operation. |
| Daemon loops (42–43) | `AppState` gains only the HTTPS control field and initialization. Both mapped scheduler/worker bodies and their wait/lock/settlement order are unchanged. |
| Main worker owner (44) | Public TLS preparation, serving and drain gain a separate owner and may request the existing daemon cancellation. The mapped background worker spawn and shutdown consumers are unchanged. Public listener startup, handshake/drain latency and whole-daemon shutdown remain outside the selected operation-progress guarantee. |
| Tokio dependency | Only daemon dependency edges are added; Tokio remains 1.53.1 and Hiqlite remains 0.14.0. |

Exact anchors, executable model/configurations, toolchain, historical
source-anchor snapshot and worker correspondence are unchanged. Whole-file
pins remain deliberate and fail closed on future drift. This source review
adds no liveness guarantee or qualification result; fresh affected smoke
receipts are separate evidence.

## Main and effort source binding — 2026-10-26

Current source inspected: `2dc07bd0995f07f26281c72de80117f2c9afa9f0`,
the resolved union of effort `647e4bb68` and Main `94da6eb93`. The accepted
source/Unknown disclosures remain descriptive abstractions; this audit
rechecks their actual retained guards and does not transfer a theorem to the
merged source.

Main adds FEL title-verdict/requalification methods, separate playback-handoff
schema and queries, a handoff-pruning task and a detached startup decoder probe.
Those application paths remain outside the selected `library_scan` and
`metadata_refresh` model. The selected library admission never installs the
FEL extension: its claimed resources remain `(0, threads)`, so the updated
idle predicate is equivalent for that lane. A title requalification preflight
read and its later `bind` are separate Store calls; they do not establish an
atomic exclusion of a job queued between them.

The source pins below bind the actual resolved files, including nested worker
correspondence and the wait-map source-anchor companion. Models, configurations,
validators and test inventory are unchanged. Only offline mapping checks are
run for this audit; earlier model or behavioral results retain their original
source and scope. No new native closure, progress or qualification is claimed.

## Adaptive effort source binding and cleanup limits — 2026-10-26

Source inspected: `22630e27a7bb96fb99a6bd43bdb157fcca563569`.
All mapped source inputs are inherited unchanged from task base `647e4bb68`;
this refresh repairs their drift in the continuing adaptive effort.

The original heartbeat is now registered before entry and joined through its
retained handle. Its mutex stays held across the original join, then releases
before retirement. Retirement holds the token-state mutex across Store waits
and retains the same token on ambiguous/error outcomes. Failed heartbeat join
skips retirement. These facts differ from unconditional modeled `FinishRetire`
claim/token removal: correspondence is restricted to acknowledged or resolved
normal outcomes, with failed join and ambiguous settlement explicitly excluded.

Worker correspondence records those guards and weakens the affected claims to
explicit descriptive abstractions. It establishes no lock-order theorem,
deadlock freedom, fairness, successful cleanup or native closure. Driver event
schedules do not directly observe positive heartbeat join. Local admission
`Arc` destruction can leave original worker/result aliases alive; last-owner
release and persistent Unknown remain outside the modeled local-drop fact.

Other inspected changes preserve selected library authority, claim/renewal and
publication SQL predicates. Store additions concern adaptive/settings APIs;
scanner/process changes retain original admissions; lockfile additions leave
pinned Tokio/Hiqlite versions unchanged. The formal-publication fixture change
relocates an import. Anchors and whole-file bindings are refreshed after that
source review, rather than treating new hashes as semantic proof.

Models, configurations, test inventory and validators are unchanged. Historical
qualification retains its original source and scope. This source-binding audit
runs no model or behavioral tests and grants no Fable approval. Complete
adaptive-candidate review/fixes still precede behavioral qualification.

## Read-only readiness binding — scoped refresh on 2026-10-23

The A2923b2c to be610d647 delta adds the advisory `dv_title_readiness`
trait method and delegation to the core background-job store. Table30's
`LibraryScan` / `MetadataRefresh` authority arm is byte-identical. Only that
whole-file mapping hash is refreshed; exact anchors, executable source-anchor
records, model/configurations and worker correspondence are unchanged. The
readiness API's completion and latency acquire no liveness or qualification claim.

## FEL qualification review fixes — scoped refresh on 2026-10-26 (2)

`construct.rs` now lets a background job extend its own `FragmentAdmission`
with a second bundle (`extend_fragment_admission`), and
`fragment_worker_idle` compares the node's hardware and software use with
what the admission claims, extension included. The selected library worker
never extends its admission, so for it `claimed()` is `(0, threads)` and the
predicate is exactly the old one (`in_use() <= 0` is `in_use() == 0`);
`admit_fragment` (Table 41) is byte-identical. `main.rs` warms the VA-API
HEVC Main10 probe in a spawned task instead of awaiting it during
`probe_system`; the Table 44 spawn line is byte-identical and the worker
loops start as before. Hashes refreshed; anchors, model, configurations and
worker correspondence unchanged.

## FEL qualification additions — scoped refresh on 2026-10-26

The `claude/lp-fel-p81` delta against `origin/effort/linux-player` adds three
DV-title store methods to the core background-job store (Table 30's
`LibraryScan` / `MetadataRefresh` arm is byte-identical), two
`TranscodeManager` field initializers in `construct.rs` (the live
reconstruction slot and a per-title re-qualification throttle;
`admit_fragment` is byte-identical), and a startup measurement of VA-API HEVC
Main10 decode in `main.rs`'s `probe_system`, before the worker loops are
spawned (Table 44's spawn line is byte-identical). None of it is on the
selected library worker's path. Only whole-file hashes are refreshed; anchors,
model, configurations and worker correspondence are unchanged.

## Physical admission correspondence refresh — 2026-10-25

The reviewed subtitle-setup change adds `admit_fragment_queued` for model
installation and verification. It waits cancellably in FIFO order for the
shared heavy permit, then uses the factored `admit_source_work_with_heavy`
helper to reserve CPU capacity and attempt bundle admission. The original
`admit_source_work` path retains its idle check and try-only heavy and bundle
admission; the selected `library_scan` / `metadata_refresh` callers still use
that original try-only path. The factored helper now rechecks worker idleness
after heavy-permit acquisition: newly observed foreground demand returns
`None` and drops the permit before the library worker can claim a job. The
queued method is outside the selected library model. Foreground admission
checks remain in force, and cancellation is observed before proceeding. This
correspondence adds no model liveness or qualification claim.

## Selected binding refresh — 2026-10-22

The five drifted source files were compared with the revisions whose contents
match their previous binding hashes, then traced at
`8c7b7398abb5361aff5c5f6a2d6bf3a4589994b1`. Tables 01–07, 21–23, 30, 34–38
and 41 retain the selected `library_scan` / `metadata_refresh` abstraction:

| Binding | Source-backed disposition |
|---|---|
| Queue admission, ambiguity, token locks and retirement (01–07) | The new `publish_dv_title` method is outside the selected library path. Claim selection, queue renewal, bind/complete lock order and heartbeat join before retirement are unchanged. The older explanatory anchor snapshot also predates the test-only completion acknowledgement fault hook; the production completion await is unchanged. |
| Timed transaction and deadline (21–23) | The new title-job schema installer does not change `TimedClient::txn`, the 3-second `STORE_TIMEOUT`, or `timeout_store`. The caller timeout still does not prove lower-write rollback. |
| Library authority (30) | New title payload/trait methods and title-specific demand guards do not change the `LibraryScan` / `MetadataRefresh` false arm. The added SQL conditions are conditional on `dv_title_scan`; the selected library jobs retain their voter-only authority path. |
| Scanner capacity, cancellation, send, join and per-file loop (34–38) | The sole source change is the `dv_title` module declaration. The selected library scanner still uses four pages, checks receiver closure/cancellation per entry, blocks on page send and awaits its walker before proceeding. Filesystem-return premises remain necessary. |
| Physical admission (41) | `admit_fragment` delegates to `admit_source_work`, passing the software budget clamped to at least one as its estimate. The helper retains the idle check, try-only heavy permit and try-only bundle admission, and returns their owned `FragmentAdmission`. Its additional settings read is an external Store wait; suitable capacity and returning calls remain premises. The model does not promise acceptance for every settings observation or establish title-scanner progress. |

Only these files' binding hashes were refreshed in `mapping.json` and
`source-anchors.json`; exact-string anchors and model/configuration inputs are
unchanged. Other historical explanatory anchors were not refreshed. This
source disposition adds no title-publication, whole-cluster liveness, shutdown
or qualification claim; the package's contract and remaining premises apply.

## Useful completion is the durable request reply

```text
readable candidate + physical admission
    -> queue claim -> scan:library:<id> domain lease -> bind both owners
    -> scan / enrich / publish catalogue rows
    -> complete request + pending waiter (fenced update)
    -> resolve a lost completion reply by reading the request
    -> release domain lease -> settle/retire queue claim -> release admission
```

Useful completion is the durable state change: the request has a non-null result and its waiter has moved out of `pending` (the completion trigger performs both atomically). A catalogue insert is intermediate progress: it does not reply to the requester. A scan can return and still fail to publish the request result. The worker's direct acknowledgement or follow-up read is knowledge of that state, not the state change itself. Cleanup follows the request attempt and is a separate progress obligation.

## Wait edges in the inspected path

| Edge and source | Resource held while awaiting | What completes the wait; reverse dependency seen | Bound and model treatment |
|---|---|---|---|
| Candidate scan and claim: [`claim_library`](../../crates/plurxd-admission/src/background_jobs.rs#L3560) | No claim or domain lease yet; checks each candidate's library and root readability. | Store candidate/read calls; async `read_dir` completes per root. `admit_fragment` is try-only; no permit returns without claiming. Authority is checked again before the durable queue claim. No reverse edge found. Scope: this row describes `library-work-v1`. A targeted job (`library-targeted-v1`) takes a probe-only admission without `admit_fragment`, is not cancelled by `Tick` pressure, and requires no source reader; a refused claim leaves it queued for the next poll or `library_wake`, a transition `StoreApply` does not have, so its progress is not covered. | Hiqlite Store calls have per-call timeout; root filesystem readiness has no source deadline. Model readable root/available admission as premises, or refusal as idle. |
| Queue claim / ambiguity: [`claim_with_resolution_inner`](../../crates/plurxd-admission/src/background_jobs.rs#L483) | No domain lease yet. | `claim_job` reply completes directly. On error, `resolve_claim` and possibly `background_job` repeat until a fixed claim deadline, with 250 ms sleeps. No reverse callback found. | Model claimed, refused, settled, and deadline outcomes; do not assume a claim succeeds. |
| Queue token heartbeat: [`JobFence::renew`](../../crates/plurxd-admission/src/background_jobs.rs#L1158) | Holds queue-token `Mutex` across authority, `renew_jobs`, and possible `resolve_claim` awaits. | Authority/Store replies. `bind_library`, `complete_library`, `settle`, and retirement also need this mutex. No backend callback taking it was found. | Store calls are bounded at the hiqlite boundary; this job kind uses the voter check below. Contention can delay renewal; fair lock acquisition must be an explicit premise. |
| Domain lease acquire / heartbeat: [`acquire_cluster_job_with_policy`](../../crates/plurxd-base/src/job_lease.rs#L281), [`start_with_policy`](../../crates/plurxd-base/src/job_lease.rs#L51) | Acquire holds no app lock. Renewal holds publication fence RwLock write guard over coordinator renewal. | Coordinator responds; fenced writes share that RwLock, so renewal and publication can delay each other. No reverse callback into the app was found. TTL 90 s, heartbeat 30 s. | On expiry the fence is revoked and loss notified, **then the already-dispatched renewal is still awaited before invalidation and heartbeat exit**. Expiry fences publication; it does not bound cleanup. Model eventual renewal-future return as a premise for joined cleanup. |
| Bind both owners: [`JobFence::bind_library`](../../crates/plurxd-admission/src/background_jobs.rs#L1301), [`bind_library_job`](../../crates/plurx-core/src/store/publication.rs#L227) | Queue-token mutex held; domain fence read guard held through backend bind. | Store returns exact binding result. Domain renewal needs fence write lock; queue renewal needs queue mutex. Observed order: queue mutex → domain read guard → Store. No reverse order in examined callbacks. | Hiqlite backend calls time out at 3 s; timed-out writes may have ambiguous commit. Model refusal, success and ambiguity. |
| Work and admission: [`work_library_queue`](../../crates/plurxd-app/src/library_work.rs#L440) | `FragmentAdmission` remains held from before claim through cleanup; domain lease remains active. | Queue loss, domain loss, or 250 ms pressure tick requests cancellation; caller then awaits work. Scanner/process must return before lease release and admission drop. | Cancellation is not completion. Model cancellation-to-join separately, with filesystem return as a premise. |
| Request batches: [`process_library_requests`](../../crates/plurxd-app/src/library_work.rs#L485) | Queue and domain ownership; sequential request reads, scans and result writes. | Store reads return; full/targeted scan returns; result write returns. At most 8 rounds × 256 pending rows per invocation, then Yield. | Row-count bound does not bound files in a full scan or provider calls per library. Model a finite request batch, not fixed total duration. |
| Walk, stat and media: [`scan_library_with_publication_and_prune_limit`](../../crates/plurx-core/src/scan/mod.rs#L762), [`spawn_walker_with_entry_hook`](../../crates/plurx-core/src/scan/mod.rs#L85), [`record_candidates`](../../crates/plurx-core/src/scan/mod.rs#L1437) | Domain lease and physical admission remain held. Walker runs in `spawn_blocking`; MPSC capacity is 4 pages × 256 entries; `blocking_send` waits for receiver capacity. Scanner drains pages and awaits walker join. | Receiver drains pages; walker advances through `WalkDir`; receiver closure/cancellation is checked per entry. Per-file stat, probe, placement and Store calls are sequential. | Checks do not interrupt a blocked filesystem syscall. WalkDir/stat/root readiness has no source-level wall-time bound; a stuck mount can delay join while the lease expires. Managed media children have wall timeout and kill/reap, which does not bound filesystem I/O. Model finite filesystem calls as a premise. |
| Fenced item insertion: [`insert_item`](../../crates/plurx-core/src/store/publication.rs#L474), [`insert_item_fenced`](../../crates/plurx-core/src/store/hiqlite_publication.rs#L1024), [`atomic_publication`](../../crates/plurx-core/src/store/hiqlite_publication.rs#L293) | `fenced_call` holds domain fence write guard across Store; scanner also holds queue claim, lease and admission. | ID allocation, then a replicated transaction atomically renews/checks lease and inserts item; at most 4 identity-conflict attempts. Vendor leader path awaits Raft `client_write`; follower sends stream request then awaits oneshot; SQLite writer handles transactions serially. No reverse app-lock callback found. | TimedClient wraps transaction in a 3 s timeout, including hiqlite rate-limit wait and forwarding. Timeout drops caller future; it does not prove an already-submitted transaction rolled back. Model timeout as ambiguous intermediate catalogue progress, not completion. |
| Enrichment/provider work: [`JobManager::enrich`](../../crates/plurxd-app/src/job_manager.rs#L4731), [`metadata` bounds](../../crates/plurx-core/src/metadata/mod.rs#L43) | Queue claim, domain lease and physical admission; each fenced publication reacquires domain lock. | Provider replies or per-item deadline end individual work. | TMDB connect/read/total are 5/10/30 s, provider budget 60 s, item deadline 120 s. Item count is unbounded, so there is no whole-library completion bound. Model finite provider processing as a named premise. |
| Complete request / lost reply: [`complete_library_request`](../../crates/plurxd-app/src/library_work.rs#L735), [`complete`](../../crates/plurx-core/src/store/background_jobs_library.rs#L280), [`COMPLETE_SQL`](../../crates/plurx-core/src/store/background_jobs_library.rs#L300) | Queue-token mutex and domain fence read guard held through conditional update. | One `UPDATE ... RETURNING` records result only if request/waiter are pending and exact queue claim + bound live domain lease still match. The same transaction's `background_library_request_completed` trigger marks the waiter succeeded/failed and settles the parent job when no waiters remain. On false/error, worker reads by request ID; any non-pending waiter prevents rerun. The useful-completion predicate is narrower: result non-null plus waiter succeeded/failed. Pending propagates error for retry. | Mutation timeout 3 s; authoritative read has its own Store read policy. Model the durable terminal state change separately from the worker's observation: direct `Ok(true)` or the follow-up read can reveal the terminal disposition; only non-null result plus waiter succeeded/failed is useful completion. A still-pending/error outcome is not completion. |
| Release and retirement: [`ActiveJobLease::release`](../../crates/plurxd-base/src/job_lease.rs#L159), worker cleanup in [`work_library_queue`](../../crates/plurxd-app/src/library_work.rs#L440), [`ActiveBackgroundJob::finish`](../../crates/plurxd-admission/src/background_jobs.rs#L851), [`retire`](../../crates/plurxd-admission/src/background_jobs.rs#L2471) | Normal order: drop publisher; revoke/cancel and join domain heartbeat; release domain lease (up to 5 attempts, 100 ms delay); settle queue attempt if needed; cancel/join queue heartbeat; retire queue token; drop admission. Retirement holds queue mutex over settle/resolve. | In-flight renewal must finish before release samples token. Queue heartbeat joins before token retirement. These are sequential after work returns; no reverse lock nesting found in this normal path. | Store timeouts bound individual calls, not every await/join. Expiry branch still drains renewal. Model cleanup separately; no overall cleanup deadline is established. |
| Daemon shutdown: [`schedule_loop`](../../crates/plurxd-app/src/job_manager.rs#L5380), [`background_work_loop`](../../crates/plurxd-app/src/job_manager.rs#L5469), spawns in [`spawn_background_loops`](../../crates/plurxd-http/src/lib.rs#L963-L969) | These spawned loops receive no `background_shutdown` token and have no cancellation select. | Inspected daemon code has no explicit graceful cancel-and-join edge for these loops. Normal lease-loss path cancels and awaits work; task drop uses Drop code that revokes/cancels and aborts heartbeat handles, without RPC release or join. | No graceful-shutdown theorem. Runtime abort/process-exit semantics are outside this map; lease expiry is the durable fallback. |

## Authority and replicated-store boundaries

For `LibraryScan` and `MetadataRefresh`, `JobKind::permits_artifact_execution()` is false ([`background_jobs`](../../crates/plurx-core/src/store/background_jobs.rs#L724)). `MembershipManager::may_execute_job` therefore returns through voter-only `may_run_cluster_jobs` before learner artifact checks ([`membership`](../../crates/plurx-core/src/cluster/membership.rs#L1403)). That path reads an atomic maintenance flag and `local_node_is_committed_voter`; the latter awaits `metrics_db`, whose local-server path clones a local Raft metrics snapshot ([vendor mgmt](../../vendor/hiqlite/src/client/mgmt.rs#L541)). No app mutex was found in these authority methods.

`TimedClient::txn` applies `timeout_store` to `Client::txn` ([`hiqlite Store`](../../crates/plurx-core/src/store/hiqlite.rs#L1640), [`timeout_store`](../../crates/plurx-core/src/store/hiqlite.rs#L6755)). Vendor `Client::txn` first awaits rate limiting, then leader `raft.client_write(Transaction)` or follower stream send plus oneshot reply ([`transaction`](../../vendor/hiqlite/src/client/transaction.rs#L34)). At timeout, the app-side future is dropped. The Store contract says a timed-out consensus request may still commit ([`hiqlite retry contract`](../../crates/plurx-core/src/store/hiqlite.rs#L1240)); this map does not prove cancellation of an already-submitted Raft write.

## Model boundary and claims

Faithfully model one request's queue claim, domain lease, exact binding, finite abstract scan result, fenced publication, durable request completion, the worker's lost-ack observation, and sequential cleanup. Repeated attempts need reclaim, retry/yield, takeover and completion-ack loss. The progress predicate is the durable request result becoming non-null and its waiter becoming terminal. A refusal or yield is an attempt outcome, not useful completion; model its cleanup separately. Do not use “an item was inserted” or “scan returned” as the useful predicate.

For useful completion, require readable roots, available physical admission, authority, finite filesystem/provider calls, and an eventual Store/Raft reply or explicit timeout outcome. Model queue-token and publication-lock grants as atomic FIFO transitions with the actual holder and the dependency whose return releases it; do not assume that a lock holder or the cleanup it performs eventually finishes. Derive cleanup/join progress from those held resources and their external-return edges, rather than assuming unconditional eventual cleanup. A blocked filesystem syscall can outlive cancellation, and a lease heartbeat's expiry path still drains its renewal future. These remain explicit liveness premises.

No concrete lock cycle was found within this inspected application path. This is not a transitive deadlock proof: lower Raft/network/leader recovery, remote authority construction, kernel filesystem waits and process-runtime shutdown remain outside scope. Ripwire refused because `target` was inaccessible; claims were checked directly. The JSON file is a drift receipt, not a liveness proof.

## November 8 reader recovery wait

A live lock holder keeps its source slot. On the same kernel, replay must
acquire the original armed anchor and verify its inode, change time and
nonce. A raw descriptor handoff disqualifies that witness, including when
a bounded command clears its environment. For one audited legacy DV
activation, the Linux host helper instead requires two complete matching
reader censuses under the launch fence. An unknown reader keeps the slot.
Witness replay (`crates/plurxd/src/source_custody/recovery/reader.rs`, removed) ·
[Child launch](../../crates/plurx-core/src/process/bounded.rs) ·
Host census (`scripts/source-custody-reader-stop`, removed)

Each recovery path still waits for the exact Store settlement and release.
A lost acknowledgement leaves evidence for retry. These kernel and host
checks are covered by focused implementation tests. Their success and the
time until a slot reopens lie outside the modeled request's progress guarantee.
Native witness tests (`crates/plurxd/src/source_custody/recovery/reader/tests.rs`, removed) ·
Legacy custody tests (`crates/plurxd/src/source_custody/recovery/physical_stop/tests.rs`, removed)

## Source lease step 2 — proof machinery removed, 2026-11-15

[SOURCE-LEASE-RELEASE-PLAN.md](../../docs/server/SOURCE-LEASE-RELEASE-PLAN.md)
step 2 deletes the recovery module, its reader witnesses and host census,
the background completion ledger and the host helper. Startup and the
scheduler no longer await verified recovery; the store sweep releases an
owner whose authority lapsed. The recovery-module and challenge-preparation
pins are removed with their sources. Links above to the removed files are
kept as plain text for history. No modeled wait changes. Registration checks total capacity and maintenance
state in the same atomic Store write. An offline source resumes after lease
expiry through the existing grant write; full re-admission adds no RPC. The
rolling legacy projection is temporary and is removed at the contract
boundary. These source details add no modeled wait edge or liveness claim.

## Source lease steps 3+4 — root capacity clarification, 2026-11-17

[SOURCE-LEASE-AS-BUILT.md](../../docs/server/SOURCE-LEASE-AS-BUILT.md).
Repinned after review of each anchored item. `06 queue heartbeat
retirement`: `finish` still cancels `lost`, stops and joins the heartbeat
and retires before it releases the source lease; only the release itself is
simpler (a direct lease delete). `recovery dependency outside model:
immutable physical custody lookup` now resolves the lease by its id, still
an identity lookup with no wait. `recovery dependency outside model: custody
activation and cleanup` is removed with `activate_background_with_journal`.
No modeled wait changes.


Root keys now come from the canonical per-file root relation; roots have
independent default capacity and optional explicit aggregate-domain limits.
Dispatch and claim source-admission predicates share the same macros. This
changes which concrete resource can admit a reader, not the modeled wait
transitions. Root-path/configuration correctness remains outside this model.

Scoped review on 2026-12-04 of `spawn_background_loops` (cluster feature visibility, #2198): one added spawn, `cluster_features::background_loop(state, background_shutdown)`, which refreshes the resource ledger's admission capacity sample every 15 s under a 500 ms budget and exits on the shutdown token. It holds no job lease, claims no work and waits on nothing the model represents. The selected `background_work_loop` spawn and its argument are unchanged. Refresh only the live Table44 correspondence. No modeled wait, scheduling, shutdown, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-23 of `spawn_background_loops` (ownerless adaptive attempts): one added Linux-only spawn, `close_previous_adaptive_attempts(state, background_shutdown)`. Once this node holds serving authority it closes the adaptive playback attempts that proven-ended earlier runs of the node had claimed. It ends after one successful pass, runs again only when authority is next gained after a failed one, and exits on the shutdown token. It holds no job lease or `FragmentAdmission`, claims no work and waits on nothing the model represents. The selected `background_work_loop` spawn and its argument are unchanged. Refresh only the live Table 44 correspondence; the model, configurations, anchors and historical qualification identities do not change, and this source review is not execution evidence.

Scoped review on 2026-12-23 of `spawn_background_loops` (adopted attempts of earlier runs): one added Linux spawn, `close_previous_adaptive_attempts(state, maintenance_passed.subscribe(), background_shutdown)`, and `maintenance_loop` now also takes the sending half of that watch channel, which it signals after each successful media-session maintenance run without waiting for a receiver. The new loop waits for serving authority, closes resource-attempt rows of proven-ended earlier runs, then waits for the next signal while a row is left; it exits on the shutdown token. It claims no job, writes no job lease and holds no lock across its waits. The selected `background_work_loop` spawn and its arguments are unchanged. Refresh only the live Table44 correspondence. No modeled wait, scheduling, shutdown, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-22 of `spawn_background_loops` (scrub previews, #2865): one added spawn, `scrub_previews::sweep::run(deps, background_shutdown)`, an idle sweep that makes seek-bar pictures and exits on the shutdown token. It claims no queue job. It does share two things with modeled work. It holds the node's single `FragmentAdmission` lane while tiles are made, in runs of about 20 s, and gives it back within about a second of a stop. It also holds an idle-reader source lease, stored `paused`, that takes no slot and refuses no other reader. Lane admission is try-only: a library job that finds it taken stays queued and is retried. The sweep checks for recently queued work every 2 s and stops for it; work queued for more than 10 minutes waits at most for the current run to end. Other background work already takes this lane the same way, and the mapped library worker still acquires it before claim and holds it through cleanup, so no modeled wait changes. The selected `background_work_loop` spawn and its argument are unchanged. Refresh only the live Table44 correspondence. No model, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-23 of `spawn_background_loops` (merge of the ownerless-attempt loop with scrub previews): the merged function holds both added spawns, each as reviewed above. They share no lane, lock, channel or wait: the attempt loop takes no `FragmentAdmission`, and the scrub sweep touches no adaptive attempt. The selected `background_work_loop` spawn and its argument are unchanged. Refresh only the live correspondence; no model, configuration, anchor or qualification identity changes, and this source review is not execution evidence.

Scoped review on 2026-12-22 of `background_work_loop_with_ready` (soundtrack preparation turn, #2841): the loop no longer checks `fragment_worker_may_start` before it spawns the soundtrack preparation pass. That pass now waits in the FIFO on the shared heavy gate (`admit_split_truehd` through `queued_maintenance_turn`) instead of trying once, and reads its candidates again when the turn comes. One pass exists at a time, behind the unchanged `split_truehd_working` guard. While it waits it holds no job claim, lease, source reader or CPU bundle, and the loop itself does not await it. Like the queued speech and fragment passes, it is a competitor on the heavy gate outside this model, and it passes the turn to a waiting manual library scan or playback qualification. The mapped `admit_fragment` body stays try-only, so the selected library worker still has no admission fairness. Its claim, renewal, wait and lock order, settlement, fenced publication and shutdown are unchanged. Refresh only the live loop-dependency correspondence. No model, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-24 of the scrub preview sweep's admission, which the 2026-12-22 review of `spawn_background_loops` (#2865) describes. Recently queued work no longer stops the sweep, and a counted reader stops it only when readers hold every maintenance slot of the root or its domain. In exchange the node's `FragmentAdmission` lane stays free for 30 s between runs of at most 20 s, about the slowest retry of a worker that only tries the lane, so nearly every try finds it free; the lane is still try-only and the mapped library worker still acquires it before claim. For a file a viewer opened the sweep registers a `ReadAttestation` lease instead (8 s between runs), so analysis and jobs on that root yield to it as they already do to a subtitle attestation, through the unchanged preparation window, and resume when it closes. That lease yields in turn to playback, to other preparations, which do not count it, and to analyses and jobs a viewer waits for, queued or running; its authority is rechecked every 2 s. No modeled wait, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-24 of the scrub preview sweep's admission for a file a viewer opened. That case no longer needs an idle node and no longer only tries the lane: `admit_wanted_scrub_previews` waits in the FIFO on the shared heavy gate through `queued_maintenance_turn`, for at most 15 s, and then holds the `FragmentAdmission` lane beside live playback with one companion CPU thread, for runs of at most 20 s with 8 s between them. It waits before it takes its source lease and keeps the gate, without capacity, for at most 5 s while the store and the storage answer; if they take longer it gives the gate back and waits at most 2 s for it again. Like the queued speech, fragment and soundtrack passes it is a competitor on the heavy gate outside this model, and it passes the turn to a waiting manual library scan or playback qualification. The mapped library worker still acquires the lane before claim, try-only, and holds it through cleanup. Files nobody opened keep the try-only, idle-node admission reviewed above. No modeled wait, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-25 of the same admission: it no longer needs the heavy gate. `wanted_scrub_previews_turn` waits in the FIFO on the gate for at most 2 s, and without it `admit_wanted_scrub_previews` runs as one companion CPU thread beside the job that holds it; the 15 s wait and the second 2 s wait are gone. Such a run holds the one permit of `pictures_beside` instead and is not a competitor on the gate. One wait is new: a job that has just got the gate through `admit_source_work_with_heavy`, `admit_speech_with_heavy`, `admit_playback_dv_title` or `admit_dv_refit` calls `pictures_aside`, which signals such a run to leave and waits for that permit for at most 2 s, holding the gate and no capacity, and keeps it until its own capacity request is answered. The run never waits for the gate while it holds the permit, so the two cannot wait for each other. No modeled wait, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-21 of `background_work_loop_with_ready` (output preparation takes a queued turn, #2820). The once-a-minute drain of queued output rows leaves the preparation loop for its own loop in the same `join!`; it holds no claim, lease or admission and waits only on Store reads and cancels. The library, fragment and subtitle loops are unchanged. Copy and encoded output claims now wait in the existing heavy-lane FIFO, holding nothing, where they used to try once. Ordinary library work (`library-work-v1`) still takes the try-only `admit_fragment`, so an output waiting in or holding that lane is one more reason its try can return no permit; it then returns without claiming, as before. Available physical admission remains an explicit premise and the model claims no fairness between lane users. No modeled wait, lock order, shutdown, configuration, anchor or qualification identity changes; this source review is not execution evidence.

Scoped review on 2026-12-30 of the merge of #2820 with main. The merged `background_work_loop_with_ready` holds both reviewed changes: the output drain in its own loop, and the soundtrack pass spawned without the `fragment_worker_may_start` check. They share no claim, lease or wait; a waiting output, soundtrack or picture pass is one more FIFO competitor on the heavy gate outside this model. `admit_encoded_preparation` now also calls `pictures_aside` once it has the gate, for at most 2 s and holding no capacity, as the other gate holders reviewed on 2026-12-25 do; the pictures never wait for the gate while they hold that permit, so the two cannot wait for each other. Both output admissions also leave the gate to a watched text translation, before queueing and at the turn, as the soundtrack pass does. The mapped `admit_fragment` stays try-only. No modeled wait, configuration, anchor or qualification identity changes; this source review is not execution evidence.
