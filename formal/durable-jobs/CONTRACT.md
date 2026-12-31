# Durable-job contract — connect finite authority transitions to source

**Status:** original package qualified. The review history below records
local results for the 18 updated configurations. The adaptive/current-main
integration requires its own CI and promotion qualification.
**Initial checked source:** `663b3aa548`.
**Scope:** bound `library_scan` and
`metadata_refresh` workers calling `insert_item_fenced`.

Companion to [README.md](README.md), which gives the reproducible commands,
and the [pilot proposal](../../docs/cluster/FORMAL-VERIFICATION-PILOT-PROPOSAL.md),
which owns acceptance. The transition correspondence below is a **reviewed
source mapping**, not an automatic refinement proof. Item hashes in
`mapping.json` detect drift in the reviewed dependency set; they cannot prove
that set complete or that the abstractions are correct.

The historical correspondence includes the adaptive boundary review at
`be610d6472b8717bc034e45404141ef0854c4bf2`, title analysis at
`7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37`, subtitle admission at
`c3d764a01`, the scoped merge of `5ac9d8f25` with repair `59c648db`,
and the scan and bootstrap audit at `460d8e6d3` with its pinned follow-ups.
Those reviews describe their named source snapshots.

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

## Composed main/effort source correspondence — 2026-10-28

The resolved merge combines maintenance `96ab7f0e82de` and main
`66a33d723096`. The exact resolved source bytes are recorded in `mapping.json`;
this source-only review does not qualify the new merge or transfer either
parent's execution receipts. Earlier review and model qualification identities
below remain historical.

Main's caption-kind demand predicates, managed-v2 active resource view, exact
predecessor/transaction guards and strict rewind fixtures are retained. The
selected library kinds keep their source-domain/provider requirements. Caption
work can compete for existing resources; caption fairness and online schema
upgrade correctness remain outside these finite models. The progressive speech
path retains the effort's original restart admission through its capacity wait
and the admitted work; this adds no native-close or resource-refund witness.

The effort's `finish_original_controller` anchor, retained heartbeat/token mutex
and acknowledged/resolved retirement abstraction remain authoritative. The old
move-consuming `finish(mut self)` anchor is not restored. Failed joins,
ambiguous retirement, last-alias release, native closure and the separate title
requalification read/bind TOCTOU keep their recorded limits. Queue renewal and
resource-currentness SQL are byte-identical to both parents; the selected
fragment admission remains try-only. Conformance registration is unchanged. The
formal-publication module is identical to maintenance; its sole difference
from main relocates an Arc import into the replicated test module.

Six distinct mapped files require new whole-file pins: the shared queue,
replicated store, SQLite store, conformance parent, daemon state and transcode
manager constructor. Every mapped anchor remains unique. Both parents' source
reviews and exclusions, including main's subtitle/managed-v2 authority and the
effort's title/Linux-cfg review, are preserved. Models, configurations, bounds,
fairness premises, properties, action/check/test inventories and validators do
not change. No tests, compilers or models ran for this correspondence review;
no new acceptance or qualification is claimed.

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

## M7 title settlement and schema extensions — 2026-11-28

The independent source review checked the M7 changes to the shared Store
trait and adapter, which add eleven methods on the DV title path. A
maintenance sweep admits only an eligible settled title
without an active title job. Its own queued job authorizes reopening. The
new enqueue predicate is scoped to `dv_title_scan`.

`TITLE_JOB_OWNERSHIP` checks the DV title claim and generation. `publish`
substitutes that guard in `PUBLISH_SQL`, which recognizes a replay before
checking ownership and returns a conflict if the observed fit has changed.
The outcome trigger accepts only a successful `publish_dv_title` command
carrying M7 and writes the extension table. The Hiqlite installer adds the
same extension tables that SQLite appends as v142–144 after source leases.
The selected library bind, renewal, cancellation and `insert_item_fenced`
authority transitions retain their existing correspondence. The model and
configurations retain their prior identities. The requested lane records its
own smoke results.


## Expired-lease sweep under source leases — port review on 2026-11-27

PR #1728 replaces physical source custody with expiring source leases. The
sweep keeps its statement, grace, attempt budget, `lease_expired` fragment and
voter-gated caller, but drops the previous-reader custody clause:
`claim_previous_reader` no longer exists (the successor fence does not wait
on its own lease; see SOURCE-LEASE-AS-BUILT). The sweep needs no source
clause because it admits nothing: the next claim of the requeued row runs full
source admission. The requeue does not delete the expired worker's lease
(`source_lease_job_settled` keeps an expired owner's lease to expiry plus
grace), so it stays charged to other claims through its grace on each
claimant's clock; `EXPIRED_LEASE_SWEEP_GRACE_MS >= SOURCE_LEASE_GRACE_MS` is
asserted but not load-bearing. The `ExpireSweep` model action has no custody
guard and releases `held` for the job at once, which is laxer than the kept
lease; the model does not represent the own-job ghost overlap a takeover
allows during the grace. The model is unchanged; the row for the removed
macro is dropped and the remaining pins are refreshed.

## Expired-lease sweep — model and source review on 2026-11-26

`requeue_expired_running_jobs` returns an expired running job to `queued`
with the takeover's revocation and no successor (`ExpireSweep`). The claim's
attempt budget, `lease_expired` attempt-error and previous-reader custody
fragments are now macros shared with the sweep; `CLAIM_SQL` expands to the
same statement text, and the trait, adapter, `claim_state`,
`claim_source_holders` and `CLAIM_SQL` pins are refreshed with the new
sweep and fragment rows. Review fixes add the sweep grace, move the caller
behind the voter gate, and pin `background_job_settlement_effects`,
`background_fragment_interest_failed`, the grace constant and
`maintain_background_queue`; the model is unchanged and the smoke profile
was rerun. Model `a992eb158a07`: all 18 registered
configurations returned their expected verdicts in one local `full` run
(clean governed inputs at `9e25e97b9`; baseline 33,608,489 distinct states
in 477 s, lifecycle 11,754,965 in 139 s). This is development evidence;
CI and promotion qualification remain separate.

## HDR integration with item pins — 2026-11-18

Main `1d350d82` introduces item pins and the reviewed claim/predicate
closure. Every incoming item pin and dependency is retained. The mapped
custody activation and TranscodeManager producer items remain byte-identical;
the HDR changes in those files lie outside those pinned items. No item hash
is refreshed. The dated whole-file review below remains historical context.
Models, configurations and prior qualification identities are unchanged;
this source review does not claim new TLC or runtime execution.

## HDR playback ownership — scoped source review on 2026-11-17

Codex compared PR #1727 at `19266fde08e2` with main `e59cd50c69b1`.
An independent Sol source review checked the changed ordering and model
boundaries. This correspondence review records no new runtime execution,
TLC qualification or refinement theorem.

| Changed source behavior | Model relationship | Correspondence and remaining runtime obligation |
|---|---|---|
| `produce_encoded_output_job` and `produce_copy_output_job` explicitly pass `Priority::Background` to their recipe requests | The producer's `publication_fence` path remains domain-only, outside the selected bound `library_scan` / `metadata_refresh` publication model | These are the only two producer changes. Publication guards, claim/binding/token authority and fenced SQL are unchanged. Background priority grants no publication authority; resource availability and scheduling fairness remain external premises. |
| Source telemetry enqueues its policy command under the observer publication mutex, then awaits the authoritative reply outside that mutex | The custody mapping is a recovery dependency outside the model; `PauseSource` / `ResumeSource` and `S8_PausedSourceIsUnreserved` do not prove byte-service or physical-stop behavior | `finish_projection` must succeed before held reads are released and rolling is published; send/reply failures still propagate. Revocation prevents retired observers from publishing but is not evidence of physical source termination. SourceInput/read/child/writer joins retain physical custody through settlement. |

