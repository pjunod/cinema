# Worker correspondence — observed events and the Rust coverage boundary

Companion to [README.md](README.md) and [CONTRACT.md](CONTRACT.md). The
machine-readable [correspondence.json](correspondence.json) binds 57 TLA
`Next` actions and 18 source boundaries to Rust anchors and selected tests.
It is a source-drift and gap receipt, not a refinement proof.


## Source lease steps 3+4 — scoped correspondence review on 2026-11-16

gpt-6-luna authored this review; independent review is pending. This records
source correspondence only, not execution evidence. It supersedes the
historical custody-journal and reboot-wait descriptions below for current
source behavior; those sections remain historical and do not describe the
current lease path.

| Source change | Correspondence | Model or liveness impact |
|---|---|---|
| Exact-source leases replace the custody activation path | `activate_background_with_journal` and its activation-journal cleanup are removed. Release is bounded; owner expiry remains the recovery fallback. | Existing source lease actions remain descriptive. No new model or liveness proof. |
| Coordinated phase lease close | The current close is atomic in the Store. | No new model transition or liveness claim. |
| Root capacity clarification (2026-11-17) | Canonical longest-root keys replace default node/domain serialization; dispatch uses shared claim terms, and old-owner/pause admission revalidates current roots. | Concrete resource selection is outside the abstract model; no root-policy or liveness proof is claimed. |
| Review scope | Source correspondence for these lease changes only. | Configurations, action inventory, and model properties are unchanged. |

The action inventory is `DispatchRejected`, `DetachedReleaseApply`,
`RenewalLostAck`, `ProbeReturn`, `Admission`, `ClaimSend`, `DomainSend`,
`BindSend`, `ItemSend`, `CompleteSend`, `ReleaseSend`, `SettleSend`,
`StoreApply`, `StoreReply`, `CompleteTimeout`, `DetachedApply`,
`DrainDetached`, `CallerReturn`, `WorkerTokenIntent`, `WorkerTokenGrant`,
`AuthorityReturn`, `WorkerPubIntent`, `WorkerPubGrant`, `ScanStart`,
`WalkReturn`, `ScanFinish`, `Reconcile`, `Cancel`, `WorkFault`, `QueueLoss`,
`DomainIntent`, `DomainGrant`, `ReverseTokenGrant`, `DomainDispatch`,
`DomainApply`, `DomainReturn`, `DomainStop`, `RenewalDeadline`,
`QueueIntent`, `QueueGrant`, `QueueAuthorityReturn`, `QueueDispatch`,
`QueueApply`, `QueueReturn`, `QueueStop`, `ReleaseJoin`, `ReleaseFailure`,
`ReleaseRetry`, `DomainExpiry`, `LostSettlement`, `FinishJoin`,
`FinishRetire`, `DropAdmission`, `QueueExpiry`, `Wake`, `TimeObserved`, and
`Arrival`.

The 18 source-boundary IDs are `select.queue_loss`, `select.domain_loss`,
`select.admission_pressure`, `select.work_returned`,
`lock.acquire.queue_token_mutex`, `lock.release.queue_token_mutex`,
`lock.acquire.domain_fence`, `lock.release.domain_fence`,
`heartbeat.queue.deadline`, `heartbeat.domain.deadline`,
`heartbeat.queue.stop_join`, `heartbeat.domain.stop_join`, `release.attempt`,
`release.retry`, `release.ambiguous_fallback`, `retire.claim`,
`drop.admission`, and `sql.complete_library_work.trigger`.

The dated reviews below refer to the source snapshots they identify. The
adaptive/current-main candidate requires a fresh correspondence check. The
seven conformance schedules observe selected events. Positive heartbeat join,
ambiguous token retirement, joined physical-source settlement, release of the
last admission alias, and native closure remain outside those observations.

## Current-main item pin reconciliation — 2026-11-18

