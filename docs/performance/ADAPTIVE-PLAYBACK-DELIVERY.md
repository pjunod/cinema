# Adaptive playback — finite delivery closure

**Status:** open · implementation active · updated 2026-11-03. Task PRs #1293,
#1338, #1360–#1365 and #1368 are merged into draft effort #1248. Finite PR #1368
landed at `8aa9cae1b28dd6d6dc9fdb5db3265ef549e8d2f7` after gate 6411 passed; the [resource ledger](ADAPTIVE-PLAYBACK-RESOURCE-STATUS.md#current-continuation--two-node-publication-and-test-isolation)
records the publication repair and current qualification scope. V1–V5 and final
qualification remain open. The checklist below retains its historical source
and evidence limits; a merged component does not close all-path acceptance.

## Adopt publication — retain the exact owner through local attachment

A two-node failure at source `4a6461e6214c` had no rendition-key collisions or
producer deaths, but still failed publication. The lease loop saw a newly
active durable route before its local VOD worker was attached, queued stale
settlement, and then ended that same session as `Replaced` after attachment.
The real adaptive regression at `d76dc43ef` now pauses after committed Adopt,
reads the actual owned lease and runs the production live/renewable/stale
selectors. It fails deterministically at the missing protected-live assertion.
An earlier fixture-environment refusal is preserved separately; it is not
counted as that behavioral negative control.

The original RichAttempt retains a Linux adaptive settlement guard before
Store Adopt, across unknown/refused results, until publication and established
local liveness, or a positively cleanup-authorizing Fence. Fixed UUID slots
share the 64-entry local-attempt bound. Their guard owns no heap; its inline
bytes are included in the existing RichAttempt projection. Snapshot conversion
still allocates bounded node-level IDs; this does not close allocator/native
memory acceptance. The ordinary and adaptive protection registries are read
under one lock order so a continuous handoff cannot vanish between snapshots.
Guard regression, repeated two-node execution and gate results belong to the
task PR; all-path acceptance and promotion remain open.

## Finite lifecycle and restart qualification

Runtime source `33de3681b1b2990b2021cd85fad19941f8a1f32e` passes four native
reader regressions, zero ignored. Actual software production, root/writer joins,
reader operations and journal settlement cover allocation/selection across
freeze and joined-but-Open, retirement during a held read, and dropping an
unarmed selection. Deadline expiry preserves IDs, census, pending work and full
R charge; continuations transfer the same lease and clean up to zero.

A reader opened before Fence/Freeze could still have pending I/O when retirement
snapshotted it; the next response then refused Frozen. The fix waits for that
same operation before transfer and admits waiting readers after S installation.
Join still fences native opens; Open response allocation keeps its original
budget. Final review also found that cancelled reader Arm/Observe journal waits
bypassed this handoff predicate. Matching reader-owned transitions now wait;
source `7f97d606c` passes both queued-ACK cancellation cases (2/2, zero
ignored, 6.04 s). They cancel before ACK observation, retain exact commands and
full R charge through timeouts, then resume the same reader through S and zero
accounting. SQL may already have committed at the observation pause.
No Frozen OpenReader exception, generic reader ACK or UnknownHeld reset is added.

Ordinary lifecycle passes at `29e3252a4` with real retention time. Actual process
restart passes at `b2a16c896`: successful first-process exit, same S/key, counted
init/segment reads without an encoder, native eviction and final zero. Both have
zero ignored cases. Fixtures follow production storage/schema/cache setup, await
actual publication and drop selector aliases before eviction. Retained reads
preserve the original raw service sample and timestamp; the one-second sampler
may retain an earlier materialized frontier.

The `33de3681b` restart committed S adoption, then installation rejected required
directory facts. `29e3252a4` corrects those two presence checks, retaining dormancy,
native identity, positive previous-owner exit and one-shot transfer. `b2a16c896`
allows private S-recovery authority through native cleanup without a local R→S
object; producer-R authority remains separate. The complete restart passes in
85.49 s, including its successful 14.87 s child. Real terminal retention avoids
skewing native `std::Instant` deadlines with Tokio clock advancement.

Pinned Rust 1.97.1 workspace/all-target strict Clippy passes with fixture/cluster
features. Native runs use a nonvoter Linux lab capped at 18 GiB, no swap, four
CPUs and the repository's 8 MiB test stack. The new success fixture captures its
bounded loader environment before admission; existing cleanup profiles retain
their environment. Missing loader setup reproduced exit 127; the earlier 64 KiB
parser bound was not proven causal. Failed installations and source-bound logs
remain diagnostics, not passes.

Scope is selected finite software custody and graceful exit/reopen. V1–V5,
crash recovery, native/allocator containment, production trial execution and
final promotion remain open.

## Next closure — separate authored fixtures from production policy

At runtime source `5d65151d3`, the five affected daemon cases pass with zero
ignored: overlapping ordinary/adaptive protection, generic lease classification,
actual paused Adopt and liveness handoff, and both refused-Adopt cleanup cases.
The two-node and exact-head gate results are recorded in the task PR.

The finite qualification above separates implemented fixtures from executed
results. Their presence does not close the historical all-path checklist.

The [production policy slice](ADAPTIVE-PLAYBACK-PRODUCTION-POLICY.md)
connects typed speculative refusals and bounded growth observations to actual
finite admission/materialization. Fourteen scoped cases pass. Unknown native
peaks, startup/cleanup bounds, full inventory and pre-Winner ownership still
block trial execution. `TrialMonitor` has no production trial owner; priors
and growth stability never authorize expansion. M2 and hard-memory acceptance
remain open.

The [2026-10-29 historical checkpoint](ADAPTIVE-PLAYBACK-IMPLEMENTATION-HISTORY.md#2026-10-29-checkpoint--historical-source-bound-evidence) moved to the implementation history.

## Authoritative first ordinary VOD source checklist

All five items remain **OPEN**. The selected Linux ordinary software-transcode
branch connects producer/source custody, counted HTTP, cleanup, R→S transfer,
same-process reuse and protection from legacy deletion. Cold-cache/restart
adoption, the complete allocation profile and remaining task contracts are
unfinished; this path is not behavior-verified or qualified.

| Item | Actual missing production connection / binary closure |
|---|---|
| V1 — admission/source — OPEN | The selected Linux ordinary software-transcode branch enters finite preparation with its held source and original producer ownership. Other recipes still use the legacy path. The full production capacity/memory profile, partial-start closure and cold restart/cache adoption remain open. |
| V2 — held output/durability — OPEN | The selected branch uses the same held child, selected-ID publisher and sync jobs. Counted HTTP selection and actual S cleanup/R→S transfer are connected. Full memory accounting and other legacy recipes remain outside this path; this does not close V2. |
| V3 — producer/stop — OPEN | The selected branch joins its original writer/root and already-registered native jobs outside the bundle lock. Stop retains the original task/control through registration, and source-parent closure uses its original job. Partial-start/inherited-copy closure and the complete memory profile remain unresolved; the branch is not qualified. |
| V4 — retained output — OPEN | The selected branch connects counted HTTP readers, cleanup and one journal R→S transfer to the retained native output. After known retirement, S retains the enforced immutable metadata, client, response and native partitions; strict S<R memory-return behavior remains unrun. Producer-only storage/process/task components shrink only through known transfer. Unknown cleanup/commit keeps ownership charged. Cold restart/cache adoption and broader recipe integration remain open. |
| V5 — terminal/reuse — OPEN | Ordinary completion/cancel/error cleanup consumes exact known settlement once; the next ordinary admission can use returned capacity. Unknown commit retains original operation/custody; eviction waits actual readers. |

Current sequence: complete the selected ordinary branch’s remaining capacity,
partial-start and cold-cache/restart gaps, then close V1/V3; proceed to V5
settlement/reuse. Same-process seeks reuse the existing
rendition owner and its full-plan producer; the cold-cache reuse gap is R1.
All V1–V5 remain OPEN; no source item has newly closed. The
detailed execution artifact remains the existing
`operator/FIRST-VOD-DELIVERY-CHECKLIST.md` under
`~/.hermes/hdr-collaboration/workspaces/adaptive-playback-parallel-20261021/`,
SHA256 `9908a6a60e0b2bce4dfa509d181d96a3459cb065aa45309bb83daf8b58e9c92d`.
It specifies the concrete failure, existing gap, smallest change, prerequisites
and binary closure for each item; this section is the sole product-doc summary.
No new approval/pause gate, backend/framework/security prerequisite or scope
cancellation follows from the list. Any new dependency must identify the blocked
V item, concrete ordinary-request failure and smallest necessary addition.

R1 (separate recovery integration): conservative restored holds/protected cleanup
are mandatory now; selective startup/reconciliation and positive exact old-domain
completion remain required before final acceptance. A universal restart transport
is not a prerequisite for connecting the ordinary live path. Later generality
remains all other agreed M0–M7 recipes/pipelines, policy, worker/placement,
platforms and operations below. Acceptance-only remains complete integration →
independent candidate review/fixes → once-only affected qualification/fast lane
→ authorized merge. No pre-review behavioral tests or deployment.

## Active integration — 2026-10-23

The selected ordinary Linux software-transcode request enters the finite owner
before selected native acquisition. It retains the real source, fixed software
process, publication jobs and counted HTTP bodies through native close and one
known journal settlement. Stable same-boot engine identity permits compatible
cold-S reuse; original owner records remain immutable across ordered recovery
adoptions. Partial cleanup, unsupported continuity and unknown commits keep
charges and refuse reuse. Obsolete mismatched recovered-cache eviction remains
unimplemented after automatic approval review rejected that destructive change;
no rejected edit or live deletion was performed.

Engine freshness uses the original registered check worker across cancelled
waits, and settlement requires its known close/join. Immutable retained metadata
has requested-capacity accounting and a lifetime lease. Native archive checking
is pending for the exact current source; host compilation alone does not qualify
the native lifecycle or strict S<R behavior. Direct-source adapter work is in
progress. Same-process seeks reuse the current full-plan rendition owner; cold
cache/restart adoption remains open. M1 sampling/diagnostics cover the selected
finite writer only; live policy does not yet consume those observations. All
authored tests remain unrun, all milestones remain open, and final review and
qualification have not started.

## Actual distance to usable playback

The selected Linux ordinary software-transcode path now uses the connected
admission, accounting, persistence and serving path; other recipes remain
legacy. This is not a completed adaptive playback feature. No M0–M7 milestone
is claimed accepted end-to-end.
There is no defensible percentage-complete or merge-date estimate from compiler
passes, source lines or authored test counts. Significant integration remains,
not just final tests. The table below distinguishes reusable source already
implemented from the missing deliverables that must close.

The direct Codex harness (`/root`) is the primary and sole integration writer
in the same integration checkout; its actual model is unspecified. Lower-model
assistants may handle bounded, non-overlapping tasks. The former task
`t_161f6652` is parked, its worker exited, and its heartbeat remains paused.
User-managed independent review precedes qualification; Fable quota is exhausted.
No source-ownership transfer or additional permission gate is introduced.

| Milestone / deliverable | Source already implemented | Missing source deliverable and dependency | Definition of done / observable application behavior | Owner |
|---|---|---|---|---|
| M0 — coverage/contracts | Spawn/resource coverage table; process identity and ledger types; settings writer/import contracts; local journal and M4 request/attempt schemas. | Finish the existing coverage table by mapping each production owner to its concrete M3 adapter and exact regression; reconcile implemented M4 wire/runtime with the approved contract. Depends on the adapters/runtime it inventories, not another repository-wide search campaign. | Every planned pipeline has one identified admission/acquisition/retirement owner and resource domain; no silently excluded spawn, sink or relay. This closes coverage, not playback capacity by itself. | Primary Codex harness (`/root`); resolve only a specific unresolved contract. |
| M1 — observations/diagnostics | `process/observation.rs`, launcher observations and `resource_observation.rs` provide identity-bound Known/Unknown counters/service windows. | Complete production progress/phase sampling and diagnostic projection for each M3 adapter; bind overhead/platform limits to actual owners. | Operator can see current node/workload CPU, memory, progress and Unknown reasons; pacing is not misreported as low encode capacity. Platform/overhead acceptance remains M7. | Primary Codex harness (`/root`). |
| M2 — policy/settings/learning | `adaptive_resources.rs` has atomic vectors/families/retained roles; `resource_history.rs` bounded priors; `resource_policy.rs` advisory trial/deadline/cooldown logic; `resource_settings` and `store/planning_capacity.rs` preserve settings provenance/authority. | Wire these components into the live node owner and production planning/admission; feed real service samples/epochs, persist useful history, apply current hard bounds and four-state settings without rewriting saved intent. The selected finite core owner now records actual identity-bound service windows and projects history diagnostics. Production planning still does not consume those samples or the trial policy; helper existence is not adaptive admission. Depends on M1 and finite M3 owners. | A normal request uses current hard caps and genuine measured evidence; Automatic can learn safely, explicit/legacy caps and both zero meanings retain their contract; failure cooldown and paced workloads cannot invent headroom. | Primary Codex harness (`/root`). |
| M3a — critical custody/runtime backend | Dedicated node-local journal, lock-bound startup/reconstruction, retained prepare/arm/seal/settlement book, actual root/source/discard-pipe ownership; Windows LIVE original-Job proof plus restricted private local-graph receipt. | C1–C3 below: supported Linux pre-entry/nonescape/object-continuity recovery; exact runtime manifest/member settlement; real production source/writer/scratch adapters and retirement. Current Windows storage/restart unsupported and current Unix cleanup UnknownHeld do not satisfy this. | One finite producer can actually start, stop, commit settlement and free capacity; restart retains/reconciles its original obligations without deleting protected work or leaking every normal slot forever. | Primary Codex harness (`/root`); use existing authorized native compiler/environment evidence. |
| M3b — all pipeline adapters | Selected software VOD connects finite/native custody. Selected local rolling copy reserves the Rust parser and writer alongside the native setup and enforced memory and task ceilings when the verified Linux engine and delegation support containment. Named-arm launch and checked cleanup hold uncertain reservations. The delegated Linux fixtures passed on `cd2b8bbcf`: root-only cancellation, checked preclone refusal, and valid H.264 fMP4 with leaf removal before refund. Automatic static output and typed cache retirement are connected. Other recipes retain legacy admission; their daemon-side memory is bounded and enforced (`OrdinaryGenerationMemoryBound`), and its total becomes the daemon share of each recipe's adapter charge, with containment, when that recipe moves. | After the first finite path: connect finite/rolling/continuous and processed helper graphs, audio/subtitle/copy/cached/direct/range, Live/DVR shared transport plus each sink, fragment/index/background work and ingress relay; replace whole-budget background holders with real yield/retirement; preserve shared-role transfer and paced/producing phases. Depends on M3a plus M1/M2. | Every M0 row uses the service, counts each retained/shared owner once and retains costs until its real terminal event; foreground playback can reclaim background capacity without stealing live work. | Primary Codex harness (`/root`). |
| M4 — worker runtime (Store is delivered) | Integrated SQLite/Hiqlite attempt/request/domain transactions, Prepared/winner/adoption fences, legacy-writer guards and Source activation guards. | Worker Prepare/Adopt/cancel/status and capability advertisement are connected for selected ordinary software/copy; immutable root intent is checked. Bounded same-request retry is connected; foreign-fence cleanup is connected. Finish the unclosed-provisional inventory consumer and remaining processed/native adapters; copy native launch/partial-start is connected but unqualified. Source/storage domains remain unresolved; origin Fence never issues Close. Depends on local M3a/M3b owners; Store rows alone are not remote workers. | A same-quality remote preparation really runs on an eligible worker, only one exact winner adopts, losers retain physical cleanup, old peers keep legacy behavior and cannot bypass new authority. | Primary Codex harness (`/root`). |
| M5 — placement/delivery domains | Advisory policy contains peer-first/common-deadline concepts; M4 Store supplies bounded attempt/domain claims. These are prerequisites, not dispatch. | Connect offers/ranking and bounded same-quality peer retry before quality fallback; spend one original deadline including activation reserve; bind NAS/shared source and ingress/relay commitments, partition/mixed-peer/drain decisions to actual owners and telemetry. Depends on M4 and M1/M2/M3 accounting. | Local-full/peer-idle requests preserve quality and incumbent playback; shared storage/relay saturation or drain refuses misleading capacity instead of moving only the processing label. | Primary Codex harness (`/root`). |
| M6 — operations/client explanations | Custody/source evidence docs and existing settings authority/API contracts are present. | Expose normal settings and read-only readiness/Unknown/fallback/placement explanations, real drain blockers and compatible client diagnostics; complete API/operations references. Depends on actual M2–M5 behavior, not a new feature toggle. | Operator sees why a request stayed local, moved, waited or fell back; drain does not report reboot-ready while prepared/losing/relay owners remain. | Primary Codex harness (`/root`); same draft PR #1248. |
| M7 — final review/qualification/landing | Source-bound compile receipts and authored regression anchors; draft-paperwork checks only. No implementation behavioral test batch or completed-candidate review yet. | Finish implementation, actual independent final review, fix findings, then once-only affected tests/fast lane and applicable native/cluster/platform acceptance; merge authorized exact candidate. Retry only failed/invalidated checks. | A reviewed, actually qualified artifact is merged with explicit platform/evidence limits. Compilation/body counts never replace this. No deployment is authorized. | User-managed independent review; primary Codex harness (`/root`) fixes/qualification and authenticated publication/merge. |

## Production owner map — open adapters

Known source seams are mapped below; this is not exhaustive coverage proof.
Each missing adapter remains open.

| Work | Construct, terminal owner and current admission | Adaptive adapter still needed |
|---|---|---|
| Direct play, byte ranges and cached segments | HTTP handlers; selected VOD serves materialized files through its retained producer owner. Direct/range source paths use `SourceFence` / source actors; response bodies retain their reader owners. | Selected finite VOD and Linux local/file-grant/shared direct ranges are connected to original `DirectSourceOwner` read jobs, escaping buffers and body retirement. Their behavioral/native acceptance remains open. Legacy probe/index child-copy admission is separate; the direct lease cannot fund a new inherited child. |
| Progressive/HLS copy and remux | [`produce_copy_output_job`](../../crates/plurxd-media-core/src/transcode/manager/produce.rs) opens the source; [`spawn_copy_reader_owner`](../../crates/plurxd-media-core/src/transcode/producer/prepublication_executor.rs) owns stdout and the scratch writer. Rolling retirement owns child reap and scratch cleanup. | [`EncodePermit::admit_source_copy`](../../crates/plurxd-media-core/src/vodencode.rs) estimates CPU/decoder capacity; copy preparation also uses `admit_fragment`. A runtime adapter must join source, child, reader, package/scratch and egress through retirement. |
| Software and hardware transcode | Rolling start constructs session and child in [`manager/start.rs`](../../crates/plurxd-media-core/src/transcode/manager/start.rs) / [`rolling/session.rs`](../../crates/plurxd-media-core/src/transcode/rolling/session.rs); `RollingRetirementSettlement` owns reap and scratch convergence. | Existing `Admissions` bundles and rolling settlement remain separate from whole-graph runtime accounting, including helper processes and response delivery. |
| HDR/DV/HLG/tone mapping, scaling and deinterlacing | DV runtime, Mac processing and ordinary filtered encode construct distinct processing graphs and helper children. | Adapter must account the complete graph, transfers, authoring and helper-child terminal ownership; an encoder-only claim does not cover this row. |
| Audio-only and subtitle work | Playback owns audio-only processes; [`subtitle_work::run_subtitle_work`](../../crates/plurxd-app/src/subtitle_work.rs) owns the durable job fence and cancellation through settlement. Request-path subtitle extraction runs in one detached flight per cache key, owned by [`ensure_vtt_at`](../../crates/plurxd-media-core/src/subtitles.rs) for whole-track, burn and warm-up sidecars; every caller only joins it. | Subtitle queue work uses [`admit_fragment`](../../crates/plurxd-media-core/src/transcode/manager/construct.rs); foreground self-claim has a separate one-CPU admission. Each ffmpeg step of a request-path flight takes one CPU thread ([`on_flight_thread`](../../crates/plurxd-media-core/src/subtitles.rs), through [`admit_escalating_helper`](../../crates/plurxd-admission/src/request_helpers.rs)). A realtime caller waits as foreground work, a background caller as a companion, and a viewer who joins raises the flight. A step waits at most five seconds and holds its thread until ffmpeg is reaped. A refusal answers retryable pending and leaves no negative memo. When work that will not yield (live, speculative, companion) fills the budget, a foreground step gets one recorded thread of headroom. Playhead window extraction admits its ffmpeg steps the same way, as foreground work in the caller's own task, where a supersession cancels a waiting step. Serving a peer's range request takes one companion thread or answers 429. Still needed: join extraction and source I/O, the decoder process, memory and realtime output to a common runtime owner. |
| Continuous/adaptive VOD | `rolling::Session` owns producer state; its retirement settlement retains admission, child and scratch cleanup. | Existing encoder admission and scratch ledger do not account successor overlap, source reads, retained reader memory and response egress as one family. |
| Live TV and timeshift | [`DvrTransport::spawn_transport_worker`](../../crates/plurxd-media-core/src/live_tv/dvr.rs) owns tuner ingress; `LiveTvProcess` retains child/job and optional video admission. | Transport lease and `admit_live_tv` cover distinct pieces; add a runtime claim spanning tuner, process, fanout, ring buffers and latency. Copy/audio-only paths have no video permit. |
| DVR recording | [`DvrSink`](../../crates/plurxd-media-core/src/live_tv/dvr.rs) owns a bounded queue and writer task through `sync_all`/close; transport fans bytes out to attached sinks. | Sink queue and writer lifecycle need recording storage, write deadlines and transport resources joined under one durable runtime owner. |
| Chapter thumbnails | [`spawn_extraction`](../../crates/plurxd-http/src/http/chapter_thumbs.rs) owns one encoder per request in a detached task, behind a two-way fan-out cap. | Admitted as one-thread companion work through [`admit_companion_helper`](../../crates/plurxd-admission/src/request_helpers.rs), with `-threads 1`. It gives its thread back to a viewer that is waiting and answers 503 with `Retry-After` while the CPU budget is full. The thread is held until the encoder is reaped. Still needed: memory and output under a runtime owner. While an index or copy-preparation pass holds the whole budget, thumbnails wait; S1b measures those passes. |
| Background indexing, previews, pretranscode and probes | [`admit_fragment`](../../crates/plurxd-media-core/src/transcode/manager/construct.rs), [`produce_pretranscode_job`](../../crates/plurxd-media-core/src/transcode/manager/produce.rs), and [`start_source_probe`](../../crates/plurxd-media-core/src/transcode/source_preparation.rs) have separate owners; probe settlement retains source, child/pipe cleanup and permit. | Preserve each existing job fence while unifying source, scratch/result memory, child and yield/reap accounting with foreground priority. |
| Cluster relay and remote source read | [`relay_if_remote`](../../crates/plurxd-http/src/http/hls/relay.rs) resolves the owner; [`relay_response_with_limits_observed`](../../crates/plurxd-media-core/src/media_sessions.rs) owns upstream stream and bounded body-channel pump. | Relay limits and durable routing do not create local adaptive claims for ingress, network/egress or remote worker/source resources. Add worker-owned preparation and per-node accounting; do not infer capacity from peer booleans. |

## Critical path and next vertical closure target

The next user-visible vertical target is deliberately narrow and already in M3:
**one ordinary software finite VOD producer using durable finite admission through
normal completion/cancel and retained accounting, with its capacity reusable.**
It is not all pipelines, a remote worker, a new platform promise or speculative
growth. It cannot be declared done by adding another private proof helper.

| Step | Exact source work still required | Completion condition / dependency |
|---|---|---|
| C1 — supported owned-workload cleanup and recovery | Final C1 amendment accepts trusted fixed-software/known-helper normal ownership, without hostile arbitrary-descendant claims or a custom broker. Implement that concrete graph; preserve uncertainty, write-ahead and all real owners. | Normal actual waits/joins/FD/sink closure or transfer; restart needs positive exact old-domain completion, not a restart request/new namespace. Current managed-runtime evidence transport remains missing; normal source work does not wait for it. No host setup implied. |
| C2 — real graph/member settlement | Original fixed source/root/task/pipe and prearmed output/sync owners connect to typed journal settlement and atomic R→S transfer. Metadata, client and native partitions survive S. Complete native/index/private-runtime peaks, selective recovery and remaining pipeline graphs are still missing. | Compiled source is not accepted execution. Every actual owner must close or transfer before the same-ledger swap; unknown outcomes stay charged. Required behavioral cases wait for completed-candidate independent review/fixes. |
| C3 — connect the existing VOD owner | Selected Linux ordinary software VOD connects held source/output, producer/HTTP, original partial-start cleanup and operator cache quota through finite admission. Selected copy app/control custody, quota, controller barrier and named launch/release replay are connected. Copy per-state native witnesses and internal-only nonentry semantics are connected; execution remains unqualified. Full memory bounds and cold adoption remain open. | The actual request must produce, stop and return finite capacity through its original receipts. Source is connected; behavior, reuse and physical acceptance remain unqualified. Broader recipes still need their concrete adapters. |
| R1 / C4 — restart availability and acceptance (separate from first live-path connection) | Replace the all-startup pending refusal in `resource_runtime.rs` with protected selective reconciliation and applicable admission refusal; keep unrelated serving safe. Author exact normal/cancel/crash/restart/capacity-reuse cases now; execute required behavioral cases only after complete candidate review/fixes. | Conservative restored holds are mandatory. Positive old-domain completion and selective recovery remain required before final acceptance, not a universal restart-backend gate on V1–V5. Acceptance needs actual applicable post-review evidence. Other M3 adapters and M4–M6 remain separate rows. |

The final C1/SourceFile-v2/retained-output and first-root bootstrap contracts are
delivered, not blanket design gates. `bb4979850` binds source-copy/task plans to the
actual runtime graph before prepare; `394498d0f` implements strict V3 first-root
audit plus shared output-policy source. `d9f8f82ca` wires V3 manifest/journal/history
and retained known-result runtime. `7c51011f1` owns an immutable configured-root
binding and actual prearmed namespace-root job/fd; `7b783effa` extends that SAME
owner through real component/child/known-outcome composition. `735387e96` adds
held-directory native publication input, not the ordinary journal/caller bridge.
Next is that actual source/sink/readers bridge and conserving retirement; no production
settlement or finite admission is claimed. These are source gaps, not test gates.
Adaptive policy does NOT require a
custom broker. Trusted owned-workload cleanup and crash accounting remain;
completed exact PID-namespace teardown can close its process domain, but a restart
request/new namespace cannot. No service/security/configuration/deployment change.
Same-host restart target means same-kernel-boot daemon restart with proven original
object/owner continuity; reboot/rollback/foreign-domain recovery remains unsupported.

## Why Windows LIVE advanced before Linux/restart

The source already had a Windows suspended-before-assignment, no-breakaway Job
launcher, so its missing live terminate/query and local owner composition were
implementable against an actual existing native object contract. Genuine SDK-bound
cross compilation became available and exposed real source errors, which were
fixed. Those receipts establish compilation only; no Windows behavior was run.

Linux's positive cleanup/restart backend is not implemented here. The final
trusted-workload amendment supersedes the broker proposal; source still must own
and close every actual helper/task/FD/sink. Windows' unnamed Job and unsupported
durable-storage path do not prove restart recovery. The Windows slice remains a
source prerequisite, not usable finite playback or a milestone.
C1–C4 remain the explicit route to the first usable finite path.

## Decision — process instances and kernel tasks

**Status:** accepted implementation direction, 2026-10-23; source integration and
qualification pending. The primary integration owner selected this within the
approved plan's separate thread-limit and CPU-use contract (§4.1).

Linux pids limits, threads-max and RLIMIT_NPROC constrain kernel tasks. A fixed
FFmpeg root is one process instance, but encoder thread options do not bound all
its decoder, filter, demuxer and runtime threads. Charging one process against
these limits therefore supplies a known minimum, not a known task peak.

Keep process-instance charge and kernel-task capacity separate. Every current
producer with a persisted positive process count has an explicit derived unknown
task-peak claim; process-free retained output has none. This derives from the
existing durable vector and does not fabricate a numeric peak or rewrite frozen
journal formats. Unknown task producers serialize against all other active
process producers in either insertion order, with minimum root count checked
against task headroom. Existing physical retirement/settlement is still required
before that claim disappears.

**Amendment, 2026-11-25 — contained native producers.** A finite producer whose
request selected the delegated native domain now has an enforced total task
bound: the native plan names the exact `pids.max` and `memory.max` written to its
own leaf before any child enters, and entry fails unless the kernel reports
those values. The ledger records that ceiling as a known task claim, and the
already-paid ceiling as a known memory claim, when node memory and kernel-task
capacity are both known; otherwise the producer keeps the unknown claims above.
Known contained producers may run side by side while the sum of their task
ceilings fits the fresh kernel-task headroom (threads-max, every ancestor
`pids.max` minus `pids.current`, and RLIMIT_NPROC). That headroom already
excludes their live tasks, so incumbents are conservatively counted twice. The
durable row keeps the existing `bounded_active` memory key; the task ceiling is
not persisted, so restart reconstruction derives an unknown task peak for every
restored root and serializes new producers exactly as before. Uncontained and
legacy roots are unchanged.

Sibling leaves share the delegated parent's own `memory.max` and `pids.max`, and
kernel enforcement is hierarchical: a leaf whose ceiling fits only the node can
still be starved or OOM-killed by a sibling. Coexistence therefore also requires
that the summed leaf ceilings of every contained producer fit the parent's
ceilings, read at startup and reverified at each entry; otherwise admission
refuses and the request stays on ordinary admission. The standing native reaper
is a daemon thread outside that parent and is charged against node headroom.

Linux deployments can set `PLURX_NATIVE_CGROUP_LEAF_LIMITS` to a comma-separated
memory byte count and kernel task count for each finite producer, including
ordinary and trial producers. Both values must be positive and fit inside the
parent. The memory value must be a host page multiple. Use an explicit
`PLURX_NATIVE_CGROUP_ROOT` dedicated to this daemon. The factory must find
its originally pinned parent clean at first use, and this daemon needs exclusive
controller and task migration authority throughout the factory lifetime. With
the override absent, each leaf still takes the parent's entire ceiling and
producers serialize. The override carries no automatic sizing or qualification
claim. Actual entry, cleanup, and node and parent capacity checks still apply.

Ephemeral support remains an unknown member, but it may join several producers
when every one is contained: the unknown component is then support alone, no
larger than the support-plus-one-producer mix admission already permits, and
everything added beside it is kernel-bounded and counted against headroom.

For unknown claims this is the conservative cold-producer policy, like the
approved unknown-memory path. It permits one producer without promising that the
producer cannot exhaust the kernel limit; task peak and managed peak remain
Unknown in diagnostics.
A hard total-task guarantee requires an enforceable execution bound, not a
thread-count guess, a watchdog or a fabricated zero. A future known task claim
must carry that bound and durable evidence before it can relax serialization.
Reserving an arbitrary count, treating encoder threads as total tasks, and using
a memory claim to label task uncertainty were rejected because their units or
evidence do not support admission. No feature switch is introduced.

## Decision — daemon metadata follows its real owner

**Context.** Native scratch closure does not destroy the daemon rendition's
recipe, immutable plans, manifest, engine references or buffered responses.
Crediting that memory at native close would permit the next producer while
those allocations remain resident. A never-started pump also retained a
back-reference to its own preparation until its planning payload was disposed.

**Decision.** Keep a separate, explicit metadata partition in the original
finite reservation, with recursively measured requested capacities and a
nonclone lease held after the rendition's payload fields. The same response
budget tracks the independent metadata/body lifetimes. Its drain event is a
factual notification, not native closure or refund authority. The existing
maintenance owner closes registration under the per-key gate, moves exact
control/output selectors into a compact closing entry, releases the gate while
real driver/request owners drain, and settles through the original core
operation. Unknown outcomes retain the closing entry and block replacement.
Known cancellation disposes planning payloads before credit and removes its
settled registry entry. These changes remain unqualified source.

**Limits and next source work.** Fixed reader/demand tables and charged marker,
control, terminal and response payloads now have an enforced client-state
partition. Candidate S retains those partitions; its actual core and daemon
persistent-owner capacities are being checked before the narrower swap. This
requested-capacity accounting does not establish a whole-RSS or allocator bound.
The native lifecycle fixture's strict producer-memory return remains unrun.
No milestone is closed by a helper, lease or compiler alone.

## Decision — a session can outlive a finite incarnation

**Problem.** A finite role's lifetime is its `Rendition` incarnation: its
metadata and client leases are fields of that object, and its close drains
them only after every `Arc<Rendition>` drops. A deferred companion admitted
eagerly at create held a finite compatibility permit and R before the
primary's first frame, so it could starve the primary it was waiting on.

**Decision.** A session's child role may have no incarnation: it is
*parked*. A parked child (`ParkedMediaReader`) keeps only what installing it
needs: its own request and frozen recipe, the create's settings, viewer
demand and admission purpose, its candidate identity and its rendition key.
It holds no reader, demand, encode credit, R, compatibility permit or child
process, and it is absent from the family until installed.

One install routine attaches an incarnation to a parked child. It builds or
joins the incarnation under that key's build gate, then takes the parent's
lifecycle and checks its incarnation fence (the order controlled admission
already uses), then reserves the child's reader from the new rendition's own
client lease and inserts it carrying the parent's accepted control. Only then
does ordinary controlled admission run. A refused build leaves the child
parked and returns its typed refusal. A build that cannot attach is purged at
once instead of holding its admission until a dormant TTL.

A controlled v2 companion is created parked and installed at the first
presented primary, or when an accepted selection names it.

**Successor generations.** A fresh finite producer encodes one suffix of
the title, from the entry its request needs. When readers need an entry it
cannot reach (before its start, or further ahead than a restart costs, by
the legacy scheduler's own placement rule), a new incarnation of the same key
replaces it at the lowest owed entry, one succession per key at a time. Every
attached session (primary or child) is parked first: its reader and finite
client slots are released so the predecessor can drain, and its GETs answer
Pending. The predecessor then closes through the ordinary finite close; at
its locked refund the charge is rebound to the successor, and its
compatibility share and cache grant are handed over instead of retired. The
successor is built and published with that handover under the key's build
gate, and each parked session is reattached with its reader state,
re-reserving its slots from the successor's own lease. A refused rebind
leaves the parked sessions a typed capacity answer. No timer drives any step.

**S is a joined producer's retained output over its planned range.** A
joined R is read-fenced until its handoff to S, so a finished suffix retires
its own range [first segment, end) to S just as a full title does, returning
the producer's CPU and memory and staying readable. Cacheable and
recoverable are separate properties that require a first segment of 0: a
suffix S commits no retained cache, closes its cache grant, is never
admitted, and is evicted (not recovered) after a restart so its key builds
fresh. Succession from an S is evict-and-admit in one ledger section: the S
leaves and the successor's whole producer charge is admitted, which may be
refused for capacity with the typed answer.