The custody activation body is byte-identical; the whole-file change includes
meaningful enqueue/acknowledgement ordering, not merely formatting. Observer
identity/epoch fencing and enqueue-versus-retirement ordering remain runtime
obligations, covered by the existing observer-lifetime and explicit-admission
regressions named in PR #1727. Their definitions are not execution evidence.
Only the four affected dependency fingerprints across this package and
operation-progress, the producer citation, and these review records change.
Model, configuration, property, fairness and historical receipt bytes remain
unchanged. Anchor uniqueness detects ambiguity, not semantic correspondence.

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
source file. Each row now records the item its anchor selects (`scope`,
`item`, `item_sha256`); [the README](README.md#source-pins-cover-the-anchored-item)
defines the items and the hash. The migration ran at main `40cc6460d`, where
every whole-file pin matched, so each pin records source already reviewed.

**Coverage changed, and this is what it is now.** A whole-file pin caught any
edit to a mapped file. An item pin catches an edit to the item, so the 126
original rows were reviewed for claims that live outside their item:

| What | Rows |
|---|---|
| Every original row pins a named item. The one match-arm anchor (`Request::Bind => {`) pins `fn perform` without the bodies of the other arms. The `artwork_retry_pass` and `genre_backfill_pass` citations pin their whole function, because the publisher is taken after the anchored `match`. | 126 |
| Same-file functions and constants an authority row reads: the claim/renewal windows and codecs of the queue protocol, `ATOMIC_PUBLICATION_TTL_MS`, `fence_rejected`, `publication_row_id`, `lease_i64` and the seam hooks of fenced insertion, the lease SQL helpers of both backends, `with_conn`, the worker's request helpers, `acquire_job`, the producer's fenced publication path, and the fixtures the `formal_publication` conformance tests stand on. | 57 new `same-file dependency of …` rows |

**Accepted loss, by row class.** These rows keep their item pin and get no
dependency rows; an edit to something they call is no longer drift:

- `review §3 citation` rows on callers that pass `PublicationStore::unfenced`
  (`book.rs`, `genres.rs`, `local.rs`, `metadata/mod.rs`, `scan/mod.rs`,
  `run_scan`, `run_targeted`): the claim is which publisher the caller
  passes, and that is in the pinned function.
- Rows recorded as isolation or exclusion boundaries outside the model (DV
  title jobs, caption migration and continuity, managed-resource views,
  source-custody recovery, `main.rs` startup, the schema migration lists):
  they are tripwires on one item.
- The `trait BackgroundJobStore` and `impl … BackgroundJobStore for T` rows
  pin the whole trait and impl; the SQL constants they dispatch are pinned by
  their own citation rows where a claim cites them.
- Anything in another file, and anything more than one call away.

No source, anchor, model, configuration or property changes. This is a change
to the drift check, not review or execution evidence.

## Pipeline v2 probe and schedule (T5) — scoped correspondence review on 2026-11-08

Claude (`claude-opus-5-5`) reviewed PR #1408
(`claude/pipeline-v2-m5-t5-probe-interval`) against its parent T4; author
review awaiting an independent check. The only mapped change is
[`store_contract.rs`](../../crates/plurx-core/tests/store_contract.rs): it
registers the `library_schedule` test module and lists
`create_library_with_scan_interval` in the Store inventory (554). The eight
selected conformance bodies in `store_contract/formal_publication.rs` and the
formal-publication module registration are unchanged. `probe_paths` and the
six-hourly default touch no mapped worker source. No model change; the one
whole-file pin is refreshed.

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
| Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4): a `library_scan` job of generation `library-targeted-v1` requires no `source_io` key; provider keys and every other kind are unchanged ([`subtitle_managed_resources_v5.sql`](../../crates/plurx-core/src/store/subtitle_managed_resources_v5.sql)) | Durable jobs `ApplyClaim` (reservation trigger), `ApplyRenew`, `LoseResource`; see the scope statement on the claim row of the operator index | Yes: a dropped requirement only removes a refusal; the targeted job's reservations still go through the same claim and renew triggers, and existing reservations stay owned until their ordinary retirement. A drifted v4 predecessor refuses without advancing the ordinal | None |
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

## Title demand page's work filter — scoped author audit on 2026-12-31

Claude (`claude-opus-5-6`, the author of the change; effort E-8B95758775)
reviewed `BackgroundJobStore` and its shared adapter.
`dv_title_demands_through` takes the kind of title work to list, a first scan
or a re-evaluation, and its callers pass it. The method is a read that pages
maintenance demands. It does not claim, renew, fence, retry or publish a job,
and the claim still decides who runs one. The retry guard for a removed
server, in the same adapter, is a different method; neither reads or writes
what the other does. The model and its configurations are unchanged. This is
a source review, not execution evidence.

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
## Source-budget recipe requests — source review on 2026-11-09

Compared with main `8ab61a779`, the shared queue adds only the
`request_dv_fel_variant` trait method and its title-store delegation. The
conformance parent adds that method to its inventory. Current source custody,
claim, renewal, settlement, publication and authority bodies remain unchanged.
The title store reopens its demand outbox for source-bound recipe requests,
reuses queued work, and retains bounded peer receipts. These title-specific
operations remain outside the modeled library publication path. The new
runtime regression exercises them separately; defining it is not execution
or formal qualification evidence.

Only live whole-file fingerprints for the changed sources are refreshed.
Current mappings, unique anchors, model/configuration bytes and historical
qualification identities are preserved. This source review adds no fairness
premise, model transition, TLC execution or refinement claim.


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

Against `cc2ca1338`, scheduler upkeep now rechecks settlement proof and
the exact owner's current authority inside the cleanup transaction. This
preserves newly registered readers through activation and lets a renewed
background job retain its pending registration. The resource-mapping and
selected claim, renewal, binding and fenced-publication anchors keep their
existing transitions. Physical source activation and settlement are runtime
obligations outside this finite model.

## Queue observation source review on 2026-11-07

Compared with `4ddbf1229`, the shared queue adds read-only counts of recent
worker attempts and waiting manual requests. The SQLite and Hiqlite metrics
queries count expired source custody, and the daemon caches that count for
Activity and its sampler warning. These reads have no effect on claim,
renewal, physical settlement, or any modeled transition. The focused queue
regressions cover the observable rates and warnings.

## Scan stack and canonical bootstrap — scoped source audit on 2026-11-04

Codex agent `/root/recovery_design_audit` reviewed the frozen working-tree
corrections against `460d8e6d3ec494f2335ed4bbdfa6601f54bfa380`. The two previous
source fingerprints match that commit; all retained anchors remain unique.
This is an authored correspondence audit, not independent Astra review or an
execution receipt. Three existing rows change: two for the library environment
and one for the Hiqlite queue adapter. No dependency or modeled action is added.

The [library environment](../../crates/plurxd-app/src/library_work/env.rs) extracts
the concrete `probe_work` factory and heap-pins `process_library_requests`
before passing it through the probe-input and admission scopes. It remains
directly awaited in the same task, so task-local budget/cancellation/pause
bindings still cover the producer. The outer owned work future retains the
publisher and domain reference. Physical admission, `JoinWork`, completed-work
drop, domain release, queue retirement and environment field drop order retain
their prior implementations. Heap allocation changes native stack demand,
not the selected worker authority or cleanup transitions.

The [Hiqlite adapter](../../crates/plurx-core/src/store/hiqlite_background_jobs.rs)
recognizes version 4 in both managed-bootstrap success branches. Its existing
`managed_bootstrap_layout` first checks the canonical DDL shape through
`subtitle_managed_schema::bootstrap_version` and the matching singleton marker.
The repair therefore preserves an already canonical version-4 resource view;
it does not accept an arbitrary version marker, replace that view, alter SQL
guards, or change claim/renewal/bind/publication protocol. Membership and node
identity checks remain outside and unchanged. Startup/schema convergence is
not a transition of this worker model.

The PR records separate runtime evidence: the actual scoped future shrinks
from 16104 to 64 bytes, the driver future is 656 bytes, and an empty-library
scan completes on the ordinary daemon worker stack with zero scan errors.
That limited scan does not qualify media parsing or the full UI. The real
one-voter bootstrap/reopen and identity-drift rejection regression is separate
from TLC. Future-state size does not prove the whole native poll-stack bound,
and no old-base comparison establishes when the stack problem was introduced.
Model/configuration bytes, bounds, properties, fairness, source-custody proof
obligations and historical qualification identities remain unchanged.

## Verified host-reboot recovery — scoped source audit on 2026-11-04