PR1676 head `804633cb4` is integrated with main `965900224` without changing
incoming Rust, SQL, model, configuration or toolchain bytes. Main moved
claim execution into `claim_attempt` and `local_claim_verdict`, and split
`CLAIM_SQL` into predicate macros. The former state-predicate anchor now
selects `macro_rules! claim_state`; keeping only that item would lose the
rest of the formerly pinned claim statement. Eleven additional dependency
rows pin the statement/verdict constants, moved helpers and extracted
predicate macros. The existing mutation checks exercise every moved item.

The selected library candidate listing retains `admissible_only: false`.
The daemon records the incoming Skipped/Settled/Proposed classification;
claim acknowledgement and deadline resolution retain their existing wait
and authority boundaries. The finite models do not establish local-replica
application liveness or qualify the new title/artifact admission paths.
Only the nine drifted item pins across the three packages are refreshed.
Source correspondence is separate from affected formal smokes and full
Main promotion qualification; historical receipts retain their identities.

## Item pins replace whole-file pins — 2026-11-15

Paul ruled on 2026-11-15 that a mapping pins the anchored item, not the whole
source file. Each action and boundary row now records the item its anchor
selects, and each conformance test pins its own function;
[the README](../durable-jobs/README.md#source-pins-cover-the-anchored-item)
defines the items and the hash. The migration ran at main `40cc6460d`, where
every whole-file pin matched.

**Coverage changed, and this is what it is now.** Rows anchored on a match
arm of `perform` or `poll_work` pin that function without the bodies of the
other arms. Every other row pins its whole function, including
`heartbeat.queue.deadline`, whose deadline channel and fence are built in
`ActiveBackgroundJob::start` before the anchored task is spawned. That row
named `ActiveBackgroundJob::claim`, a function that does not exist; it now
names `::start`, and the check requires each row's symbol to hold its anchor.

A new `dependencies` list in `correspondence.json` pins 45 same-file
functions and constants the pinned items read: the claim, settlement and
fence helpers of `background_jobs.rs`, `RELEASE_ATTEMPTS` and
`RELEASE_RETRY_DELAY`, the request helpers of the worker and its environment,
`trait ClusterJobAuthority`, and the fixtures the seven conformance tests
stand on in `library_work.rs` and `formal_publication.rs`.

**Accepted loss.** A fixture's own helpers, and anything in another file
except the trait above, are not followed.

No model, configuration or property changes. This is a change to the drift
check, not review or execution evidence.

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
| Probe-only admission: no heavy permit and no CPU/GPU bundle; `fragment_worker_idle` is always true for it, so heavy-lane occupancy never raises pressure ([`construct.rs`](../../crates/plurxd/src/transcode/manager/construct.rs)) | Operation progress `Admission`, `DropAdmission`, `AdmissionUntilJoined`, `AttemptCleanup`; durable jobs `PauseSource`/`ResumeSource`; worker refinement boundary `select.admission_pressure` | Yes: the admission is still one owned object, held in the environment's `Arc` through `JoinWork` and dropped after release. Removing heavy-lane pressure only removes optional pause and pressure schedules; a subset of the modeled schedules keeps S8 and the safety results. Foreground source pressure still reaches the Linux source driver. Operation progress's `Admission` premise (try-only) describes the `library-work-v1` path; the targeted path skips `admit_fragment` and `Tick` pressure cancel and does not instantiate it | None |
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

## Scan stack and canonical bootstrap — scoped source audit on 2026-11-04

Codex agent `/root/recovery_design_audit` reviewed the frozen
[library environment](../../crates/plurxd-app/src/library_work/env.rs) correction
against `460d8e6d3ec494f2335ed4bbdfa6601f54bfa380`. All 13 prior environment
fingerprints match the base, and retained anchors remain unique. Refresh those
13 existing action/boundary source pins and the containing correspondence
hash; retain all 57 actions, 18 boundaries, trust classifications and seven
selected schedules. This is an authored audit, not independent review or an
execution receipt.

The extracted `probe_work` factory heap-pins `process_library_requests` before
the generic scopes receive it. Direct await preserves task-local probe input,
budget, cancellation and pause bindings. The existing outer work future still
owns its publisher and domain reference; admission stays retained until joined
work releases it. `CancelWork`, `JoinWork`, publisher drop, domain release,
queue retirement, environment field order and shared driver bodies are
unchanged. Heap allocation supplies no new authority transition or fairness.

The related [canonical version-4 bootstrap correction](../durable-jobs/CONTRACT.md#scan-stack-and-canonical-bootstrap--scoped-source-audit-on-2026-11-04)
preserves the existing exact DDL/marker validation and resource view. Startup
and schema installation remain outside this closed worker correspondence.
Neither native stack exhaustion nor heap allocation is modeled. The PR's
future-size check and ordinary-stack empty scan are separate runtime evidence;
they do not prove a full UI/media scan, whole-daemon progress, or source reboot
recovery. Model, configuration, bounds, properties, fairness and historical
receipts are unchanged; fresh static/TLC results remain separate evidence.

## Verified host-reboot recovery — scoped source audit on 2026-11-04

Codex agent `/root/recovery_design_audit` compared source `88fa37663` in
[PR #1378](http://forge.lan:3000/noirr/plurx/pulls/1378) with
`edf6d08faf549554b9892dee582406ff79af1c97`. The agent contributed recovery
implementation/tests; this is an authored source audit, not independent
review or execution. All 18 affected action/boundary source fingerprints
match that base before refresh, and every retained anchor remains unique.

The only selected-worker file delta is
[queue ownership](../../crates/plurxd-admission/src/background_jobs.rs) passing its
exact Store to source-journal cleanup. Acquisition, claim/renewal, binding,
token/publication locks, queue heartbeat join and retirement retain their
implementations. The 57 actions, 18 boundaries, trust classifications and
seven selected schedule definitions remain. `FinishRetire`'s gap now explicitly
retains post-retirement physical settlement and journal cleanup outside the
modeled transition and its liveness result.

[Custody integration](../../crates/plurxd/src/source_custody.rs) and
recovery (`source_custody/recovery.rs`, removed by source-lease step 2) additionally
persisted active-reader evidence, reconciled aborts against the exact Store,
and settled only after independently verified host reboot; source leases now
replace both (`docs/server/SOURCE-LEASE-AS-BUILT.md`). They are external
source dependencies, not extra actions in this closed correspondence inventory.
The [durable contract](../durable-jobs/CONTRACT.md#verified-host-reboot-recovery--scoped-source-audit-on-2026-11-04)
and [operation wait map](../operation-progress/WAIT-MAP.md#verified-host-reboot-recovery--scoped-source-audit-on-2026-11-04)
record the broader source audit and explicit dependency pins. Changed-boot
proof, descendant termination, durable directory publication, fallback-Store
isolation, legacy preparation and successful physical recovery are not proved
by this model or its existing paired-worker schedule.

Startup/scheduler recovery can wait on filesystem and Store work before a
library worker is dispatched. An unchanged boot or missing evidence can keep
source custody unavailable indefinitely. The model's external-return and
fairness premises neither force a reboot nor prove those new paths terminate.
The new crash/replay tests are runtime regressions, not additions to the seven
mapped worker schedules or a refinement argument.

Refresh only the 18 whole-file source pins and containing correspondence hash,
plus the explicit `FinishRetire` gap. Model, configuration, bounds, properties,
fairness, checker and historical receipt identities remain unchanged. Fresh
static/TLC smoke and independent Astra review are separate evidence.

## Playback startup custody — scoped source review on 2026-11-03

Codex agent `/root/other_formal_correspondence` compared base
`bd213c81942175f591912e4bb0a2cc10f2a7a195` with source candidate
`594210a783986d4da5ec7184f0895433ffe98b90`. Every previous mapped source
fingerprint matches the base. The detailed source audit and external waits
are in the [operation-progress wait map](../operation-progress/WAIT-MAP.md#playback-startup-custody--scoped-source-review-on-2026-11-03).

[Queue ownership](../../crates/plurxd-admission/src/background_jobs.rs) adds custody
registration/activation before heartbeat startup and joined-source settlement
after heartbeat join and token retirement. Settlement awaits durable local
journal persistence, replicated proof and exact custody deletion, retrying
without a local completion bound. Thus `FinishRetire` retains its existing
queue meaning; its source anchor also contains an additional unmodeled wait
before `DropAdmission`. A model cleanup result does not prove this wait ends.

[The environment](../../crates/plurxd-app/src/library_work/env.rs) retains the
physical admission `Arc` in the awaited work future. Work join still precedes
domain release, queue retirement and physical admission drop. Linux source
pressure now uses verified pause and durable source-slot reacquisition inside
that future; other-platform source pressure selects cancellation. These source
slots are distinct from modeled physical admission. Custody, pause/resume,
byte pacing, private input, process-group quiescence and settlement replay
have no state/action/fairness mapping or schedule coverage in this package.
Additional core claim eligibility and paused-reservation renewal states also
remain outside the model. Neither selected lock facts nor existing filesystem,
backend and runtime premises establish progress through these new mechanisms.

[The library entry file](../../crates/plurxd-app/src/library_work.rs) only adds
the probe-input module declaration; its selected bodies and test schedules
are unchanged. [The storage schedules](../../crates/plurx-core/tests/store_contract/formal_publication.rs)
only gate an `Arc` import by their existing feature. These source edits add
no schedule execution evidence. Retain every action/boundary, exact anchor,
trust classification, schedule and gap; refresh only their reviewed source
fingerprints and the containing correspondence fingerprint. Model/configuration
bytes and historical qualification identities remain unchanged. This authored
audit supplies no independent review, new execution, simulation proof or
custody/pause liveness guarantee.

## Original queue heartbeat delegation — scoped source review on 2026-11-04

Source `d39b42631656b1962f183f2561f2422ffb635d9d` changes the shared
heartbeat carrier from a raw handle to core `OriginalUnitTask`. `FinishJoin`
now names the actual retained-handle poll in
[core application custody](../../crates/plurx-core/src/adaptive_resources/runtime/application.rs).
The separate `heartbeat.queue.stop_join` boundary continues to name
[`JobFence::finish_original_controller`](../../crates/plurxd-admission/src/background_jobs.rs):
its original heartbeat owner mutex now serializes the `OriginalUnitTask`
selector across waiting, not the actual `JoinHandle`. It requests stop of the
same original heartbeat and releases that selector mutex before token-state
retirement.
Core's synchronous group mutex spans only a poll, never an await. Cancelled
waiters preserve the same handle; failed join stays sticky and skips retirement.

The durable-jobs and operation-progress source tables also pin this shared
core dependency. Their other refreshed whole-file pins cover controller
ownership and encoded-static-only coordination in `state.rs`; selected library
claim, bind, renewal, completion, settlement and scheduler bodies are unchanged.
Static M binding is not used by the selected library workers and is not added
to any model. `FinishJoin` stays descriptive, `abstraction` and `unchecked`;
the existing selected-driver schedules do not directly observe positive join.
Models, configurations, action/boundary inventories, properties, fairness,
validators and historical qualification scopes are unchanged. Offline mapping
checks are separate from model execution and supply no new refinement,
progress, native-close, last-alias or M0 acceptance.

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

## Selected source binding refresh — 2026-10-22

The 16 `background_jobs.rs` bindings were compared from their exact prior
source hash at `a86448723ec67e24ec8c1739e0df209bf4519e9c` to
`ec8101dc62975b842e50e02e47a36709e5f6400e`. The sole source delta adds the
Linux `publish_dv_title` method outside the selected library path. Library
candidate probing/claim dispatch, queue heartbeat authority and renewal,
queue-token locking, expiry notification, heartbeat join and claim retirement
retain their prior implementations. Only these 16 source hashes and the
mapping's containing correspondence hash were refreshed; anchors, trust,
schedules, gap text, model and configurations are unchanged.

The queue-heartbeat, lock-boundary and durable-expiry gaps below remain open.
This binding disposition supplies no new schedule execution, qualification,
state/action/fairness simulation or title-publication/liveness claim. In
particular, local queue-loss notification still does not establish durable
queue expiry, and the paired production schedule still proves sequential
completion after durable claim refusal rather than simultaneous domain
contention.

## Event projection — selected orders, not complete traces

The test-only task-local observer in
[`library_work.rs`](../../crates/plurxd-app/src/library_work.rs) reports these
events from the real `work_library_queue` path:

`Claimed`, `DomainUnavailable`, `DomainAcquired`, `Bound`, `Processing`,
`BeforeScan`, `QueueLoss`, `DomainLoss`, `Pressure`, `WorkJoined`,
`BeforeCompletion`, `CompletionReconciled`, `ReleaseStarted`,
`ReleaseFinished`, `Finished`, and `AdmissionDropped`.

The tests project selected observations onto the worker lifecycle relation in
the model: a worker reaches a loss or pressure arm while request processing is
paused at `BeforeScan`; the worker cannot begin release before that processing
future resumes and returns; release finishes before retirement and admission
drop. W3, W4, and W5 assert that partial order directly. W1 observes W1
holding a source-I/O reservation while a second node's distinct job remains
queued and unclaimed; after W1 releases capacity, W2 retries and both complete.
It does not observe a domain-unavailable yield. W6 observes completion reconciliation
after a committed completion reply is dropped, then reads the completed row.

The event stream is not a complete serialization of all TLA variables. The
tests assert these selected source/model ordering constraints; they do not
translate every observed event into a TLA action and check full trace
membership. The mapping and any unchecked transition remain visible in
`correspondence.json`.

## Seven schedules — what each one establishes

| ID | Exact Rust test | Observed behavior |
|---|---|---|
| W1 | `library_worker_two_jobs_contend_at_the_durable_queue_and_both_complete` in `library_work.rs` | Two node-specific JobManagers share the real store. While W1 is paused, W2 cannot claim its distinct `metadata_refresh` job because the queue's `source_io` reservation is occupied. The test checks the request stays pending and the job stays queued with no claim, failed attempt, or changed eligibility time. W1 completes; W2 then retries immediately and both real pipelines complete serially. |
| W3 | `library_worker_domain_loss_joins_before_release_and_admission_drop` in `library_work.rs` | Domain-loss notification while processing is held at the pre-scan checkpoint; the processing future returns before release, retirement and admission drop. |
| W4 | `library_worker_queue_loss_joins_before_release_and_retirement` in `library_work.rs` | Local queue-loss notification while processing is held at the pre-scan checkpoint; the processing future returns before release and cleanup. The durable job is queued after retirement. |
| W5 | `library_worker_admission_pressure_joins_before_release_and_drop` in `library_work.rs` | Test-only pressure selection while processing is held at the pre-scan checkpoint; the processing future returns before release and admission drop. |
| W6/S4 | `library_worker_reconciles_lost_completion_acknowledgement` in `library_work.rs` | The real worker commits completion, loses its acknowledgement, rereads durable state and observes the public projection `succeeded`. |
| S1 | `formal_publication_library_captured_token_completes_while_durable_owners_current` in `formal_publication.rs` | A captured token is submitted directly to Store and succeeds while both durable owners remain live; the submitted `Failed` result is recorded as `failed`. |
| S2/S3 | `formal_publication_library_completion_after_release_and_rebind_is_rejected` in `formal_publication.rs` | S2 checks refusal after releasing the domain lease while the old queue token remains current. It then settles that attempt with the worker's five-second yield policy; the request stays pending and the queue reservation is released. A distinct metadata job claims at `now + 4`, before the old retry is eligible. S3 rejects the old completion after both queue yield and domain rebind; it does not isolate higher-domain-fence rejection. The new owner completes its request. |

W1 uses two different durable jobs and separate node-local managers, matching
the production dedupe identities and manager scope. W2's first attempt is
refused at durable queue admission while W1 holds the shared source-I/O
reservation; it never reaches domain acquisition, binding, or the unavailable-
domain yield path. Once W1 completes, W2 retries without a yield delay and
performs the second full worker path. The test does not claim simultaneous
claims or scans, nor does it isolate domain contention.
The test-only `JobManager::test_new_for_node` constructor in `state.rs` gives
each worker a distinct node identity; it is fixture setup, not a production
transition. The qualification source manifest binds this helper's bytes.

`BeforeScan` fires inside `process_library_requests` immediately before the
call to `run_scan`. In W3-W5 the gate prevents that call from starting until
after the cancellation arm has run. `WorkJoined` therefore proves that the
held processing future returned before cleanup; it does not prove that a
filesystem walker or spawned resource child had started and joined. The
blocking-walker/child-join behavior is source-traced only (`PRM-fs`) and is
not a tested cancellation schedule.

S1 is a backend-authority schedule, not an in-flight dispatch schedule. It
captures the queue token and domain lease, then calls Store while both durable
owners remain current. It does not locally revoke a fence or pause a production
facade write after dispatch and before revocation. That late-apply history
remains model-only and unchecked by Rust.

## Unchecked paths — where the schedule stops

W4 injects only the local queue-loss notification. Production retirement
settles the still-owned job to `Queued`; the test does not invalidate durable
queue authority, wait for queue TTL expiry, or claim that local revocation
rolls back a detached write.

S2/S3 does not isolate the higher-domain-fence predicate: S3 follows S2's
domain-only check, but then also yields the old queue attempt before claiming
the replacement. Thus S3 has both stale queue authority and a changed domain
owner. The yielded request stays pending for its retry; the test does not
retire it before checking the old completion.

S5 (renewal committed with its acknowledgement lost), renewal deadlines and
heartbeat ordering are unchecked. The heartbeat runs in a spawned task and
does not inherit the task-local test barrier. Ambiguous release acknowledgement
and exact-token retry, repeated release failure, domain expiry, detached
release application, injected work faults, and lost settlement are also
unchecked. The correspondence file marks these rows explicitly; storage-only
coverage is not worker coverage.

The model's single settlement transition does not distinguish retry from yield
or represent the production `failed_attempts` increment. Its cancel schedule
also abstracts over cancellation-versus-settlement timing: the worker tests
observe release before settlement on cancellation, while completion may have
been dispatched before cancellation. Those differences are recorded as model
abstractions, not Rust refinement claims.

## Commands — compile now, execute schedules only after review

The pinned daemon compile and Clippy checks passed for source commit
`9adc50ca320244e2368803db33edbcdd17183545`. The feature-gated core contract
compile and canonical formatting check also passed after the F1/F3 correspondence
update; no unit or model tests have been executed:

```bash
CARGO_TARGET_DIR=target-worker-refinement rustup run 1.97.1 cargo check -p plurxd --all-targets
CARGO_TARGET_DIR=target-worker-refinement rustup run 1.97.1 cargo clippy -p plurxd --all-targets -- -D warnings
CARGO_TARGET_DIR=target-worker-refinement rustup run 1.97.1 cargo check -p plurx-core --test store_contract --features hiqlite-contract-tests
rustup run 1.97.1 cargo fmt --all --check
```

After final review, the focused unit commands are:

```bash
rustup run 1.97.1 cargo test --locked -p plurxd-app --lib library_worker_ -- --nocapture
rustup run 1.97.1 cargo test --locked -p plurx-core --features hiqlite-contract-tests --test store_contract formal_publication_library_ -- --nocapture
```

The first filter selects library worker tests. The second selects
two library publication schedules against the contract backends,
including the Hiqlite contract backend. Neither unit command nor any model
configuration has been run in this phase. The source tests and model configs
are conformance evidence for selected schedules and assumptions; they do not
establish mathematical refinement of Rust.

## Production lifecycle extraction

The driver now executes effects from the actual shared Rust controller; [its table](../worker-control/CORRESPONDENCE.md) records the local proof boundary and related existing actions. The current source mappings include that controller body. The older model/schedule receipts remain attributable to their actual candidates; a refreshed source hash is not a new execution of a historical schedule. New driver ordering qualification is recorded by the current [admission ledger](../../docs/cluster/RUST-ADMISSION-REFINEMENT-STATUS.md).
