# Local copy on the one engine — build plan for the rest of item 6

**Status:** open. Step 1 and step 2's publication guard are on main. Trigger
attribution and steps 3–10 remain open. The order of work was revised on
2026-12-10 ([§2a](#2a-order-of-work-revised-2026-12-10)).

**Executes:** item 6 of [PLAYBACK-START-STATUS.md](PLAYBACK-START-STATUS.md)
under the [A1/B1 build contract](PLAYBACK-START-A1-B1-BUILD.md) ·
**Written:** 2026-11-12 against `item6` @ `92c0e28`

Any agent may work a step. Claim it by adding a row to the Execution log at
the end, with your exact model identifier and session, before you start.
Work the steps in the order of §2a unless a step says it is independent. Every path is
under `crates/plurxd/src/` unless it starts with `plurx-core`; re-verify
names by function, not by line. Unit tests are written with each step and
run once, in the fast lane, when its PR is together; a step's log row says
whether that run has happened.

**Stop and flag** if a step seems to need any of: a second claim service or
a third copy engine; a feature gate, timer, poll or watchdog; a local
viewer made from a Sharing principal; a start that waits on an Analysis
write; removing a serving path before its replacement has served the same
titles on the fleet.

## 1. Objective

One copy engine cuts what a local viewer is served and, in the same read,
the canonical rows of the title's v3 copy index. Today only shared (Source)
playback does that. Local playback is served by two other producers and its
index is built by a second read.

Three properties hold after every step, not only at the end:

- Live HLS plays every title. The rolling copy path keeps serving every
  start the engine refuses, permanently (§3 step 10 says exactly what is
  removed and what stays).
- A leader restart does not interrupt playback. No step adds a Store write
  to the path between a start request and its first segment, or to segment
  serving.
- There is one copy engine. Every step moves work onto `copyrange` or
  leaves it where it is; none adds a producer.

## 2. What exists

| Path | Producer | Rows for the index |
|---|---|---|
| Shared (Source) copy | `copyrange::CopyRangeProduction`, started by `transcode/source_actor/growing.rs::prepare_source_growing` | Committed ranges, sent as `CompletedCopyRange` under `CopyObservationAuthority::Source` |
| Local cold copy | The rolling copy segmenter (`plurx_core::transcode::copy_pipe_args`, `copyseg`) | None |
| Local indexed copy | Plan-verified VOD generations (`vod/generation.rs::spawn_generation`) from an existing index | None |
| Background | `copyrange::fill_copy_gap` under an Analysis phase (`copy_analysis/work.rs::fill_gaps`) | `AnalysisCopyRows` |
| Content analysis | The fragment-index pass (`fragindex.rs`, one whole-file `ffmpeg` with ride-alongs such as `subtitle_ride_along`) | Node-local index rows only |

Item 6 step 1 (#1535) added `CopyObservationAuthority::Local` and a
row-less `CopyIndexDemand`: a local copy start without a v3 index asks, and
the Analysis worker builds the index by `fill_copy_gap` when the source is
idle. That is the standalone form of the copy-index job.

The growing engine is bound to the Source worker at nine points. P1–P4 are
structural; P5–P9 are behaviour a local owner must supply itself.

| # | Point | Where | Source-only today |
|---|---|---|---|
| P1 | Range storage identity | `copyrange/storage.rs::CopyRangeFiles::create` | Takes a `SourceDispatchAssignment`; payload directory is `source-copy-ranges/<incarnation>/<range>`; manifests record the Source incarnation, request and owner key |
| P2 | Generation ownership | `copyrange/pipes.rs::spawn_source_generation`, `CopyGenerationOwner` | Variants are `Source { owners, dispatch, authority }` and `Analysis { phase }` |
| P3 | Input admission | `growing.rs` via `foreground_source_request` and `SourceInput::open_foreground_held` | The request is keyed by the Source incarnation |
| P4 | Serving | `growing.rs::SourceGrowingBacking`, `CopyRangeFiles::playlist` | The range is served by the Source viewer actor's own playlist, not a VOD session's plan |
| P5 | Recipe and probe derivation | `growing.rs` (`CopyVideoOptions::from_probe(file, probe, false, preserve)`) against `vod/generation.rs::copy_video_pipeline` (`has_dovi_rpu()`) | The two paths pass a different `have_dovi_bsf`. Verified: for a Dolby Vision HEVC file copied with DV stripped, that flag changes the bitstream filter argv and therefore `identity_for`, so on a node whose ffmpeg has the DV filter one file gets two source keys, one per path |
| P6 | Range liveness and the owner loop | `growing.rs`, the loop after `complete_source_media_session_publication` | The Source lease heartbeat renews the gate, refreshes the read bank and ends the range on expiry or revocation |
| P7 | Seek and control state | `CopyRangeProduction::observe_demand`, `rolling_source_watermarks` | Demand snapshots and watermarks come from the Source viewer's control state |
| P8 | Crash-orphan reaping | Source session recovery over `source-copy-ranges/<incarnation>` | A range a dead process left is reaped through its Source incarnation |
| P9 | Rendered milestone | `checkpoint.first_frame_rendered`, set from the Source route's accepted rendered report | No observation is sent before it |

## 2a. Order of work (revised 2026-12-10)

The step numbers below are unchanged; the order they are worked in is not.
A design review against a month of fleet starts
([path map](STREAMING-PATH-MAP.md)) found:

- Only an existing index gives a native client (Apple, Safari, Android) a
  start near three seconds. Steps 4–8 serve a cold title from the growing
  engine, but native admission (A1-N, 48 s of produced media) still applies,
  so they bring a cold native start to an estimated 5–10 s, not 3 s.
- About two thirds of first plays served by the rolling engine were files
  more than a week old. The index queue published about 140 a day against
  about 1,200 waiting, and a change of engine digest retires every
  engine-keyed (v2) head. Coverage does not converge on v2.
- Local playback resolves a v3 head first, but nothing produces one for a
  title nobody has played through Source: the fleet had published none.

So coverage that survives a deploy comes before the engine migration:

1. **Measure first.** Record the server's time to first publication on each
   rolling start, and attribute every indexed title that still starts on the
   rolling engine by its recorded reason. No behaviour change.
2. **Index-queue failures.** Triage the failed classes (`attempt_limit`,
   `index_completion_unverified`, `index_process_failed`, `truncated`) and a
   health verdict that reads healthy while a foreground request waits for
   days. No added retry, timer or watchdog.
3. **Step 3, with discovery asking for v3.** Library discovery
   (`State::build_fragment_indexes`) asks per copy-video identity that lacks
   a v3 head, not per missing node-local index, and the pass that answers
   produces the v3 head in the same read. Background indexing is held back
   per source by `SourceReadBudget` and foreground pressure, as the demand
   worker already is, not by the whole node being idle.
4. **Adoption of validated v2 heads** (build contract §6.3), so the existing
   library is not read again.
5. **Step 2's trigger value.** Hygiene; independent.
6. **Steps 4–7**, as the path for a file too new to have been indexed.
7. **Step 8 only if step 9's counts justify it.** It moves the indexed
   start, the fastest path there is, for no start-time gain.

Acceptance is read from `scripts/start-matrix`: the rolling share of cold
copy starts of files older than a week falls toward zero, the indexed-copy
cells do not move across a deploy, and a cold native start with no index is
reported per transport rather than against one five-second figure.

## 3. Steps

### Step 1 — Durable demand (built, on main)

A demand survives a restart.

- **Owner surfaces:** `copy_analysis/work.rs`, `copy_analysis.rs`,
  `copy_analysis/physical.rs`; `plurx-core/src/store/analysis_coordination.rs`
  and the trait in `store/background_jobs.rs`.
- **Change:** a demand makes its coordination request on its first attempt,
  once, before the foreground-pressure check. On the first pass of a
  process the worker reads the `local-play.` requests its predecessor left
  (queued, or still claimed by that dead process), rebuilds each demand
  from the catalogue and the request's own recorded object and video
  identity without opening the file, hands a dead claim back, and keeps
  those requests out of the stranded retirement. A demand dropped unbuilt
  retires its request.
- **Acceptance:** a title played locally before a restart is indexed after
  it without being played again; a demand whose file changed in the
  catalogue is dropped and one whose object changed is refused by the
  unit's source fence; no write and no file read is added to any start or
  to boot.
- **Tests (written, in `copy_analysis/quarantine_tests.rs` and
  `plurx-core/src/store/copy_index_v3_tests.rs`):** the store listing,
  keep-list and retire-by-id; recovery and its drop cases; the first pass
  calling recovery and keeping the request; the request made before the
  source is idle and not made twice.

### Step 2 — `local_playback` trigger and the legacy head guard (independent of 3–10)

The publication guard can qualify independently of the new trigger value.
Both stores replace the existing publication trigger atomically and keep
their schema versions, so the old writer can still submit the same command.
The new trigger value still needs the mixed-version rollout described below.

- **Owner surfaces:** `plurx-core/src/store/fragment_index_cluster.rs`
  (schema and both `valid_request`s), `store/sqlite/fragment_index_cluster.rs`,
  `store/hiqlite_fragment_index_cluster.rs`, the migration lists of both
  backends, `store/background_jobs_schema.sql`;
  `copy_analysis/work.rs::coordination_request`; `web/pages/analysis.js`;
  `http/analysis.rs` filters if they enumerate triggers.
- **Change, one schema version on both backends:**
  - `analysis_requests.trigger` accepts `local_playback`. Demand-driven
    requests enqueue with it; the `local-play.` id stays as the carrier of
    user and playback. Recovery (step 1) selects by trigger. `playback`
    keeps its meaning of a waiting viewer; nothing reads `local_playback`
    as one.
  - Existing rows with trigger `background` and a `local-play.` id under a
    `coordination-contract:` pipeline are rewritten to `local_playback` in
    the same version.
  - `background_job_publish_fragment_command` is redefined so its "no newer
    request" guard ignores `coordination-contract:` rows. Verified today: a
    queued, running or `ready` coordination request newer than a legacy
    `fragment_index` request of the same file and target stops that legacy
    request's publication from advancing `cluster_fragment_index_heads`.
    Source coordination rows have done this since item 2; `local-play.`
    rows widen it.
- **Hazards the migration must answer:**
  - `analysis_coordination_roles` and the other children reference
    `analysis_requests` with `ON DELETE CASCADE`, and
    `analysis_coordination_preserve_live_role` is a `BEFORE DELETE` trigger
    that silently ignores the delete of a live coordination row. A rebuild
    by copy-and-drop either deletes every child or leaves the old table
    half emptied. Drop the dependent triggers first, move the rows with
    the table renamed rather than deleted from, and recreate every trigger
    and index by name.
  - Release sequencing, with no gate: the version that reads, migrates and
    accepts the value ships first; a node writes the value only once the
    cluster's active protocol range (`MembershipManager::active_protocol_range`,
    the existing rollout mechanism) says every member accepts it.
- **Acceptance:** child row counts, triggers and indexes identical before
  and after, by name; an old binary reads the migrated table and a
  mixed-version Hiqlite cluster (one old voter) keeps enqueueing and
  claiming; rollback defined before the writer is enabled, as the
  contract's step 1 requires; the Analysis page and
  `GET /api/v1/analysis/jobs` show the stored trigger; a legacy head
  advances with a newer coordination row present.
- **Tests:** migration from the previous version with live rows in every
  state and with roles, interests and attempts, both backends
  (`make unit-core`); the mixed-version case; enqueue accepts the value and
  refuses a fifth; the head guard with a newer coordination row.

### Step 3 — The copy index rides the content-analysis pass

Paul's standing rule: every analysis job rides along with the analyze
pass, reading the same unfiltered input, and also runs standalone. The
standalone form exists (item 6 step 1). This step is the ride-along.

- **Owner surfaces:** `fragindex.rs` (`index_pass`, `build_riding_shared`),
  a new `copy_ride_along.rs` beside `subtitle_ride_along.rs` (`shared_index_argv`),
  `copy_analysis.rs` and `copy_analysis/work.rs`
  (a third observation source), `copyrange/observed.rs` and `census.rs`
  for the shared row and inspection extraction.
- **Authority, with no second claim service:** the pass already runs under
  its own claimed `fragment_index` request, custody and `SourceReadBudget`;
  those stay the only authority for its read. The ride-along does not
  claim the coordinator. It hands the worker one whole-title observation
  that names the pass's live claim and custody (a typed value only the
  pass can build from the claim it holds). The worker, which is the one
  coordinator, then takes the metadata-only coordination claim itself
  (it reserves no reader) and seals and publishes. The set accepts the
  observation on the same checks as an Analysis fill, with the pass's
  custody in place of a coordination phase.
- **Rows, and why a video-only observation is enough:** an `IndexRow` is
  defined on the video-only canonical pipe, which is what the pass emits on
  `pipe:1`. The engine checks an AV companion only because it also serves
  AV; the index does not contain it. Equality with the engine's rows comes
  from one derivation, not from trust: the pass's canonical output goes
  through the engine's own `CopyNormalizationContract::from_head` and row
  and inspection extraction, and the acceptance below compares blobs. A
  divergence that slipped through is still caught at use: every generation
  is verified against the index, and item 5 quarantines a contradicted head.
- **Clock:** the ride-along appends the packet clock output after `pipe:1`,
  never inside `copy_index_pipe_args*` (the rule `subtitle_ride_along`
  keeps, so no cluster cache key changes). Its reader always drains to end
  of file. If the consumer falls behind a bounded buffer, or the clock is
  unusable, the ride-along is abandoned and the reader keeps discarding, so
  ffmpeg never blocks on that descriptor.
- **Attestation:** not a second read where the pass records its own
  full-source receipt, which `physical::cached_full_source` already accepts
  (`LegacyFull`). Where the pass ran without one, one hash phase remains;
  that is a second read and the step's PR must say for which passes.
- **Product:** the ride-along's stage bytes are reported with the pass's
  progress, as the subtitle ride-along's are, and cancelling the Analysis
  job stops both.
- **Acceptance:** a title the pass indexes gets a v3 head from that read;
  its blob equals the one `fill_copy_gap` seals for the same file and
  recipe; the node-local index and its cluster cache key are byte-identical
  with and without the ride-along; a failed ride-along, and a
  descriptor-7 reader stalled for longer than the pass runs, cost the
  index nothing and do not lengthen the pass.
- **Tests:** row and blob equality against `gap_fill_tests`' whole-title
  fill on the HEVC and H.264 fixtures; argv digest unchanged; a ride-along
  failure leaves `IndexOutcome::Built`; a stalled clock consumer.

### Step 4 — A local owner at P1, P2 and P5 (no behaviour change)

- **Owner surfaces:** `copyrange/storage.rs`, `copyrange/pipes.rs`,
  `copyrange/census.rs`, `source_generation.rs`; one recipe derivation
  shared by `growing.rs` and `vod/generation.rs`.
- **Change:** `CopyRangeFiles::create` takes a range owner enum:
  `Source(SourceDispatchAssignment)` or `Local { session, viewer:
  LocalCopyAuthority }`. The payload directory and manifest binding come
  from the owner (`local-copy-ranges/<session>/<range>` for local).
  `CopyGenerationOwner` gains `Local`, owned by the local VOD session's
  producer slot and admission permit, with the same join-before-release
  discipline as the other two. P5: both paths derive `CopyVideoOptions`
  through one function that asks `has_dovi_rpu()`, so a file has one
  source key. That changes the Source identity of DV-stripped copies on
  nodes with the DV filter; their existing heads are simply not found and
  are rebuilt by demand.
- **Acceptance:** Source playback and gap fill behave exactly as before; a
  local owner can create, commit and retire a range in a test; one source
  key per file and recipe on every node. Manifest compatibility: a Source
  manifest written by the previous binary is read by the new one, and a
  Source manifest written by the new binary is read by the previous one
  (the owner field is additive and defaults to Source); local manifests
  live in a directory the previous binary never scans.
- **Tests:** the existing Source and gap-fill suites; storage tests for a
  local owner's directory, manifest and retirement; old and new manifest
  fixtures both ways; the identity of a DV file by both derivations; the
  producer-ownership inventory updated.

### Step 5 — Local input admission, liveness, control and reaping (P3, P6, P7, P8)

- **Owner surfaces:** `source_input.rs`, `source_custody.rs`,
  `transcode/manager` foreground request helpers, the local range's actor,
  `vod/session.rs`.
- **Change:** a local range opens its Inputs with a foreground request
  keyed by the local playback, under the read bank and watermarks the
  Source range uses. The local VOD session's existing lifetime is the
  range's owner loop: its activity and retirement end the range, and no
  second lease is added. Seek and demand snapshots come from the session's
  playback-control state. At boot, a local range directory whose session
  is gone is reaped by the same recovery that reaps the session's
  rendition.
- **Acceptance, measurable:** while a local range plays, the store shows
  exactly one `foreground_source_owners` row for the session, with the
  resource keys and phase sequence a rolling local session of the same
  file shows today; `foreground_source_pressure` answers the same at the
  same points; a background Analysis phase of the same domain pauses and
  resumes at the same transitions. A killed process leaves no range
  directory after the next boot.
- **Tests:** a recorded custody and pressure trace of a rolling local
  session compared with the range's; orphan reaping; seek and
  watermark updates from control state.

### Step 6 — Local serving attachment and rendered milestone (P4, P9; build contract step 4)

- **Owner surfaces:** `vod/session.rs`, `vod/shared.rs`,
  `vod/serve/create.rs`, the retained-manifest path, the A1-N publication
  helper, playback-control's rendered report.
- **Change:** a local VOD session can attach to a growing range as its
  rendition: one coherent snapshot backs plan, bytes and playlist (contract
  §5.1), the target is fixed before publication (§5.2), held EVENT views
  stay stable (§5.3), and admission is A1-N's. The first use is the cold
  local copy start, the case the rolling path serves today. Create still
  answers without awaiting an Analysis write. The session's accepted
  rendered report sets the range's `first_frame_rendered`. The rolling
  path remains the answer for any start the range refuses (unknown clock,
  oversized GOP, changed init), by the engine's own typed refusals.
- **Product:** a local range's payload is charged to the playback cache
  budget and shown with its session in Activity; stopping the session
  retires the range and its payload.
- **Acceptance:** the contract's 48-second native rate-1 case; a cold
  local start at 0 and at 90 minutes plays from the range on web, Apple and
  Android; a leader restart during such a session does not interrupt it;
  every refusal falls to the rolling path and plays. Device and fleet
  checks are run by us or by Paul.
- **Tests:** attachment, snapshot coherence and refusal fallbacks in
  `vod/tests`; client attachment and seek tests named by the contract's
  step 5.

### Step 7 — Local ranges commit observations

- **Owner surfaces:** the local range's actor from step 6,
  `copy_analysis.rs`, `copy_analysis/work.rs`.
- **Change:** after the rendered milestone, each committed local
  checkpoint is sent as a `CompletedCopyRange` under
  `CopyObservationAuthority::Local`, as `growing.rs` does for Source. The
  start still sends its row-less demand, and the demand is kept until a
  checkpoint of that range has committed and folded: only then do rows
  stand in for it. A set created or extended by a Local range takes
  `asked_by` from the range's authority, so its request is attributed, and
  is a demanded source: it makes its request before the source is idle and
  retires it if dropped, exactly as a demand does.
- **Acceptance:** a partially played local title publishes after
  background filling of its gaps, with no second read of what was played;
  a range that never commits leaves the demand to build the index.
- **Tests:** a local range's rows fold with an Analysis fill into the
  whole-title set (extend `gap_fill_tests`); the demand survives until the
  first checkpoint; attribution and persist-first for a row set;
  contradiction with a healthy head still quarantines.

### Step 8 — Indexed local copy starts on the engine, old path as fallback

- **Owner surfaces:** `vod/generation.rs`, `vod/plan.rs`,
  `vod/serve/create.rs`.
- **Change:** an indexed local copy start runs a seeked range of the engine
  verified against the index. The plan-verified generation stays in the
  tree and serves every start the range refuses. Nothing is removed.
- **Acceptance:** seeked and sequential rows equal (contract step 3);
  every refusal plays through the existing generation.
- **Tests:** the seeked-range verifier; each typed refusal falling back.

### Step 9 — Fleet acceptance

No code. On the fleet, over an agreed window, count local copy starts by
who served them: the engine, the rolling path after a typed refusal (by
refusal), the plan-verified generation after a refusal. Run the acceptance
list of [PLAYBACK-START-STATUS.md](PLAYBACK-START-STATUS.md) for A1/B1.
Record the counts and the titles behind each refusal in the status ledger.

### Step 10 — Removal, as its own change

- **Owner surfaces:** `copyseg`, `transcode/manager` rolling paths,
  `vod/generation.rs`, `tests/playback/rolling-producer-owners.toml`.
- **What stays, permanently:** the rolling copy path is what plays a title
  the engine refuses. It is removed only as the default for starts the
  engine serves. Its code stays for every refusal class step 9 counted
  above zero, and those classes are listed in the ledger by name. A class
  leaves that list only when the engine has learned to serve it and a
  later fleet window counts it at zero. Live HLS therefore plays every
  title before, during and after this step.
- **Change:** remove the plan-verified copy generation and the rolling
  path's use for starts the engine serves; remove a refusal class's
  rolling code only under the rule above.
- **Acceptance:** no title that played before fails to play.
- **Tests:** the inventory shrinks by exactly the removed producers; each
  retained refusal class still has its fallback test.

## 4. Guardrails

- A local owner never holds a Source assignment, gate or grant, and a
  Source owner never holds a `LocalCopyAuthority`.
- Receivers stay relays; only an origin node that can open the held object
  runs the engine.
- Processed Dolby Vision identity, Live TV and the encoded paths are not
  touched.

## The two-second startup acceptance

For starts from the beginning and saved resume positions, prepare the verified
init and playable media ahead of Play. Join that prepared range to the same
VOD rendition, timeline and session used for continued playback. Key reuse to
the source version, resolved video and audio recipe, and verified video
coverage at the requested cursor. Charge preparation to the existing cache
and source budgets. Keep native HLS admission for every fallback.

A published index describes where to read. Qualification for two seconds
requires ready media or a measured on-demand path that fits the remaining
budget. Local range ownership and serving in steps 4–9 still matter for
unprepared positions. Those steps do not themselves shorten native HLS
admission, so measure index-only and completely unprepared starts separately.

Measure Play to the first displayed frame at the requested position through
Cinema on physical Apple TV. Use the saved positions from the *Two Towers*
and *Axel F* incident, and run long enough to cross the prepared range and
seek again. Check selected audio, forced and selected captions, HDR/Dolby
Vision and recovery across ingress changes. Retain the Gran Turismo short
window Safari regression and verify the affected Android and web routes.
Count fallback, timeout and wrong-position attempts against the two-second
result.

## Execution log

One row per step, added when it is claimed and updated when it lands.
**Model** is the runtime's exact model identifier; **Session** is the
session id or URL. **Tests** says whether the step's tests have been run.

| Date | Step | Model | Session | Branch / PR | Outcome / evidence | Tests |
|---|---|---|---|---|---|---|
| 2026-11-12 | 1 Durable demand | claude-fable-5-2 | https://claude.ai/code/session_01BCWL9ypnQEiQUyRaZtMhh3 | `item6b` | Built, with its review fixes; clippy `-D warnings` and fmt clean, inventory and pins green | Written, not yet run: the fast lane is their one run |
| 2026-11-20 | 2 Publication guard | — | — | main, `3288945a4` | Guard installed on both backends; the `local_playback` trigger value is not built | Unit and store-contract tests in the tree |
| 2026-12-10 | Order revised (§2a) | claude-fable-5-2 | Claude Code, effort E-1632026A9A | `claude/start-plan-reorder` | Design review against fleet starts; step 1 confirmed on main | No code |