Codex agent `/root/recovery_design_audit` compared source candidate
`88fa37663` in [PR #1378](http://forge.lan:3000/noirr/plurx/pulls/1378) with
`edf6d08faf549554b9892dee582406ff79af1c97`. All five affected previous
whole-file fingerprints match that base. This is an authored correspondence
audit: the agent contributed implementation and tests, so it is not an
independent review. The PR owns subsequent Astra review and execution.

The [queue Store](../../crates/plurx-core/src/store/background_jobs.rs)
adds an exact physical-custody lookup and delegation. Its claim, renewal,
binding, cancellation, settlement and publication SQL is unchanged.
[Resource helpers](../../crates/plurx-core/src/store/background_jobs_resources.rs)
expose the existing canonical owner key without changing its body and add
a consistent exact-owner read. Neither equality nor absence is a new proof
of physical termination or authority to publish. The existing ledger's
claim veto and actual-reservation publication guards remain in force.

[Daemon cleanup](../../crates/plurxd-admission/src/background_jobs.rs) passes its exact
Store to journal cleanup. In the reviewed tree, the scheduler in `state.rs`
retries verified recovery before ordinary settled-custody replay;
[startup](../../crates/plurxd/src/lib.rs) configures the exact Store/backend
and attempts recovery before producers. Selected worker acquisition, binding,
publication, heartbeat retirement and drop order retain their prior bodies.
These new filesystem/Store calls are additional external waits, not modeled
transitions or an eventual-recovery guarantee.

The mapping refreshes 17 existing rows and adds four explicit dependency pins
for startup, [custody integration](../../crates/plurxd-media-core/src/source_custody.rs),
recovery (`crates/plurxd/src/source_custody/recovery.rs`, removed), and the
host helper (`scripts/source-custody-recovery`, removed). Those pins expose future
drift; they do not map physical reboot proof into `DurableJobs`. Same-machine
boot identity, descendant termination, fsync durability, aborted-activation
reconciliation, exact-Store isolation and safe legacy challenge preparation
remain runtime obligations in the
[recovery plan](../../docs/server/JOB-QUEUE-ROOT-CAUSE-AND-FIX.md). Same-boot
or unproved ownership may still block indefinitely. No model result proves
that source custody becomes available or that a real scan completes.

**Identity-source corrections (2026-11-04):** subsequent recovery-module
dependency refreshes require both actual-host inputs, read-only bound at
`/run/plurx-host-machine-id` and `/run/plurx-host-boot-id`, for native services
and containers alike. Missing container markers never establish native
execution; neither image-local `/etc/machine-id` nor a namespace's `/proc`
boot UUID is a fallback or physical-stop proof. Machine identity must be
nonzero, and host boot identity a canonical nonnil UUID. Missing or invalid
input retains custody without automatic recovery. These external proof
prerequisites supply no additional modeled transition or guarantee.

All previous exact anchors remain unique. Model, configuration, bounds,
properties, fairness, toolchain and historical qualification identities are
unchanged. Fresh static/smoke receipts remain separate from this audit and
from runtime crash/replay evidence; no new refinement theorem is claimed.

## Source pause — finite correspondence on 2026-11-03

The source audit compares each drifted file with the Git version whose bytes
match its previously admitted whole-file fingerprint. Current runtime source
is `594210a783986d4da5ec7184f0895433ffe98b90`. This is an author source review;
previous independent reviews and execution receipts retain their historical
source/model identities. New static and bounded executions are separate
receipts, not renewal of the earlier full qualification.

The queue changes are substantive: `RENEW_SQL` and `CLAIM_RESOURCE_SNAPSHOT`
accept an exact paused source owner when its physical source reservation is
absent. Claim admission additionally consults source occupancy and foreground
permission. A hash-only refresh would miss this difference. The model now
records a stable job/node/boot/claim/fence pause identity and one selected
source key. `PauseSource` removes that key's reservation; `RenewCover` permits
its exact paused substitute only for renewal/replay/resolution; `ResumeSource`
reinstalls it under the current live owner and slot guard. Revisions may
advance while stable ownership remains. A stale fence/boot/claim cannot
substitute for the current paused owner. The record may retain obsolete
identity diagnostics; exact matching makes them inert after takeover or
settlement, rather than modeling the source cleanup trigger itself.

The binding implementation, publication facade, both backend publication
implementations and existing queue schema triggers remain byte-identical to
the admitted pins. Their actual-reservation `Cover` guards stay unchanged in
the model. S8 asserts no current paused source reservation. The bounded
witness composes pause, successful heartbeat delivery and replay, exact
reacquisition, then an actual insertion commit; its state invariants also
check publication authority. It uses a declared action subset of shared
`Next`, while the added positive safety configuration uses shared
`SafetyNext` without a schedule filter. Existing controls, horizons and
properties remain; positive safety configurations additionally check S8.

There is at most one pause/reacquisition pair per execution. The extra
source-pressure claim/resume veto is external; omitting that veto permits
more safety schedules, never proves admission availability. Physical
stop/join verification, custody settlement, source-byte service, indefinite
or repeated pressure and paused-worker liveness are not established. This
model supplies no permission to perform a physical read while paused.

| Reviewed changed dependency | Correspondence and limit |
|---|---|
| `background_jobs.rs`, `background_jobs_resources.rs` and [foreground SQL](../../crates/plurx-core/src/store/background_jobs_foreground.sql) | Exact paused-owner branch and source reservation removal/reacquisition mapped above; source checkpoint data and physical custody remain outside model state |
| `hiqlite.rs`, `sqlite/mod.rs`, `subtitle_managed_schema.rs` and [managed-v4 resource view](../../crates/plurx-core/src/store/subtitle_managed_resources_v4.sql) | Install the source schema and managed-v4 classification. `library_scan`/`metadata_refresh` still require source and provider rows; prepared-artifact exclusions do not reclassify them. Online migration correctness remains ordinary runtime evidence |
| `plurxd/background_jobs.rs`, `library_work.rs`, `library_work/env.rs`, `state.rs` | Source registration, budgets, owned probe input and settlement replay surround the existing library route. Bind-before-work and selected publication call sites remain; local source-driver progress/cleanup is outside this finite authority model |
| `transcode/manager/produce.rs` | Source budgeting and offline child ownership change the previously classified domain-only/out-of-scope route; no new bound library publication caller is admitted |
| `store_contract/formal_publication.rs` | Only the `Arc` import gains its Hiqlite-test condition; the eight selected conformance test bodies are unchanged |

The mapping refreshes 43 whole-file rows across 11 inspected files and adds
foreground-schema and managed-v4-view dependency pins. The historical review
§2 renewal citation is retained but its exact anchor now includes both the
real reservation predicate and exact paused alternative. This is not anchor
removal or a claim that the new physical source subsystem was proved.

**Observed checks (2026-11-03):** pinned Temurin 21.0.12+8 and TLC 1.7.4,
model SHA-256
`9ffa3459040c8b076af85370712a11f1c932ed204be3c6e57142142578fda2fe`,
mapping SHA-256
`d7680ca828c88fce963ee13c0c57f345a51b81bd9c2fea140607c03db07c31ed`.
The static `check-mapping --package durable-jobs --affected-base bd213c819`
reported no source drift. Single-configuration runs completed for
`source-pause.cfg` (8.069 s, exhaustive finite safety),
`witness-source-pause.cfg` (1.302 s, the named witness with 11 trace states),
and the existing `smoke.cfg` (7.719 s, exhaustive finite safety). The
`baseline.cfg` run completed in 688.180 s with 257,837,060 generated states,
31,710,453 distinct states and zero queued; `lifecycle.cfg` completed in
310.809 s with 84,457,632 generated states, 11,222,402 distinct states and
zero queued. The other 13 controls, recovery and witness configurations
returned their expected outcomes in 27.824 s combined. Each registered
configuration ran once, with no failures or retries. The existing
registry-profile unit assertion also passed.

All 18 per-configuration receipts bind identical model, mapping, runner and
input hashes, as checked by the task's `configuration-receipts.json` index.
The five positive/new-case receipt IDs are `20261103T191359.798063Z`,
`20261103T191401.511107Z`, `20261103T191425.267863Z`,
`20261103T191553.163147Z` and `20261103T191552.079302Z`; the index identifies
all remaining individual receipts. Each receipt retains its actual
single-configuration qualification label. This is local coverage of all
18 registered configurations on the exact recorded dirty source/model
snapshot; it does not establish authenticated CI custody or replace the
promotion gate. All 18 task-owned checker metadirs were removed after their
runs; receipts, raw logs, traces and hash/config evidence remain (about
0.76 MiB total), with the pinned toolchain cache retained separately.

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

## Test-only schema expectation — scoped source review on 2026-10-29

Against incoming main `10f45ae5f2619ab3e807b5576bf6ffb39ade6e86`, the
repair changes only the upgraded-version expectation in
[the translation schema tests](../../crates/plurx-core/src/store/subtitle_translation_schema.rs)
from 119 to 120. The v115 starting fixture, retained handoff assertions and
production shape recognizer and upgrade guards are unchanged. One whole-file
row pin follows those inspected bytes; its exact anchor remains unique.

Codex agent `coverage_review` inspected the source and authored this mapping
refresh; parent and independent Codex diagnose_core_failures metadata review found no issues. Selected library-worker
transitions, model/configuration/toolchain bytes, bounds, properties, scope
and historical source receipts remain unchanged. This review ran no builds,
tests or TLC and supplies no new execution or qualification evidence.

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
`d03c8abdf17dea7147e112a32fec274834151fca`. The base file hashes match the
previous pins. This agent authored the core fixture repairs; this audit is
source-author correspondence, not independent review of that implementation.
Independent Codex agent `coverage_review` reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers. That review ran no builds, tests or TLC checks and supplies no new qualification claim.

In the audited tree, `state.rs` added only a `cfg(test)` backfill module
declaration. The fixture is now mounted in the
[job manager](../../crates/plurxd-app/src/job_manager.rs). The five mapped production callers are byte-identical.
The [Store parent](../../crates/plurx-core/tests/store_contract.rs) registers
four existing caption methods, corrects the method inventory, and validates
exact empty caption/handoff extensions before historical fixture teardown.
Its `formal_publication` registration and selected examples are unchanged.
The selected library claim, binding, renewal, cancellation, publication and
cleanup transitions retain their existing correspondence. Caption methods
and historical schema teardown remain outside this finite model.

Six whole-file row pins follow the inspected source; exact anchors remain
unique. Model/configuration/toolchain bytes, bounds, properties, scope,
validators and historical source-anchor snapshots are unchanged. This audit
supplies no new runtime or TLC execution, refinement theorem, liveness,
physical acceptance or qualification. Historical receipts retain their
recorded source identities; fresh affected execution is separate evidence.

## macOS parser runtime — scoped lock refresh on 2026-10-29

Wasmtime 50.0.0 includes the [upstream Mach receiver fix](https://github.com/bytecodealliance/wasmtime/pull/14414).
The macOS-only runtime and required Cranelift dependencies change; native traps,
epoch deadlines, memory/stack limits and import restrictions remain. Tokio
1.53.1 and Hiqlite 0.14.0 remain pinned. Refresh only the live Cargo.lock
whole-file hash. Selected library-worker behavior, historical anchors, models,
configurations, toolchain and qualification identities are unchanged. This
source correspondence adds no formal execution or progress claim.

## Current validation fixtures — scoped refresh on 2026-10-29

Scoped review on 2026-10-29 of conformance parent registration: the exact Store inventory records four existing text-caption methods with new typed dispatch/absence/refusal coverage on all backends. Formal-publication module registration and selected library positive examples are unchanged. Positive caption publication on Hiqlite is not claimed. Refresh only live M2 parent correspondence; historical anchors, model/configuration and qualification identities remain unchanged; source review is not execution evidence.

The final replicated fixture review also checks the exact current tail and marker
inventories before one child-first mutation transaction. Its refusal matrix and
ordinary-bootstrap round trip are runtime checks, separate from this correspondence
record. The selected formal-publication examples and historical identities stay
unchanged.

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

## Managed-v2 fixture follow-through — scoped refresh on 2026-10-28

The test-only follow-through on `48e2acc2a` restores the current managed marker
as v2 in the owned replicated refusal fixtures. Both backend rewind helpers use
the canonical published v1/v2 DDL with a matching marker and reject populated,
partial or drifted managed extensions before mutation. Historical v1 authority
remains exact; a v1 marker cannot certify the v2 view. The v120 downgrade
inventory entry names the new managed marker definition. At that historical reviewed snapshot, the separate baseline
handoff rewind supported v115 only and its v116–v119 inventory gap remained;
these focused managed-fixture checks do not qualify a complete current-schema
historical downgrade.

Only the whole-file pin for the conformance parent module changes. Its
`formal_publication` registration remains unique and byte-identical, as does the
selected conformance module. No production queue, reservation, lease, binding or
publication transition changes. Model/configuration/property/toolchain inputs
remain unchanged; this source review supplies no new execution qualification.

## Artifact-only text translation — scoped source review on 2026-10-28

Managed v3 / SQLite v121 exempts only the new closed
`subtitle_text_translate_artifact` job kind. Its worker reads pinned, bounded,
materialized VTT bytes, verifies the original input SHA, and retains source,
model, configuration, administrative and publication authority checks. A miss
fails explicitly; Retry reacquires input before enqueue. Legacy
`subtitle_text_translate` remains source-fenced because old workers can extract
media. Old candidate-kind filters cannot dispatch the new kind; queued and
running legacy jobs are not rewritten. The upgrade requires exact v2 DDL and
marker, commits atomically, and preserves existing owners and reservations.

The selected `library_scan` / `metadata_refresh` source-domain and provider
rows, claim identity, renewal, binding, publication and settlement remain
unchanged, as do the two-reader and one-speculative-reader limits. The v3 view
and upgrade guards are mapped correspondence inputs. Caption inference,
rolling upgrades and input acquisition remain outside this finite model;
model/configuration/property/bound/toolchain bytes are unchanged. This source
review supplies no new runtime, formal-execution or qualification evidence.

## Subtitle resource admission — scoped refresh on 2026-10-28

Codex reviewed `c3d764a01` against `f2120bd9a`. The shared claim SQL adds
qualified progressive caption preparation/range demand to the reserved live
source-reader slot. A new claim requires the current operation, source,
configuration and unexpired administrative demand; a held range can retain its
exact claim-fence continuity grant while that demand remains valid. These
branches require caption job and waiter kinds. Ordinary `library_scan` and
`metadata_refresh` callers do not gain that authority. The existing two-reader
ceiling and one-speculative-reader ceiling remain unchanged.

The managed v2 resource view exempts artifact-only text model setup from
`source_io`; both selected library kinds retain their existing source-domain
and provider rows. SQLite v120 validates the exact v1 predecessor inside its
migration transaction. The replicated installer checks the predecessor marker
and exact view in one transaction, accepts a verified v2 winner after ambiguous
acknowledgement, and preserves that view during bootstrap. Existing queue
owners, leases, attempts and reservations are retained. Mapping now pins this
active view, its historical predecessor and the shape/transaction guards;
valid installed schema remains a premise, not a modeled migration theorem.

The changed queue trait/token/adapter, renewal, expiry, resource-currentness,
fenced SQLite transaction, replicated timeout and retention anchors remain
unique and unchanged. Selected library claim identity, binding, publication,
renewal and settlement authority is unchanged. Nineteen whole-file pins are
refreshed after this review; model, configuration, property, bound and toolchain
bytes retain their identities. Caption fairness, online upgrade correctness and
physical playback are outside this model. Runtime regressions for model
contention, upgrade preservation and demand-bound caption admission are separate
source evidence; this mapping refresh claims no new execution or qualification.

## Metadata-only title analysis — scoped refresh on 2026-10-28

Codex compared PR #1301 source `7d2d4a9c7` with main `77e985827`.
The two title-only trait/delegation additions expose stale-FEL selection and
analysis publication. The latter validates source identity, scanner and demand
generation, preserves another scanner's active job, and uses the existing
`publish_dv_title` trigger with `job_id` NULL. Only title probe JSON receives
the aggregate; no queue or waiter settlement row matches that NULL identity.
Title demand binding and FEL requalification remain separate from the selected
library-worker authority. The schema and trigger definitions are unchanged.

`state.rs` adds bounded fresh-title timing, local-index mode and the analysis
result offer. It changes no selected library claim, binding, renewal,
cancellation, settlement, fenced item publication or token/publication lock
order. Store-contract edits add title method names and examples; the exact
`formal_publication` registration and selected examples are unchanged.

Nineteen whole-file pins are refreshed after this source disposition; every
existing anchor remains unique. Title scanning, local index waiting and both
title publication paths remain excluded. Models, configurations, bounds,
properties, toolchain pins and historical explanatory source anchors retain
their identities. This review is source correspondence, not new execution or
qualification; fresh affected smoke receipts are separate evidence.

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

## Completion identity and fixture correspondence — 2026-10-25

Source `5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9` changes only the identity-repair result
classifier in the mapped publication file: the existing guarded annotation
set-copy may affect zero-to-many rows; the full result vector and every other
exact-one guard/mutation/postcondition/ack check remain required. Identity repair
is outside this selected model and **is not proved by it**. The shared
`atomic_publication` renewal, authority binding, wait/lock order and selected
`insert_item_fenced` SQL/anchors are unchanged.

The Store parent adds title-method inventory, strict historical empty-extension
fixtures and rejection through an already consumed fragment-analysis claim.
Its `formal_publication` registration and selected conformance examples are
unchanged. General fragment admission, historical migrations and title jobs
remain excluded; valid installed schema and selected payloads remain premises.
The fourteen publication pins and one parent-module pin track whole-file
correspondence only. Models, configurations, anchors, validators and scope are
unchanged. This review supplies no new theorem, runtime, physical-acceptance or
qualification claim; affected smoke receipts are separate source-bound evidence.

## HTTPS integration — scoped refresh on 2026-10-25

Codex reviewed source `f18c39e66954b71fcedcf8f463914f112498a518` against
`9bcfa9ca1f792d214122762981c84c85ba5b3e64`; the parent coordinator approved
the source disposition. Five drifted whole-file pins are refreshed; every
existing exact anchor remains unique.

The shared enqueue SQL moves fragment analysis/source guards before receipt
reuse. `EnqueueJob` and ordinary library admission omit `analysis_request`
and `fragment_domain`; only the fragment adapter adds them. The selected
`library_scan` / `metadata_refresh` admission and claim-token replay guards
are unchanged. General fragment enqueue receipts are outside this model's
`ReplayClaim` / `ResolveClaim` transitions and S4 claim-token ledger property.
The separate runtime receipt matrix passed replay, cancellation, reclaimed
analysis and replaced-source cases on memory/pooled SQLite and three voters;
that is runtime evidence, not a model result.

Managed-schema bootstrap now validates/preserves the installed resource view;
its mapped `QueueSql` implementation is byte-identical. Store-contract edits
repair/add fixtures while retaining the exact formal-publication registration.
`AppState` only gains the addressed-node HTTPS control field and initializer.
The lockfile adds daemon dependency edges without changing Tokio 1.53.1 or
Hiqlite 0.14.0. Valid installed schema and valid selected payloads remain
premises; this refresh claims no bootstrap, fragment-admission or TLS theorem.
Model/configuration/toolchain bytes, anchors, governed scope and rejection
rules are unchanged. Prior qualification retains its original source binding;
fresh affected smoke receipts are recorded separately.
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

## FEL qualification review fixes — scoped refresh on 2026-10-26 (2)

The PR #1290 review delta changes two mapped files. In
[dv_title_jobs.rs](../../crates/plurx-core/src/store/dv_title_jobs.rs) the
re-qualification request now selects the title demand only when no
`dv_title_scan` job for that file is queued, running or cancelling in that
preflight read. It then awaits a separate call to the existing reviewed `bind`
command. A job can be queued or claimed between that read and `bind`; the bind
command and trigger do not recheck active jobs. The added example covers an
already-running job, not this interleaving. Atomic exclusion of a newly
in-flight title attempt remains unresolved and outside this model. The verdict
counts walk
`dv_title_jobs_demand` (one row per DV title, `file_id` UNIQUE) and read each
`files` row by key instead of scanning the catalogue; a read. The store
contract gains one assertion block in the FEL example (the no-op while a job
runs). No selected-library queue, waiter, fence, lease, reservation or publication
transition changed and every anchor string is unchanged. **Model decision:**
unchanged;
`DurableJobs.tla` still describes the selected library-worker scope, which
these title-extension reads and the guarded `bind` call do not enter. Hashes
rebound; no new qualification is claimed.

## FEL qualification inside the DV title job — scoped refresh on 2026-10-26

The `claude/lp-fel-p81` delta against `origin/effort/linux-player` (b75b81fa5)
adds three `BackgroundJobStore` methods and their delegations
(`put_dv_fel_verdict`, `request_dv_fel_requalification`,
`dv_fel_verdict_counts`), their bodies in
[dv_title_jobs.rs](../../crates/plurx-core/src/store/dv_title_jobs.rs), and one
title contract example. Reviewed against the model: the verdict write is a
guarded `json_set` of one application key in `files.probe_json` (same file id,
size, mtime, Profile 7 with an EL); it touches no queue, waiter, reservation,
fence or binding row and writes no `scanned_at`, so it rotates no title
demand. Re-qualification calls the existing `bind` command (the reviewed title
demand rotation) with a binding no scanner equals; the scan worker's existing
discovery then rebinds and enqueues as before. The counts are a read. The
qualification itself runs inside the `dv_title_scan` attempt between its scan
and its existing `publish_dv_title`, under the same lease, fence and
settlement paths; preempting it cancels only its own children. The selected
library workers' bind-before-work path, claim CAS/replay, renewal and
cancellation guards, counters, reservations and `insert_item_fenced` are
untouched. All thirteen anchor strings are unchanged; the only change inside
an anchored item is the three methods appended to the queue protocol trait and
its shared adapter. The DV title extension stays excluded from this model. **Model
decision:** `DurableJobs.tla`, its configurations and properties still
describe the selected scope; nothing in them changes. Only the whole-file
hashes are rebound; no new qualification is claimed.

## Advisory title readiness — scoped refresh on 2026-10-23

The source delta from A2923b2c to be610d647 adds only the
`dv_title_readiness` trait/delegation and `TitleReadiness` helper in the two
drifted files. The helper SELECTs title summary JSON and derives advisory
counts; it does not enqueue, claim, renew, publish or cancel jobs. Existing
queue and title-publication transitions and all eleven exact-string anchors
are unchanged. Their whole-file mapping hashes are rebound to the inspected
source. This read-only API remains outside the selected library-worker proof;
no model/configuration change, model replay or new qualification is claimed.

## DV-title additions preserve the selected authority boundary

Codex reviewed the six drifted mapped files at
`4b359f7923c47a1e8715e826a9b6581a08f60e05` against
`1f30b4791476acb5d290c2f8e6ed38d07051f31d` on 2026-10-22. Their recorded
hashes matched that base. The added module registrations, schema installers,
queue kind/payload/delegates and `JobFence::publish_dv_title` leave the selected
library workers' bind-before-work path, stable binding, claim CAS/replay,
exact renewal/cancellation guards, fence/revision counters, reservation and
receipt transitions, and fenced insertion transaction unchanged. The two
new shared enqueue/claim predicates apply only to `dv_title_scan`.

The added [title schema](../../crates/plurx-core/src/store/dv_title_jobs.sql)
was also reviewed because its triggers run on shared files and queue tables.
Its job/waiter invalidation selects title jobs; its terminal trigger selects
the title kind. Ordinary file publication may rotate title demand and remove
title JSON in the same existing transaction, but does not change the selected
library job's authority or its binding. Both backends install the same
extension and verify its shape through
[dv_title_jobs_schema.rs](../../crates/plurx-core/src/store/dv_title_jobs_schema.rs).
The mapping now tracks these dependencies so later drift requires review.

The [job title publisher](../../crates/plurx-core/src/store/dv_title_jobs.rs)
requires a `dv_title_scan` job and uses its own queue-fenced command, outside
`insert_item_fenced`. The separate analysis publisher uses source, scanner and
demand-generation checks with the existing title trigger and `job_id` NULL;
it attaches title probe JSON without settling a queue job or waiter. Its source generations, JSON attachment, cancellation
suppression, scheduling/preemption and replay/retry behavior are **excluded
from this model**. The existing
[title contract examples](../../crates/plurx-core/tests/store_contract/dv_title_jobs.rs)
`title_publication_is_atomic_idempotent_and_never_self_enqueues` and
`title_manual_cancel_wins_publication_and_does_not_become_scheduler_yield`
are source-backed runtime regression anchors, not formal guarantees or claims
that those tests ran in this review. No model, configuration or property was
changed. This source-mapping review supplies no new execution or qualification
receipt; the historical bounded result retains its stated scope.

## Publication checks two independent owners in one transaction

The queue tuple is job/node/boot/claim/fence/revision/expiry. The domain tuple
is resource/owner/fence/revision/expiry. Binding stores the stable queue
identity (including fence, boot and claim), plus the domain fence. Queue and
domain renewal revisions deliberately do not appear in the stored binding.
A worker can retain stale local tuples; only the authoritative Store guards
decide whether a transaction succeeds.

Both backend publication guards permit domain-only operation if no binding
matches the current domain fence. This is real behavior, not a universal
queue-bound invariant. The selected worker must bind successfully before
starting work. An obsolete binding survives queue expiry, compaction and
ordinary domain release; only deleting the domain row deletes its binding.
A newly acquired higher domain fence may temporarily have no matching binding.

| Transition / boundary | Source and guard | Effect / observable result | Omitted state or premise |
|---|---|---|---|
| Enqueue / demand | `store/background_jobs.rs::enqueue_job`, `ENQUEUE_SQL`, `background_jobs_retention.sql::background_job_enqueue_command` | Accepted demand creates or joins a queued job; request identity differs from job identity | Library id, kind and payload-v1 validation are fixed valid; waiter priorities and payload data are abstracted |
| Claim read, then CAS | `background_jobs.rs::claim_job`, `CLAIM_SQL` | First read can return the same live claim; otherwise exact observed revision CAS claims eligible queued/expired work, increments fence/revision, installs attempt and both required reservations atomically | Read and CAS are separate transitions; capability/kind predicates fixed to selected kinds; no Raft implementation |
| Claim eligibility | `CLAIM_SQL` and resource triggers in `background_job_claim_effects.sql` and `background_jobs_resources.sql` | Valid demand, not-before reached, retry budget, owner not removed, dispatch window, fresh identity, reservation slots available; live reservations of other jobs compete | Finite identities never recycle; counter exhaustion is an exploration boundary, not a production terminal state |
| Replay / resolution | `background_jobs.rs::claim_job` and `resolve_claim` | Same identity returns existing current token only with matching node/boot, running state, live expiry and actual resource coverage or the exact paused source substitute; absent history gives expired/pruned, never a new attempt | Resolve without fence additionally checks dispatch window; per-operation caller `now_ms` is retained |
| Queue renewal | `RENEW_SQL`, `background_jobs_schema.sql::background_job_renew_command` | Exact predecessor, running state, live lease, no removed owner, covering reservations or exact paused source substitute; increments revision and updates reservation expiry | Cancellation changes revision as well as state; replay is not a new renewal |
| Cancellation / settlement | `cancel_job`, `SETTLE_SQL`, cancellation/settlement triggers | Queued→cancelled, running→cancelling; exact live settlement clears owner and reservations; yield preserves demand and installs not-before; failure consumes retry budget | S5 checks no revival of cancelling by modeled actions; cancelling is absorbing here, with no modeled completion/settlement from that state. New requests and general cancellation/completion precedence are outside this fragment |
| Domain acquire / renew / release | `store/sqlite/coordination.rs`; `store/hiqlite_coordination.rs`; `cluster/coordination.rs::Lease` | Acquire expired row with higher fence/revision; exact renew; release clamps expiry and advances revision without deleting row | SQLite acquire/renew do not have Hiqlite's explicit removed-owner filter; publication still checks its bound job |
| Bind | `background_jobs_domain.rs::BIND_SQL` | Selected kind and scan resource; exact live queue/domain tuples; reservations; owner not removed; stable tuple installed | Same domain fence accepts only identical stable tuple; different attempt needs a higher domain fence |
| Bind refusal | `plurxd/library_work.rs` around `bind_library` | Release domain lease, yield job until `now+5000` (a contract v2 targeted job refused by the fence: `now+250`); work never starts | Poll/backoff runtime scheduling is a recovery fairness premise |
| Facade precheck | `store/publication.rs::PublicationStore::fenced_call` | Under write lock, reject revoked/missing/expired local lease; sample precheck timestamp; compute successor; call backend | Ordinary metadata time is not an authority clock |
| Successor | `cluster/coordination.rs::Lease::publication_successor` | Independent time sample; revision+1; expiry=max(sample+90000,pred.expiry+1); checked counter/minimum overflow | Finite counters never wrap; production i64 saturation/overflow remains ordinary test evidence |
| SQLite insertion | `store/sqlite/mod.rs::with_fenced_conn`; `sqlite/publication.rs::insert_item_fenced` | Sample inside transaction; validate successor; exact predecessor UPDATE plus binding guard; insert; commit, or rollback both changes | SQLite connection transaction serialization assumed |
| Hiqlite insertion | `hiqlite_publication.rs::atomic_renewal_statement`, `atomic_publication`, `insert_item_fenced`, `bind_atomic_authority` | Sample before await for each submission; statement zero renews predecessor with binding guard; insert rechecks the successor tuple returned by statement zero; transaction commits or rolls back | Serializable authoritative transaction/rollback is assumed, with real backend examples below |
| Retry | `hiqlite_publication.rs::insert_item_fenced` loop `0..4` | Same predecessor and successor, fresh candidate and backend sample; only allocated mode plus identity-error branch retries; up to four submissions | Identity candidate and error text are opaque; no retry on arbitrary lost reply/transport failure |
| Reply / facade state | `PublicationStore::fenced_call` | Backend error clears local lease; success records successor; local revocation after commit can return FenceRejected while insertion remains | Commit and acknowledgement are separate transitions; S7 is not a claim that every facade error means no item |
| Crash / reboot / removal | `plurxd/background_jobs.rs::JobFence`; `plurxd/job_lease.rs`; `membership.rs` owner removal | Crash discards locals and can leave requests in flight; reboot gets a distinct boot identity; removal marker rejects bound authority and renames/expires owned domain rows | Monotonic local deadlines may revoke authority independently of wall-clock expiry; transport and consensus internals omitted |

The shared queue operations are carried by the
[replicated `QueueSql` adapter](../../crates/plurx-core/src/store/hiqlite_background_jobs.rs#L206)
(`impl QueueSql for HiqliteAuthStore`) and the
[SQLite `QueueSql` adapter](../../crates/plurx-core/src/store/sqlite/background_jobs.rs#L10)
(`impl QueueSql for SqliteStore`). `queue_sql` forwards encoded caller
`now_ms` unchanged: Hiqlite uses `execute_returning_map` for mutations and
`query_consistent_map` for authoritative reads; SQLite executes the prepared
statement through `with_conn`. Claim reconciliation read and later claim CAS
are separate calls, not one transaction. `queue_transaction` groups its
provided statements in a Hiqlite transaction or SQLite connection transaction.
The shared `claim_job` / `resolve_claim` / renewal / settlement methods and
installed SQL triggers supply their guards; the bridges do not replace those
caller timestamps with backend publication time. These adapters are reviewed
mapping dependencies, not extra modeled consensus algorithms.

Paths in this table are relative to `crates/plurx-core/src/` except explicitly
prefixed `plurxd/`, which means `crates/plurxd/src/`. The dependency inventory
must include shared queue validation, schema/resource triggers, binding schema,
worker/facade, both backend bridges and coordination helpers; naming only the
publication files would miss guards they depend on.

## Boundary comparisons preserve equality and sample location

| Predicate | Exact source comparison | Consequence at equality | Source anchor |
|---|---|---|---|
| Current queue/domain authority | stored expiry `> sample` | Rejected | [queue renewal:640](../../crates/plurx-core/src/store/background_jobs.rs#L640); [Hiqlite domain/bound checks:49](../../crates/plurx-core/src/store/hiqlite_publication.rs#L49) |
| Expired queued takeover | stored queue expiry `<= caller now_ms` | Eligible subject to all other guards | [claim:542](../../crates/plurx-core/src/store/background_jobs.rs#L542) |
| Reservation coverage | held expiry `>= job lease expiry` with same fence/key | Sufficient | [queue renewal:646](../../crates/plurx-core/src/store/background_jobs.rs#L646); [publication:61](../../crates/plurx-core/src/store/hiqlite_publication.rs#L61) |
| Reservation occupancy | held expiry `> caller now_ms` | No longer occupies a slot | [claim:562](../../crates/plurx-core/src/store/background_jobs.rs#L562) |
| Not-before | `not_before_ms <= caller now_ms` | Eligible | [claim:545](../../crates/plurx-core/src/store/background_jobs.rs#L545) |
| Dispatch/resolution window | `now < dispatched` or `now-dispatched >= 120000` | Expired/pruned at upper boundary | [resolve:3548](../../crates/plurx-core/src/store/background_jobs.rs#L3548) |
| Domain release | `min(stored expiry, caller now_ms)` | Does not extend lease | [SQLite:125](../../crates/plurx-core/src/store/sqlite/coordination.rs#L125); [Hiqlite:162](../../crates/plurx-core/src/store/hiqlite_coordination.rs#L162) |
| Successor | same resource/owner/fence, revision+1, successor expiry `> predecessor expiry` | Equal successor expiry invalid | [successor construction:52](../../crates/plurx-core/src/cluster/coordination.rs#L52); [Hiqlite validation:34](../../crates/plurx-core/src/store/hiqlite_publication.rs#L34) |
| SQLite replacement | additionally successor expiry `> backend sample` | Equal successor expiry invalid | [inside-transaction validation:1988](../../crates/plurx-core/src/store/sqlite/mod.rs#L1988) |
| Hiqlite acceptance | predecessor expiry `> backend sample` and successor expiry `> predecessor expiry` | Implies successor expiry `> sample`; no accepted-publication strength difference | [replacement validation:38](../../crates/plurx-core/src/store/hiqlite_publication.rs#L38); [predecessor UPDATE:49](../../crates/plurx-core/src/store/hiqlite_publication.rs#L49) |

Facade precheck, successor-computation and each backend submission retain
separate timestamps. SQLite's backend sample is at the transaction action;
Hiqlite's sampled request may wait before its transaction action. Clock
anomalies and delayed samples are allowed in safety. The accepted authority
claim is relative to that operation's sample; physical commit-time expiry
is not proved. Equality, before and after classes must remain visible in the
finite model; expired Booleans alone cannot express the reservation or
resolution-window boundaries.

## Retention uses installed statements and preserves binding evidence

The installed maintenance trigger is the later replacement in
`background_jobs_receipt_pressure.sql`, included after
`background_jobs_retention.sql` and installed by both migrations. These are
separate transitions; a declared Rust `MAX_RETAINED_JOBS` is not their source.

| Action | Exact production eligibility and effect | Finite abstraction obligation |
|---|---|---|
| `PruneAttempts` | Finished AND resolve_until<=now AND (at least16 newer finished attempts for same job OR global attempts>=39872 AND any newer attempt); oldest-first LIMIT128 | Reduce newer-finished threshold16→1 and pressure39872→2; compute both branches and finished/window/newer predicates from modeled rows; never a fixed-size FIFO |
| `CompactInternalReceipts` | Terminal, retain_identity=0, receipt expired; pressure alternative count>=15360, internal scope, no active job; LIMIT128 | Receipt/demand eligibility classes, not all waiter fields; compaction cannot erase active demand |
| `RetireTerminalJob` | Terminal AND (updated<=now-604800000 OR global jobs>=9000), no pending/awaiting-hydration waiter, no legacy awaiting-import fragment pin; LIMIT128 | Explicit eligibility classes before allowing deletion |
| `EnqueueRetirement` | On accepted enqueue, count>=10000; terminal, no waiter/legacy pin, excluding admitted job id; LIMIT128 | Mapped source operation outside finite admission Next; no claim that this branch is explored |
| Detail deletion | `background_jobs_schema.sql::background_job_retire_details` removes attempts/reservations before job deletion | Domain binding remains; absent job rejects matching bound publication |
| Domain-row deletion | `background_jobs_domain.sql::background_job_domain_lease_removed` | Deletes binding only with domain lease row; ordinary release does not |

Ordering, pagination and payload-specific legacy state are outside the pilot;
their eligibility is represented explicitly rather than claiming all terminal
jobs may disappear. Stable recovery preserves valid demand and disables new
compaction/removal/cancellation interference.

## Caller scope is narrower than the facade

| Production route | Classification |
|---|---|
| `plurxd/library_work.rs`: acquire, publisher, bind, `process_library_requests` | Selected bound route; bind refusal releases/yields before work |
| Worker scan/enrichment and targeted scan, `plurxd/state.rs` passed publisher | Bound only when reached from that worker |
| Direct artwork repair/retry, `state.rs` `provider:artwork` | Domain-only, outside S2's bound-route claim |
| Genre backfill, `state.rs` `provider:genres` | Domain-only |
| Title logos, `job_manager.rs` `provider:title-logos` | Domain-only; each row also fenced to its TMDB id |
| Transcode `manager/produce.rs` with publication_fence | Domain-only example, not a bindable library job kind |
| `scan/mod.rs`, `metadata/mod.rs`, `metadata/{book,local,genres}.rs` convenience wrappers | Explicitly unfenced; outside the selected model |
| `plurxd/background_jobs.rs::JobFence::publish_dv_title` → `store/dv_title_jobs.rs::publish` | Queue-fenced title JSON publication; outside the selected `insert_item_fenced` model |

A control that ignores binding must be able to accept an insertion after the
bound queue authority is invalidated. A control that bypasses bind-before-work
must expose the domain-only interval; that is a caller-premise failure, not a
claim that the backend universally requires a binding.

## Executable examples support correspondence; they do not prove refinement

The integrated `tests/store_contract/formal_publication.rs` contains these
named examples. Their existence is not a claim they have run; qualification
records live in the pilot status/evidence receipts after independent review.

| Example name (prefix `formal_publication_`) | Boundary exercised |
|---|---|
| `live_bound_insertion_commits_and_cancellation_orders_around_commit` | Actual insertion before/after cancellation; retained committed row |
| `binding_survives_independent_renewals_and_rejects_exact_stale_tokens` | Stable binding versus exact renewable tuples |
| `queue_expiry_with_live_domain_rejects_at_backend_sample` | Both-owner requirement with unequal expiries |
| `reservations_owner_removal_and_binding_lifetime_follow_code_semantics` | Resource/removal guards and retained binding |
| `resolved_claim_keeps_attempt_identity_through_insertion` | Replay/resolution identity through selected mutation |
| `hiqlite_statement_zero_missing_output_is_fence_rejected_and_rolled_back` | Actual pinned-vendor missing-output error and transaction rollback |
| `hiqlite_lost_acknowledgement_retains_commit_and_clears_facade` | Real commit with ambiguous acknowledgement; retained item and cleared facade |
| `hiqlite_allocator_conflict_retries_same_authority_fresh_candidate` | Actual allocator-conflict retry branch; four-submission authority contract |

Existing dual-owner regressions use `put_setting_fenced`; they remain useful
but cannot stand in for insertion conformance. The Hiqlite classifier's
substring `StmtIndex(0) does not have observable row output` is an explicit
**compatibility assumption**; the actual pinned vendor text also ends
`, or index out of bounds`. The allocated retry classifier matches
`item_identity_reuse` or `UNIQUE constraint failed: items.id`; the installed
schema's identity guard makes the latter branch unreachable in the integrated
allocator scenario, so the example exercises real identity reuse instead.
No artificial transport error is relabeled a retryable identity conflict.

## Trust and omissions remain explicit

One serialized durable Store, atomic rollback, correct statement-zero output
binding, finite model-checker/fingerprint behavior and the reviewed mapping
are assumptions. The pilot proves no Raft, quorum implementation, arbitrary
cluster size, physical exactly-once work, universal catalogue correctness,
resource deadlock freedom or production refinement. Existing tests and release
gates remain required. Recovery fairness and its narrower suffix are specified
in README and the model; finite safety exhaustion is never liveness evidence.

## Operator index — every transition has a source or abstraction class

| Model operators | Source correspondence / class |
|---|---|
| `InitFresh`, `InitRecovery`, `Next`, `ModelView`, `Symm` | Constructed reachable-shape seeds and explicit finite exploration machinery; not production operations |
| `Cancel`, `Remove`, `LoseResource`, `Takeover`, `Outage`, `Restart` | Queue cancellation; membership removal; reservation loss; environment takeover abstraction of expired `CLAIM_SQL` plus triggers; unreachable authority; crash/reboot transport abstraction |
| `ExpireSweep` | `background_jobs.rs::requeue_expired_running_jobs` (`EXPIRED_LEASE_ATTEMPTS_SQL`, `EXPIRED_LEASE_REQUEUE_SQL` and the settlement trigger): an expired running row returns to `queued` unowned with fence and revision advanced, its attempts finished and its reservations released; `EXPIRED_LEASE_SWEEP_GRACE_MS` grace, attempt budget, retry window, charged-custody guard and voter-only caller (`maintain_background_queue`) are not modelled; each only narrows the action. The model fires it at any `exp <= sample` and has no clock skew, so it does not show that the grace tolerates a skewed sweeper clock |
| `PauseSource`, `ResumeSource` | `background_jobs_resources.rs::pause_background` / `resume_background` plus foreground SQL triggers; exact stable owner and one source reservation; physical stop/join and extra admission veto external |
| `SendRenew`, `ApplyRenew`, `DeliverRenew` | Caller queue heartbeat; atomic `RENEW_SQL`/renew trigger; worker adoption of returned exact token |
| `DomainChange`, `AcquireDomain` | Exact domain renewal/release and expired-lease acquisition in both coordination backends |
| `BindAttempt`, `RefusalRelease`, `RefusalSettle` | Binding transaction followed by distinct domain release and exact queue yield; caller not-before is now+5000, or now+250 for a targeted job's fence refusal (both model2) |
| `BypassBind` | Deliberate control violating the library worker's bind-before-work premise |
| `FacadePrecheck`, `ComputeSuccessor`, `Submit` | Facade precheck and independent successor sample; fresh Hiqlite sample per submission; SQLite sample is replaced by the transaction's own sample |
| `ApplyPublication`, `DeliverPublication` | Atomic domain renewal+insert or rollback, then separately delivered backend reply/facade outcome |
| `SendClaim`, `ReadClaim`, `ApplyClaim`, `DeliverClaim` | Claim dispatch with observed revision; initial read; CAS plus attempt/reservation triggers; optionally lost acknowledgement. Scope: `ApplyClaim` refuses only at two holders per key, which over-approximates `CLAIM_SQL`, where one non-live holder of a conflicting `source_io` key refuses a background claim (the second reader is kept for live demand). A targeted library job (generation `library-targeted-v1`) requires no `source_io` key (managed resource view v5), so that rule never refuses it; its serialiser against its own library's running scan is the per-library fence (`AcquireDomain`, `RefusalRelease`, `RefusalSettle`) |
| `ReplayClaim`, `ResolveClaim` | Same dispatch/claim identity, local window checks, current stable tuple and retained-attempt lookup; current token revision can advance independently |
| `PrepareRetention` | Abstract maintenance-input classes and terminal settlement seed; flags explicitly summarize age, global pressure, demand, retain-identity, user scope and legacy pin |
| `PruneAttempts`, `CompactInternalReceipts`, `RetireTerminalJob` | Installed receipt-pressure maintenance statements and before-delete detail trigger |
| `RecoveryTick`, `RecoveryPoll`, `RecoveryRetry`, `RecoverySend`, `RecoveryApply`, `RecoveryAck` | Constructed running-job suffix combining expiry and not-before barriers, then worker polling/backoff and fresh authority dispatch/application/acknowledgement; concrete fairness premises, not a scheduler theorem |
| `DeliverOldReply` | Fair scheduling placeholder toggling only a flag; no reply payload or boot check, and no L1 old-reply nonadoption claim |

The selected model fixes installed allocator mode for the identity-conflict
branch. It does not model every input-validation failure, UUID syntax,
payload-specific queue adapter, retry-deadline class, priority, waiter table,
full maintenance pagination, real i64 boundary or duration ratio. Selected
seeds assume sufficient remaining attempt budget. Both backends accept under
the same sampled-time implications, while SQLite validates its successor
against its inside-transaction sample. Only Hiqlite retries the selected
identity-conflict submissions; generic lost replies never enter that branch.

`Restart` intentionally over-approximates pending old-boot continuations:
local held authority is cleared but an old request stage can still complete.
The fresh safety relation's `DeliverClaim` and `DeliverRenew` check payload
boot identity before adoption, and the Store rechecks durable authority. These
checks are not part of the recovery placeholder. This is not a statement that a reboot preserves runtime Rust futures. A delayed
backend request may commit after its initiating process has gone away; an
old facade result is not new-boot authority.

`Takeover` is an environment overapproximation for safety: unlike
`ApplyClaim`, it does not recheck demand or not-before before installing a
successor attempt. It can invalidate old authority more broadly than the
source claim path; it is not an exact claim-eligibility implementation or a
recovery action. The normal dispatch/CAS path retains those predicates.

`ExpireSweep` is the same revocation with no successor: it never installs a
token, so it can only make old authority inexact earlier than a claim would.
Its source grace (`EXPIRED_LEASE_SWEEP_GRACE_MS`, 60 s past expiry on the
sweeper's clock) is a skew margin outside the model, not a modelled guard.

Recovery Init has time0, a running old-boot claim expiring at2 and not-before2
or3. Fair time reaches the applicable barriers; a delay2 claim may occur at2,
whereas delay3 requires3. This constructed joint-barrier seed does not prove
the queued yielded/failed-retry state shapes or arbitrary larger deadlines.
`DeliverOldReply` has no payload, so the recovery result establishes only
eventual first fresh current claim under the declared fairness assumptions.

The integer queue duration1 cannot produce a forward expiry extension under
its strict live-renewal guard: sample+1 is at most the old expiry. Queue
revision/binding continuity and backward-clock updates are modeled; ordinary
forward expiry extension remains executable conformance evidence rather than
a claim of this finite exploration.

Every authority operation uses the same shared safety relation from all seeds.
Only retention preparation is selected by its maintenance seed. Publication
records its entire relevant pre-state for S2/S3; later cancellation never
retroactively invalidates a committed event. Exact event horizons and the
proof obligation for the state view are in README. These limits
are part of every result, including a completed baseline.

## Measured coverage split preserves the shared action set

The required safety checks now use two jobs/eight events (`baseline.cfg`)
and one job/eleven events from claim seeds (`lifecycle.cfg`), both with two
workers, two boot identities per worker and three claim identities. The
shared relation and all failure actions are identical. The former covers
seeded bound publication under contention; exhaustive fresh claim through
commit/delivery composition is checked only in the latter single-job scope.
The abandoned two-job ten-event run is incomplete cost evidence, kept outside
the required registry. README gives its observed counts and the precise
eleven-action path. A predeclared single-job ten-event fallback would cover
commit only and must be labeled explicitly if used; it is not yet selected.

## Subtitle completion construction correspondence

The 2026-10-26 source mapping is reconciled against `origin/main` at
`087e836d369eb2b8f94ec1d0454ea6c157612df9`. Text-caption admission is scoped to
its new job kinds. The selected library claim/binding/token/publication
predicates retain their base behavior; the new schema extensions do not alter
the mapped Hiqlite timeout or SQLite fenced-publication transaction. Text
translation, speech tasks and audio ordinals, caption leases, and content
read attestation are outside this finite model. The mapping notes identify
the changed source files without expanding the modeled guarantees.

This is authored construction correspondence. Final adversarial review and
current-source qualification remain pending; refreshing hashes does not
relabel historical model receipts or execute any runtime regression.

## Subtitle producer recovery correspondence

The independent final review on 2026-10-26 inspected the frozen completion
and retargeting delta atop `be9ee45ae`. Shared queue changes add producer-node
and preparation-incarnation checks only for `subtitle_translation_prepare`
and `subtitle_translation_range`; legacy payloads remain inspectable but
cannot acquire new authority. The selected library enqueue/claim, binding,
renewal, cancellation, publication and cleanup paths retain their behavior.

The [exact-shape migration recognizer](../../crates/plurx-core/src/store/subtitle_translation_schema.rs)
and [replacement trigger](../../crates/plurx-core/src/store/subtitle_translation_retarget.sql)
were also inspected because migration installs effects on the shared job
table. They recognize the complete legacy caption shape, replace its trigger
transactionally, preserve domain data and refuse unknown shapes. Queue
updates select caption kinds for one operation; they do not cancel the
selected library jobs. New mapping dependencies pin these two boundaries.
SQLite v117, Hiqlite extension installation and added store-contract module
wiring leave the selected publication transaction and timeout unchanged.

This source review supersedes the earlier construction-only correspondence
status for these changes. It does not extend the finite model to caption
completion, producer recovery, remote-worker liveness or admission fairness.
Model/configuration bytes, fairness premises and historical receipts remain
unchanged. Offline mapping validation checks the reviewed inputs and anchors;
it is not Rust test execution, TLC qualification or a refinement proof.

The later 2026-10-26 formatter pass only moved the unchanged feature-gated
`subtitle_translation_upgrade` test-module declaration into lexical order.
Its visibility, feature condition and source path are unchanged. The one
inspected `store_contract.rs` mapping hash was rebound; this adds no model
semantics or execution evidence.

## Moving-playback continuity correspondence

The independent bounded review on 2026-10-26 inspected the frozen delta atop
`352137f764d8cf87d530352222d5948a77275d4f`. Hiqlite changes only the
recognized caption extension chain; SQLite adds caption migration118. The
selected library transaction, publication and timeout paths are unchanged.

The exact original0/retarget1/continuity2 recognizer refuses unknown shapes.
The new [continuity triggers](../../crates/plurx-core/src/store/subtitle_translation_continuity.sql)
capture and retire grants only for `subtitle_translation_range`; demand
revocation deletes only matching captured caption grant rows. Comparing
the replacement mutation trigger with the previous retarget trigger confirms
that its shared-job effects retain their caption-kind/operation scope. New
dependency anchors pin these isolation boundaries. The expiry/UUID-reuse
review finding was fixed by atomic demand-trigger grant withdrawal.

The selected library enqueue, claim, renewal, binding, settlement and cleanup
semantics remain unchanged. This source correspondence does not extend the
finite model to caption continuity, playback deadlines or remote-worker
liveness. Model/configuration bytes, fairness premises and historical
receipts retain their identities. Offline mapping validation is distinct
from runtime tests, TLC qualification and a refinement proof.

## November 7 library dispatch and source release

A fresh, readable manual library request now participates in the next shared resource grant. The write still uses the existing claim identity, fence and physical source limits. The source controller can inspect that immutable identity while a completion holds its publication mutex. The durable model covers the resulting claim and settlement, while the dispatch classes, timing and physical file operations are exercised in the Store and worker tests.

## November 8 physical reader recovery

Before exposing input, the worker persists an activation intent and requires
the Store to acknowledge its exact token and activation nonce. A mediated
reader witness is armed only after that acknowledgement. Recovery uses the
same typed settlement and release selectors as normal cleanup. A lost Store
reply leaves evidence for retry. Physical-stop evidence cannot grant a new
activation or stand in for a worker join.
Activation journal (`activate_background_with_journal`, removed) ·
Settlement (`crates/plurxd/src/source_custody/recovery.rs`, removed)

The model takes reader termination as a premise. Separate runtime tests cover
the native same-kernel witness and the Linux host census for one audited
legacy DV activation. An unknown reader or inconclusive witness keeps custody
held. Native witness tests (`crates/plurxd/src/source_custody/recovery/reader/tests.rs`, removed) ·
Legacy custody tests (`crates/plurxd/src/source_custody/recovery/physical_stop/tests.rs`, removed)

## Pipeline-v2 and HDR integration — source correspondence, 2026-11-09

The merged source retains the pipeline sidecar admission/status methods and
adds main's `request_dv_fel_variant` trait method with its title-store
delegation. The library claim, renewal, settlement, publication and authority
bodies retain both parents' source. The Store parent registers both sets of
conformance tests. Refresh only those whole-file source hashes after checking
the existing anchors; model/configuration bytes and qualification identities
are unchanged. This is source correspondence, not model execution evidence.

## Source lease step 2 — proof machinery removed, 2026-11-15

[SOURCE-LEASE-RELEASE-PLAN.md](../../docs/server/SOURCE-LEASE-RELEASE-PLAN.md)
step 2 deletes the reader-witness, census and physical-stop recovery module,
the background completion ledger and the host recovery helper. Lease expiry
is the release: the store sweep deletes an owner whose authority lapsed
60 s ago. The three recovery dependency pins (exact-Store boot replay, the
prepared host-reboot challenge and the startup configuration call) are
removed with their sources; the activation pin and the refreshed rows stay.
Links above to the removed files are kept as plain text for history. No
modeled transition changes.

## Source lease steps 3+4 — root capacity clarification, 2026-11-17

[SOURCE-LEASE-AS-BUILT.md](../../docs/server/SOURCE-LEASE-AS-BUILT.md):
source readers are rows of `source_leases`, counted per configured library
root inside the claim's own statement. Root defaults are two maintenance
readers plus one live slot; node occupancy adds no rooted cap, and an
aggregate storage-domain cap exists only when explicitly configured. Repinned after review of
each anchored item (rows keep narrow item anchors; the runner also requires
a digest of each containing source file, so unchanged items in edited files
were repinned without a model note):

- `proposal §4.1 resource claim effects` is re-anchored to
  `background_job_claim_effects.sql`, where the trigger now lives (the base
  job schema and the lease expand both install it). Non-source resources
  keep their two reservation slots; a source reservation is only the job's
  bundle record (next free slot). Source capacity, which the model
  abstracts as the resource cap, is decided by `CLAIM_SQL`'s lease counts
  in the same statement, so the claim stays all-or-none.
- The queue protocol trait and shared adapter lose `begin_analysis_source_phase`'s
  caller custody id and gain the node in the analysis capacity clause; no
  modeled transition reads either.
- The M2 conformance test raises the root-default reader setting so earlier
  scenarios' leases do not refuse later claims; its assertions are unchanged.
- `recovery dependency outside model: custody activation and cleanup`
  (`activate_background_with_journal`) is removed: the activation journal
  is deleted and no dependency remains.
- Registration checks total capacity and maintenance state in the same atomic
  Store write. An offline source resumes after lease expiry through the
  existing grant write; full re-admission adds no RPC. Delayed v1 metadata
activation cannot recreate or renew an expired offline lease; only an admitted
service grant renews offline capacity. The rolling legacy
  projection is temporary and is removed at the contract boundary.

These source details change no modeled transition and establish no liveness
claim.


The November 17 root-policy delta resolves each file to its longest
component-matching configured root. The resource view supplies the same keys to
claims, independent registrations, rolling owner bridges and pause readmission.
Dispatch eligibility is generated from the three claim macros rather than a
second threshold implementation. These are source correspondence obligations;
the model's abstract resource key does not prove path resolution, root settings
validation, or the optional aggregate-domain policy. New root/bridge regressions
and their mutation evidence must qualify those implementation details.


Root-policy review fixes (R1-R3): active lease ownership stays unchanged while
its effective resource projection resolves the owner's current file/root scope.
A library-root edit therefore cannot hide an existing reader or playback window.
Unresolvable retired owners conservatively charge overlapping snapshot scopes
during their bounded grace; explicit physical-domain associations remain charged
until the phase closes. The shared writer rechecks old-binary resume proposals
against current roots and maintenance/live capacity, while exact already-active
resume acknowledgements remain idempotent. Resource CTEs are explicitly not
materialized so identity-filtered lookups retain queue-key pushdown. Regression
and mutation results are recorded separately after review; this paragraph is not
a pass claim or a new model/liveness proof.


The receipt-to-source relation also snapshots the immutable library/path scope.
It survives physical lease retirement for the rest of the receipt epoch, so a
root edit cannot erase bytes already allocated before an owner finishes.
Receipt deletion cascades this metadata; it owns no lease, file or library and
adds no recovery wait, pin, timer or RPC. Import inventory is 109 tables.

The SQLite migration list terminates the M7 attempt and supersession table
statements so a batch can replay them inside a transaction. The replay uses
the same table definitions as the replicated Store. The existing downgrade
fixture removes the three M7 tables and their dependent triggers before
restoring the earlier schema. These changes preserve the modeled job and
publication transitions.
