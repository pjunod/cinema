# Continuous quality — build uninterrupted resolution changes

**Status:** implementation landed in PR #774; dated acceptance checkpoints below;
Dated pre-promotion checkpoint: measured Apple 262 quality and separate Apple 264 navigation evidence; PR #1156 owns later exact qualification, landing and install receipts;
physical/native and independent output
acceptance remain open; Firefox browser video passes on `89d790d2e` ·
**Updated:** 2026-10-18 ·
**Source anchor:** `origin/main` at `1b2ae4f62e7d131d18c088a643470e40cdb9789c`
· **Effort:** `effort/continuous-quality`

## At a glance

<!-- agent head: read this section first; the body below is reference. Keep it current when the status changes. -->

- **What this is:** Implementation contract for changing video quality without a pause, flash or audio seam on every client, web first, then native.
- **Where it stands:**
  - Pre-promotion checkpoint (2026-10-18): physical quality stays Apple 262 / `ef33cc71` with 79 focused units and three recovery journeys; Apple 264 navigation is separate. Tasks #1188–#1191 are merged/development-gated. Terminal run 5447/internal 5473 is failed (17 successful/six failed/18 skipped jobs; 48 named Rust failures). Later task and Source-body scheduling records are dated in §10.332; PR #1156 owns exact qualification, landing and install receipts. Independent display/audio, the TV codec boundary and Safari iOS user settings remain open; no Safari skip or physical 264 acceptance is inferred.
  - Per-milestone state lives in the evidence ledger (CQ0-CQ7 have partial results, CQ8 is "Not run"); empty rows are unfinished work. The tail of the file is a dated running log of review rounds and test repairs.
  - Execution order is CQ0, CQ2a, CQ1, CQ2, CQ3, CQ4, CQ5, CQ6, CQ7, CQ8.
- **Read further only for:**
  - what the viewer must get: `## 1. Outcome — changing quality must not restart healthy playback`
  - how current code falls short, and who decides: `## 2. Current code — the remaining seams are real`; `## 3. Decisions — continuous media and one decision owner`
  - request settlement, media and wire rules: `## 4. Intent and failure contract — every request settles once`; `## 5. Media contract — one presentation, aligned renditions`; `## 6. Wire and settlement — extending strict readers safely`
  - web and native client work: `## 7. Client implementation — web first, platform facts preserved`; `## 8. Settings, telemetry and acceptance — prove what the viewer sees`
  - the task list and its order: `## 9. Milestones — reviewable tasks on one effort branch`
  - what has actually been proven: `## 10. Evidence ledger — empty rows are unfinished work`

This is the implementation contract for Paul's request to remove the pause,
flash and audio seam during quality changes on every client, starting with
the web. Read §2–§5 before building, execute §9 in order, and keep the evidence
in §10. The September 16
[continuity build](QUALITY-SWITCH-CONTINUITY-BUILD.md) explains how prepared
replacements became reachable; this document supersedes its mandatory
reopen-on-failure policy, its Apple item-swap constraint, and its exclusion
of multivariant HLS **for this effort**. Existing production behavior remains
as implemented until the corresponding milestone lands.

Companions: [adaptive quality](../streaming/ADAPTIVE-QUALITY.md),
[lifecycle coverage](PLAYBACK-LIFECYCLE-COVERAGE.md),
[web asset layout](../clients/WEB-SHELL-LAYOUT.md),
[development pipeline](../DEVELOPMENT_PIPELINE.md), and the
[adversarial review](CONTINUOUS-QUALITY-REVIEW.md). Re-verify source symbols
at build time; the source has moved since the older continuity documents.

## 1. Outcome — changing quality must not restart healthy playback

The viewer can select a resolution or remain in Auto while the film keeps
moving and audio keeps playing. The requested quality can take time to
arrive. A failed optional change leaves healthy playback running and gives
a truthful, nonblocking result. The quality shown as delivered changes only
when that rendition is actually presented.

There are two delivery mechanisms:

1. **Continuous rendition switching** within a compatible HLS presentation.
   Keep the player, media attachment, audio rendition and film timeline;
   switch video segments at an independently decodable boundary.
2. **Prepared pipeline replacement** when the delivery family changes, such
   as source-copy to transcode or a codec/HDR/audio change. Keep the current
   picture until the destination has real presentation evidence. This remains
   a separately measured path and earns no automatic claim of continuity.

The order is deliberate: instrument and repair existing web behavior first,
then build continuous HLS, then adopt it on the native clients. Completing
web work does not close the native acceptance rows.

### 1.1 Scope and guardrails

| In scope | Boundary and reason |
|---|---|
| VOD manual quality and Auto rung changes | The reported issue; preserve existing selection and recovery authority. |
| Web hls.js, native Safari HLS, iOS, tvOS, Android phone and TV | Each engine requires its own evidence. Playwright WebKit is not physical Safari evidence. |
| Compatible bitrate/resolution changes | Start with H.264 SDR and shared AAC audio; extend to compatible HEVC/HDR families only with the same tests. |
| Existing prepared path | Repair failure policy and presentation ownership across all clients. |
| Server rendition ownership, admission, cancellation and telemetry | A playlist alone does not supply an on-demand encoder. |
| Live TV, DRM, offline downloads, audio-track changes, burn-track changes | Preserve behavior and run regressions; do not convert them into the first continuous ladder. |
| HDMI output-mode changes | Measure separately. Codec/HDR/frame-rate output changes can require a display renegotiation; no promise that a software fade removes it. |
| Native Auto policy rewrite | Out of scope. Integrate with the existing policy and the [native quality design](../clients/NATIVE-ADAPTIVE-QUALITY-DESIGN.md), rather than replacing its authority accidentally. |

No CSS fade, still-frame cover, zero dropped-frame counter or successful HTTP
response is evidence that moving pictures and audio continued.

### 1.2 Concurrent work — consume display-aware Auto, do not rebuild it

Paul explicitly required non-overlap with **Check Cinema transcoding
resolutions**, session `01a0f484-4b71-76d2-acfe-0b0975249d9c`. Its live work
was inspected on 2026-09-30 in the independent clone
`/private/tmp/plurx-auto-quality`, branch `codex/display-aware-auto-quality`,
HEAD `424f7d1625ddab2556cb18e84579164c08008f0b`, with additional uncommitted
implementation. That source is a moving dependency, not a branch to edit or
cherry-pick selectively. Its `DISPLAY-AWARE-AUTO-QUALITY-PLAN.md` §4.2 and
§7 own voluntary handoff safety, admission, candidate routing and native Auto.
Its latest updates explicitly describe failed-upgrade retention and spare-slot
admission fixes in progress. No message was sent to that session and no claim
is made that its owner agreed to transfer work.

| Responsibility | Owner / rule for this effort |
|---|---|
| Display fit, 1440/intermediate rungs, candidate identities, recipe/rate and manifest bandwidth correctness | Existing display-aware Auto session. Consume its resolved candidates; do not create another ladder or redo those fixes. |
| Auto reducers, transfer telemetry, original restoration, cooldowns, voluntary-upgrade retain-current and spare-capacity admission | Existing session. CQ1 verifies its landing and adds only any still-missing manual-change/continuous-media behavior. |
| Strict parser floor, route negotiation, target/capability revisions and existing prepared ownership | Existing session. CQ2a first reuses its landed contracts; extend only the independently missing cancellation/rendition semantics. No competing discovery/negotiation stack. |
| Same-player video-segment changes, shared audio, append provenance, bounded rendition serving, presentation capture | This effort's new scope. Production integration waits for the dependency boundary below. |
| Existing player, server, policy and fixture files edited by both plans | Serialize after the existing session lands and releases those surfaces. An isolated branch prevents accidental edits, but does not prevent duplicated work. |

**Immediate build allowance:** CQ0 may start now in this effort's independent
clone. Own new investigative files only: `scripts/continuous-quality-lab.mjs`
and `tests/playback/continuous-quality/`, plus this build/review record.
The user-authorized allowance extension on 2026-09-30 also permits the exact
additive path `scripts/continuous-quality-lab.mjs` under the existing
`playback.pipeline` owner in `validation/points.toml`, and the requested
indexed status page. Preserve every unrelated catalog entry. Use
read-only copies of the vendored library and generated media under this
clone's `target/continuous-quality/`. Do not edit the shared playback lab,
existing fixtures, production Rust/JS/Swift/Kotlin, settings, or the other
session's checkout during this phase. The new lab is a disposable/integrable
feasibility probe, not a second production acceptance oracle; its captures
must later be wired into the existing playback lab.

**Dependency boundary before production edits:** read that session's current
status and source diff again, identify its completed landing commit(s), fetch
authoritative main, and record the integrated base and ownership map in §10.
The upstream implementation must be landed and no longer actively editing
our shared surfaces, or the user must explicitly reassign a concrete scope.
Do not infer completion from a green compile or a clean checkout. Reconcile
CQ1/CQ2a against the landed behavior, remove duplicate tasks, and obtain an
adversarial delta review of that integration before CQ2a or other production
work begins. This is dependency serialization, not a feature enable gate.

If the dependency is still active after CQ0, finish the independently owned
prototype, retain its results and report the exact dependency; do not start
parallel versions of upstream fixes just to keep producing code. Starting the
Sol session does not authorize taking over the existing task. Do not send it
messages without direct user authorization to message that task.

## 2. Current code — the remaining seams are real

The following findings were checked in the source, not reproduced on the
user's devices. They are an investigation baseline, not a fleet verdict.

| Surface | Anchor | Consequence |
|---|---|---|
| Server master | [`master_playlist_with_shape`](../../crates/plurxd/src/http/hls/playlist_text.rs) emits one `EXT-X-STREAM-INF` | The JSON ladder does not give the playback engine multiple video variants. |
| Web offer and fallback | [`requestQualityChange` / `fallBackDirectedChange`](../../crates/plurxd/src/web/player/directed-change.js) | A failed offer/alignment goes to a reopen, including while the incumbent is healthy. |
| Web exposure | [`commitPreparedReplacement` / `exposePreparedReplacementAtFrame`](../../crates/plurxd/src/web/player/prepared-replacement.js) | Two independent video/audio clocks; `PREPARED_ALIGN_SLACK_MS=250`; presentation proof then DOM layer/audio ownership swap. |
| Web retirement and measurement | [`prepared-switch-measurement.js`](../../crates/plurxd/src/web/player/prepared-switch-measurement.js) | Delayed teardown already exists; do not propose it as missing. Dropped counters are insufficient for a held or black frame. |
| Apple commit | [`commitPreparedSuccessor`](../../clients/apple/Sources/PlayerController.swift) | Removes the prepared item from its staging player, then calls `replaceCurrentItem` on the visible player. Preparation is not preservation of the display pipeline. |
| Android commit | [`commitPreparedReplacement`](../../clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt) and [`PlayerScreen`](../../clients/android/app/src/main/java/tv/plurx/app/player/PlayerScreen.kt) | Pauses the predecessor and repoints `PlayerView` before the successor can report its first frame on that surface. |
| Wire | [`playback_control.rs`](../../crates/plurxd/src/playback_control.rs) | Strict enum/field validation, retained capabilities, sequence/epoch fencing; adding a field is not universally safe. |
| Producer | [`vodencode.rs`](../../crates/plurxd/src/vodencode.rs), [`vodserve.rs`](../../crates/plurxd/src/vodserve.rs) | Reuse rational frame-grid, immutable artifact publication and existing admission. Do not add another unmanaged FFmpeg launcher. |

Existing wire vocabulary, copied from the source in abridged form:

```rust
enum QualitySelection {
    Auto { height: Option<i64>, candidate_id: Option<CandidateId> },
    Original,
    Manual { height: i64 },
}
// DynamicCapabilities uses deny_unknown_fields.
// ControlAction::Prepare is advertised as "prepare_replacement".
// delivery.preparation is exactly "staging" | "offered" | "none".
```

Do not overload `candidate_id`: it already belongs to negotiated playback
route identity. Do not add a fourth `delivery.preparation` string. A new
rendition transaction must have independently negotiated vocabulary.

## 3. Decisions — continuous media and one decision owner

1. **Use multivariant HLS for compatible changes.** Keep one media element
   or native player item. The server may own several rendition producers,
   but the viewer still owns one playback session and one timeline.
2. **Keep audio continuous.** A video-only quality change references the same
   audio playlist, init and sample sequence. Independently encoding AAC for
   each video rung risks different priming, padding and clocks.
3. **Preserve the existing adaptation policy first.** In the hls.js path,
   Plurx chooses the rung and hls.js schedules the media switch. Do not run
   independent native ABR and Plurx Auto controllers against each other.
   Native engines that cannot expose equivalent control get an explicit
   adapter contract and feasibility result, not a guessed equivalent.
4. **Protect healthy playback from failed optional changes.** Failure is
   `retained_current`, not an automatic reopen. Genuine supply/decode failure
   still follows the existing recovery policy and budgets.
5. **Do not advertise cold work as ready.** Variant availability and selected
   fragment readiness are different facts. A controlled client prepares the
   target range before selecting the variant. An autonomous engine needs a
   proven bounded producer policy; listing all rungs is not that policy.
6. **No unbounded ladder fan-out.** Per playback, at most two active video
   rendition producers and one shared audio producer when needed. Controlled
   clients normally need one video producer outside overlap. An autonomous
   two-rung master instead reserves delivery capacity for both rungs for its
   entire attachment (§5.4); it cannot borrow optional capacity and promise
   arbitrary future selection. Count audio, decoder, GPU and source-reader
   costs explicitly.
7. **Separate requested, scheduled and presented quality.** Neither a menu
   tap nor a fetched segment changes the delivered badge or active producer
   attribution prematurely.

```text
 selection / Auto decision
            │
            ▼
 one quality intent owner ──▶ prepare target film interval
            │                         │
            │ failure                 │ media ready + intent still current
            ▼                         ▼
 retain current playback       schedule compatible video segments
                                      │
                              first target frame presented
                                      │
                              settle + retire old demand

 incompatible presentation ──▶ prepared pipeline replacement
 unhealthy incumbent ────────▶ existing recovery owner and budget
```

## 4. Intent and failure contract — every request settles once

### 4.1 One transaction spans preparation through presentation

Add a shared test fixture for the following state vocabulary, with adapters
in JS, Swift and Kotlin. These are proposed states, not existing wire names:

```text
requested → preparing → ready → scheduled → appended → presented
     └────────────┴────────┴───────┤                │
                    retained_current / superseded │
                                                  └→ observation_unknown
 actual playback failure ────────────────────────────▶ recovery_owned
```

`scheduled` reserves a boundary but has not appended target media.
`appended` is an irreversible local media commitment: the player may display
those bytes even if the viewer changes their mind. Every append records the
rendition, transaction, exact film interval and buffer/attachment identity.
Keep this provenance until the interval is consumed or demonstrably removed
by an independent seek/teardown. Superseding the newest **intent** does not
cancel reality already committed to the playback buffer.

Identity is `(playback_id, generation, control_epoch, intent_revision,
transaction_id)`. Revision increments on each new viewer/Auto command;
transport retries reuse the transaction. Existing request sequencing remains
independent. Capture current source position at use time, never reuse the
tap position as a reopen/seek position.

Keep three facts independently:

- **Preference:** saved Auto / Original / Manual height; remains the viewer's
  choice even if a particular attempt cannot be fulfilled.
- **Pending target:** this transaction's requested rendition and state.
- **Presented:** actual media rendition at the current film time.

Only a transaction with no target bytes appended may settle
`retained_current` or cancel all of its dependencies. After append, a newer
choice stops further old-target requests, but the existing interval remains
scheduled. The new choice starts at the next uncommitted boundary. The UI
may therefore briefly report an earlier scheduled rendition while showing a
newer pending choice. Presentation updates are ordered by film-time interval
and attachment, not simply by the newest intent revision.

A three-rung change can leave bytes from three renditions buffered without
three live producers. Release producer demand for intervals already fully
materialized, retain their artifact/reader pins, and admit at most two live
video producers. If that bound cannot be met, defer the newest request or
retain the currently scheduled media; never drop its pins to admit a third
encoder. Bound queued provenance to the existing forward-buffer byte/time
limits and refuse new scheduling rather than evict unresolved entries.

On `retained_current`, clear pending selection and the wire change trigger
without silently changing the saved preference. Otherwise every reporter
tick restages the same failed choice. A later explicit Retry/new selection
gets a new revision. Auto clears its switching latch and resumes the existing
cooldown/evidence policy; it cannot retry the same failed target every tick.

### 4.2 Failure routing is decided from current evidence

| Event | Healthy incumbent | Unhealthy incumbent |
|---|---|---|
| No offer, admission refusal, target timeout | Cancel target; retain current; manual choice receives a small nonblocking explanation and Retry. | Hand control to existing recovery policy once; use its cause, rung floor and reopen budget. |
| Target corrupt, incompatible or cannot align | Retain current; mark this attempt failed; never invent a capability opt-out. | Same recovery owner; no second fallback owner. |
| Target frame fails after visual exposure | Roll back only if the predecessor is still viable and aligned; otherwise recovery owns it. | Recovery owns it. Do not send `presented` for a black successor. |
| New choice | Supersede unappended work only; preserve committed intervals and schedule the latest choice after the append frontier. | The recovery owner receives the latest preference. |
| Seek, stop, navigation, end of title | The independent transport action owns buffer removal/attachment teardown and can release discarded intervals after it completes. No abandoned quality fallback. | The newer command owns the result. |
| Pause / resume / rate / mute / background | Preserve current transport intent; invalidate stale timing decisions. A paused switch may buffer, but cannot claim a newly presented moving frame. | Preserve existing lifecycle and recovery behavior. |

Use existing playback-surface and supply/decode evidence; **quality-target
failure is never evidence that the incumbent failed**. Health changes while
waiting are handled at that moment. Unknown health does not authorize an
optional destructive reopen. Expose a deliberate "Apply with restart" action
for a manual request that cannot transition continuously; show its cost and
sample the then-current playhead. Do not silently repurpose Retry as restart.

The present 12,000 ms offer budget is retained for optional preparation.
Before append, a 30,000 ms active-time control budget bounds scheduling and
revalidation. Missing that budget safely retains the already scheduled
playback and cancels only the unappended target. Before appending, compute
and record the expected presentation time from boundary PTS, current PTS
and playback rate. Healthy prebuffer may make that time more than 30 seconds
from the tap; report the actual expected delay rather than promising a false
30-second presentation bound or flushing playable media.

After append, the observation deadline is expected boundary presentation
plus 2,000 ms of active wall time, recalculated on rate changes. Missing it
means `observation_unknown` or genuine recovery, never `retained_current`.
Continue observing committed provenance without restaging the request; a
late frame can still resolve its presentation receipt. Pause suspends this
observation clock. Producer leases remain finite: paused playback renews
bounded artifact retention through the parent lifecycle and does not keep
encoding indefinitely. End-of-title before any append settles
`retained_current/no_remaining_boundary`; if bytes are already appended,
end-of-title records whether their interval was consumed and closes it.

### 4.3 Cancellation must work before an offer exists

The old reopen incidentally superseded the predecessor and canceled its
speculative producer. Retaining the incumbent removes that cancellation edge.
Therefore CQ2a supplies an explicit cancel-by-intent operation, negotiated
with the owner, before CQ1 consumes it. It covers planning, reservation,
queued admission, priming, offered and scheduled-but-unappended work.
Cancellation is idempotent and cannot cancel a newer revision or release
committed media dependencies. For an appended transaction it cancels only
future unappended work and returns the committed intervals it retained.
An old owner must not resurrect work after an epoch change.

For old servers without this operation, restore the accepted control
selection to the incumbent and stop repeating the failed ask; use an action
abort when an offer exists. Do not claim one legacy deadline covers all
work: the durable 330-second deadline starts during staging, while detached
planning precedes it. Legacy cleanup retains its existing behavior. Test a
late planning completion after incumbent selection has been restored; record
any lingering work honestly. Immediate cancel-before-offer requires the
negotiated CQ2a owner implementation.

## 5. Media contract — one presentation, aligned renditions

### 5.1 Compatibility is more than matching file and height

The server resolves a presentation family from actual output facts:
source revision · video codec/sample-entry family · dynamic range and color
metadata · bit depth · rational frame grid · timeline/edit origin · audio
track/codec/layout/sample rate/delay · subtitle mode and burn identity ·
encryption identity, if any. Width, height and video bitrate vary inside the
family. Encoder-specific parameter sets may vary where the player supports
reconfiguration; they are not assumed byte-identical.

M3 starts with H.264 SDR video and a shared AAC audio track. Silent media is
a separate tested case. HEVC, HDR, VFR normalization and source-copy join are
separate compatibility rows; an unverified join is not silently classified
as compatible based on extensions or MIME type. Keep original source quality
and existing audio capabilities on presentations outside the initial family.

### 5.2 Exact encoded-media invariants

- Use the existing rational frame grid and segment planner. Never hardcode
  a remembered two- or four-second segment length.
- A rendition's segment N covers the same source-time interval as segment N
  in every compatible rendition. Validate decoded PTS as well as manifest
  durations; `start_number` alone proves nothing.
- Every advertised switching boundary starts with independently decodable
  video. Verify closed-GOP/random-access behavior for each encoder; inspect
  SPS/PPS or equivalent sample entries, DTS/PTS, B-frame offsets, sample
  durations and first/last frame identities across the join.
- Keep immutable, rendition-specific init URLs. Resolution-dependent init
  bytes must never overwrite an earlier init at the same URL.
- Preserve HLS media sequence, discontinuity sequence, film-time origin and
  VOD duration across renditions. A discontinuity is not an excuse to reset
  timestamps during an otherwise compatible quality change.
- The shared audio playlist publishes each sample once on its own exact
  sample clock. AAC priming, encoder delay, padding and final trimming must
  remain consistent; the video switch cannot restart the audio encoder.
- Preserve subtitle timing, A/V offset, chapters, playback rate and seek
  coordinates. Burn changes leave this family and use replacement.

Encode deterministic fixtures with numbered moving frames and a continuous
audio reference. Decode joins at every supported boundary, including a cold
start in the middle, non-zero source timestamps, 24000/1001 fps, B-frames,
the final short segment and a seek followed immediately by a quality choice.

### 5.3 Parent session, child renditions and route identity

Extend the existing session/producer ownership model rather than turning
every rung into another public playback session. One parent keeps the
viewer lease, watch progress, resume state, authorization and control epoch.
Children own immutable artifact/recipe identity, producer lease and demand.
Reuse the current Store and actor conventions; durable publication requires
epoch fencing, whereas the loaded client buffer is not durable state.

Proposed negotiated route shape (new routes, not claims about existing API):

```text
/api/v1/hls/{parent}/master.m3u8
/api/v1/hls/{parent}/video/{rendition}/index.m3u8
/api/v1/hls/{parent}/video/{rendition}/init/{artifact}.mp4
/api/v1/hls/{parent}/video/{rendition}/segment/{number}.m4s
/api/v1/hls/{parent}/audio/{audio_rendition}/index.m3u8
```

`rendition` is an opaque server-issued identifier bound to the family and
recipe, not a client-supplied arbitrary height/path. Child routes inherit
parent authorization; possessing a cache key grants no read access. Range
requests, relay, cancellation, cache hits and HEAD follow existing media
authorization. Never put a bearer, source path or full credential URL in
logs or retained evidence. Old single-rendition routes remain valid.

One control reporter renews parent playback; child media requests renew only
the demand they actually create. Browser prefetch/download is not proof of
presentation. Child cancellation never retires the parent or another
viewer's shared artifact. Retention pins cover the incumbent's playable
interval and every committed target interval until it is consumed or removed
by a completed transport action. Cancellation releases only uncommitted
ranges; presentation of the first target frame alone does not unpin the
rest of its buffered interval.

### 5.4 JIT preparation has bounded ownership and honest availability

For controlled switches, the client reports its **append frontier**, the end
of video already committed to the playback buffer, separately from playhead
and buffered runway. The server primes the target from the next valid
boundary at or beyond that frontier, through at least two complete segments.
The reported Prepare frontier is the incumbent's reserved frontier: before
sending Prepare the client reserves the incumbent through the later of its
append frontier and the playhead plus one preparation budget (the 12,000 ms
request bound), so the incumbent keeps loading while the Prepare is pending
and the splice lands at that frontier. The client rechecks coverage if loading advanced while priming. If the
boundary is now stale, move preparation forward within the original budget;
do not seek backward, erase healthy buffer or keep chasing without a bound.

The manifest enumerates a stable compatible family for controlled clients.
Only the client-selected, prepared rendition may drive a controlled load;
disable the competing hls.js ABR selector. Every enumerated URI still needs
a real bounded media-serving path for initial selection, retries and seeks.
No empty/fake playlist, permanent 404, or unbounded HTTP wait for cold media.

Autonomous engines may fetch any advertised variant and need a distinct
policy. M0 must demonstrate what native Safari/AVPlayer actually requests,
including initial selection, seeks, upgrade, downgrade and resource denial.
Dynamic master refresh cannot be assumed; do not depend on removing an
unready variant from a master the player already cached. Start autonomous
experiments with two real renditions and warm media around current demand.
An autonomous stable master must retain admission entitlement and renewable
demand coverage for **both** advertised rungs for the entire attachment,
including seeks and later reselection. Workers may idle behind sufficient
runway, but capacity cannot be released as speculative work five seconds
after the first switch. Account for both video entitlements and shared audio
before attaching this master. These are foreground delivery commitments;
new foreground demand cannot silently preempt the inactive advertised rung.
This can reduce concurrent viewers and must be measured and documented.

If this capacity cannot be admitted up front, choose the existing prepared
presentation before attachment and report the reason. If infrastructure
failure breaks an admitted entitlement later, route it as playback recovery,
not a claimed harmless optional refusal. CQ0 tests pressure **after** the
first switch, then reselection and a seek into a cold interval. A cached
master remains a delivery obligation. Runtime delivery inability is distinct
from advisory qualification status and never changes the saved setting.

Per-parent producer bounds:

| Resource | Limit / settlement |
|---|---|
| Controlled active video work | At most two producers; third choices cancel unappended work or wait. Materialized committed intervals can outlive their producer. |
| Autonomous video work | Admission for both advertised rungs lasts until presentation teardown; at most two producers, with normal demand pacing. |
| Shared audio work | At most one audio producer for the selected audio identity; count its CPU/source-reader admission separately. |
| Optional preparation | 12,000 ms from intent to media ready; cancel rather than extend on retries. |
| Controlled old video after switch | Release producer demand once all promised intervals are materialized and in-flight reads settle; at most 5,000 ms cleanup grace after that point. Preserve committed interval/shared-reader pins independently. |
| Autonomous old video after switch | Do not apply the five-second release rule: it remains advertised and its admission/demand coverage lasts for the attachment. |
| Lost client / lost acknowledgement | Parent/child lease expiry bounds work; no permanent warm ladder. |
| Foreground contention | Controlled unappended preparation is preemptible before incumbent/audio; appended obligations survive. Autonomous advertised rungs are reserved foreground commitments. No contention result changes the saved switch. |

Readiness checks media bytes and sustainable supply for the requested
interval, not just reservation of a GPU slot. In failure tests verify that
the second encode does not starve the first, even with a shared source reader
or a software decoder bottleneck. Do not pre-encode the whole library.

## 6. Wire and settlement — extending strict readers safely

### 6.1 Negotiate before sending new fields

After §1.2's dependency boundary, CQ2a reconciles the landed display-aware
Auto parser/advertisement/cancellation infrastructure and adds only missing
cancel-by-intent semantics. Reuse its negotiation entry point and deploy
floor rather than adding a parallel mechanism. CQ1 consumes that contract;
CQ2 later adds continuous-media transaction support. Cancellation support must be available
for ordinary prepared replacements outside compatible rendition families.

`ControlBootstrap`, `ControlRequestV1`, `ControlResponseV1` and
`DynamicCapabilities` are strict readers. Do not send an additive field to an
old one and assume it ignores it. The preferred discovery surface is the upstream negotiated owner/start
advertisement. If it cannot safely express independent cancellation support,
CQ2a proposes a versioned authenticated feature-discovery route in its delta
review; an old server's 404 means unsupported. Either mechanism must resolve
the active owner and return the intersection of ingress and owner support,
bound to playback/generation/control epoch. It advertises
`quality_cancel_v1` separately from `continuous_quality_v1`. Freeze the exact
reused/extended route and schema in CQ2a and document implemented changes in
the API reference.

Only a client with discovery support sends the negotiated opt-in header on
bootstrap/control requests, e.g. `Plurx-Control-Extensions: quality_cancel_v1`.
Only mutually opted-in responses include the new bootstrap/envelope fields;
old clients receive byte-compatible existing shapes. Relay must preserve the
opt-in and verify the owner's support. A control epoch/owner change
invalidates cached support before any further extended request; rediscover
against the new owner. Unsupported ingress or owner produces a safe legacy
response, never forwarding an unknown field into a strict old parser.

CQ2a tests old/new client × old/new ingress × old/new owner, direct and
relayed routes, feature-discovery failure, epoch change between discovery
and use, and replay. The extension is rejected as unsupported before legacy
parsing if support races away. Unsupported never damages the parent stream.

Proposed bootstrap and control payloads; M2 freezes their exact schema in
cross-language fixtures before implementing producers:

```json
{
  "continuous_quality": {
    "version": 1,
    "mode": "client_selected",
    "family_id": "opaque-family",
    "renditions": [{"id": "opaque-rung", "height": 720}]
  }
}
```

```json
{
  "quality_transition": {
    "version": 1,
    "transaction_id": "opaque-transaction",
    "intent_revision": 7,
    "operation": "prepare",
    "target_rendition_id": "opaque-rung",
    "append_frontier_ms": 142000
  }
}
```

`operation` is `prepare | cancel_unappended | scheduled | appended |
presented | recovery_owned`. Existing playback/generation/epoch/sequence
fields fence the envelope. `scheduled` reserves the selected boundary and
range before append; `appended` reports the actual committed film interval,
rendition and attachment identity after append completes; `presented` adds
first presented film PTS and observation time. Reserving pins before append
prevents an acknowledgement race from deleting newly buffered media.
Unknown version/operation is rejected for that operation without damaging
the parent. Size and integer bounds follow existing validation style.

| State | Authority and response on retry |
|---|---|
| `requested` | Client-local until the owner accepts `prepare`. |
| `preparing`, `ready` | Owner response with identity, reason and verified ready interval. Replayed requests do not allocate again. |
| `scheduled` | Client proposes, owner acknowledges range/pin reservation before append. No claim that pixels changed. |
| `appended` | Client media fact; owner acknowledges receipt and preserves committed dependencies. Lost acknowledgement retries the same fact. |
| `presented` | Client observation; owner stores an idempotent receipt. Replay returns `presented` and its original identity, never a new preparation. |
| `retained_current`, `superseded` | Owner-acknowledged terminal cancellation only when no target interval was appended. A superseded intent with committed intervals returns `appended` plus `intent_superseded=true`. |
| `observation_unknown` | Client-local measurement result after append; owner retains `appended` until presentation, transport disposal or session closure settles it. |
| `recovery_owned` | Recovery coordinator takes transport authority; owner acknowledges and releases only dependencies the recovery actually discards. |

This is a new negotiated object, not `delivery.preparation` and not an
unadvertised `ControlAction`. CQ2a uses a smaller independently negotiated
cancel envelope keyed by the accepted quality-intent revision; it need not
implement rendition media. The server must not independently stage a
`prepare_replacement` for a selection already owned by a rendition transaction.
Keep bounded durable receipts using the existing control replay horizon;
never evict an unresolved appended interval to make room. Backpressure new
scheduling if needed. CQ2 freezes count/byte/retention bounds with tests.

Required race fixture: append completes while cancellation is in flight and
the `appended` acknowledgement is lost. The client cancellation carries its
latest committed-interval facts even if the owner last acknowledged only
`scheduled`. The owner conservatively retains the reserved interval until
append absence or transport disposal is established; a cancel response may
not release it based solely on its older acknowledged state. Retry/owner
failover must preserve the same dependency and never allocate again.

### 6.2 Commit is presentation, not a manifest request

Server state distinguishes target demand, scheduled future demand, and
presented rendition. Keep producing enough incumbent media until the target
range is deliverable and the client has scheduled it. Do not wait forever for
presentation before permitting more target segments; that would deadlock
consumption. Do not release incumbent pins just because target downloads
started. Retried settlements are idempotent. An earlier appended interval
may truthfully present after a newer intent arrives: record that media fact
without changing the newer desired choice or starting old work again. Closing playback after scheduling still releases all owned
children even if no frame was presented.

`effective_selection` must remain truthful to its documented meaning; add
explicit target and client-observed presentation fields instead of making
one existing height alternately mean requested, encoded and displayed. A
native player with no precise presentation callback reports unknown until
its supported observation establishes the fact; bytes served alone cannot
claim the screen changed.

Owner failover fences new work with the new epoch while already authorized
immutable reads and playable client buffer remain useful. Rebuild missing
child demand from durable parent/recipe state and fresh requests. A replayed
old owner's completion must not publish a new rendition or release current
pins. Test both Store backends and the actual relay path.

## 7. Client implementation — web first, platform facts preserved

### 7.1 Existing web handoff

Replace the fixed 250 ms acceptance tolerance with a frame-duration-derived
criterion. Compare presented media PTS, mapped to film time, and expected
display time where available. Account for playback rate; nearest acceptable
successor frame is at most one source-frame interval away. Merely lowering
the constant can increase fallback failures, so keep the retain-current
policy and use a bounded future rendezvous if chasing seeks cannot align.

Keep both composited pictures at final geometry, prove advancing target
frames, then expose at the presentation boundary. Respect browsers that
throttle an occluded element. No second `play()` unless that engine requires
it; preserve mute/rate/volume and handle rejected unmute/play promises.
Retain the existing deferred predecessor retirement and revalidate rollback
against the latest viewer intent. A dual-element audio swap is measured as
a separate seam; do not introduce a permanent Web Audio graph merely to
obtain a green diagnostic.

### 7.2 hls.js continuous path

The inspected vendored version is **1.6.16**. Work against that version;
upgrading it is not a prerequisite or a hidden part of this project.
[Its quality API](https://github.com/video-dev/hls.js/blob/v1.6.16/docs/API.md#quality-switch-control-api)
distinguishes immediate buffer-flushing switches from selection of future
loads. Use the future-load mechanism after preparation; verify its actual
buffer and event behavior in the vendored implementation.

Keep the same `<video>`, Hls instance, MediaSource and audio SourceBuffer
through an eligible switch. Do not call `play()`, `loadSource`, `detachMedia`,
`currentLevel`'s immediate setter, `currentTime=…`, or destroy the instance
as the normal quality-change action. Adapt the existing Auto decision into
an explicit scheduled level; one decision owner governs manual and Auto.

M0 must establish a loader/scheduler seam that pauses **future incumbent
video requests** at the selected boundary without pausing audio or playback.
No global `stopLoad()` to manufacture that boundary. If hls.js cannot hold
that frontier through public APIs, implement and test the narrowest loader
adapter against 1.6.16; do not build a second demuxer or patch minified code.
Cancellation resumes incumbent requests before its playable runway is spent.

Observe actual active fragments together with frame callbacks. A level
selection or `FRAG_LOADED` alone is not presentation. Update subtitle, stats,
watch progress and recovery consumers so they keep the parent identity and
read the presented rendition separately. Preserve existing native Safari
selection rather than forcing it onto MSE without device evidence.

### 7.3 Native Safari and Apple

AVPlayer's bitrate/resolution preferences must not be treated as an exact
manual-rung contract. Inspect the supported OS APIs and prove behavior with
the M0 fixture. Do not relabel an exact manual choice as a ceiling without a
documented product decision. Native Safari exposes different control than
hls.js and needs its own adapter result.

For a supported continuous mode, retain the AVPlayer/AVPlayerItem and layer;
use the compatible multivariant presentation with one quality-policy owner.
For manual modes that cannot select an exact variant in place, keep the
prepared path and build a two-player/two-layer handoff: the target must
render on its own layer before taking the picture. Do not transfer its item
into the incumbent player. Integrate observers, audio session, remote
commands, PiP/AirPlay, subtitle overlays and view identity with player
ownership; make the old player recoverable until commit.

Use a frame-boundary cut for aligned pictures; a crossfade may hide black
but can show two different film instants. Any audio overlap must be aligned,
bounded and measured for both silence and double sound. Devices unable to
run both decoders retain current playback or offer explicit restart, rather
than becoming black during an optimistic attempt.

### 7.4 Android

For compatible media, keep the ExoPlayer, MediaItem, MediaSession and attached
surface. Select the prepared track through Media3 track-selection APIs;
verify decoder adaptive support on the actual device and ensure another
selector is not simultaneously undoing the choice.
[Media3 track selection](https://developer.android.com/media/media3/exoplayer/track-selection)
supports constraints and exact track overrides; track identity must be
re-resolved when groups change.

For replacement, keep a target surface attached while preparing if the
platform supports it. Do not park the visible predecessor before target
presentation evidence. Treat SurfaceView and TextureView compositor behavior
separately; changing every device to TextureView carries power/HDR costs and
is not an unmeasured shortcut. Transfer media-session and listener ownership
at the real commit, with pause/background/close races tested.

## 8. Settings, telemetry and acceptance — prove what the viewer sees

### 8.1 Settings lifecycle

Use an explicit `continuous_quality_switching` setting in Settings →
Developer while the feature is unfinished, default off for the new path.
Keep the existing prepared-handoff setting and saved values intact. Readiness
describes missing platform evidence, media-family support and resource cost;
it never disables a switch, rejects Save, or overrides a saved opt-in.
Runtime media incompatibility/admission refusal is an attempt result, not a
silent configuration change. Graduate the control when the work is complete,
following [the Developer lifecycle](../features/SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md#developer-lifecycle--every-card-graduates).

### 8.2 Every switch produces one redacted record

Capture transaction and build identity, platform/OS/device/browser, family,
requested/presented rendition, manual/Auto/recovery cause, mechanism,
preparation and scheduling times, boundary PTS, first presented target PTS,
retained/fallback reason, cancellation/cleanup outcome and measurement coverage.
Also capture parent/child producer counts, queue wait, encode speed, buffer
runway and source-reader pressure before/during/after the switch.

Use four clocks explicitly: source media PTS, player-local media time,
client monotonic observation time and server monotonic elapsed time. Never
subtract unrelated host clocks to report a latency. Persist correlation IDs,
not full credential URLs. Metrics use bounded reason/platform labels; IDs go
in redacted event records, not metric label cardinality.

### 8.3 Acceptance is a per-switch result, not an average

Proposed product targets, to be measured rather than asserted as current:

| Measurement | Acceptance for healthy compatible switches |
|---|---|
| Playback surface | Zero black/empty frames, zero preparing overlays. |
| Video continuity | No backward step or skipped source frames at the join; no switch-induced excess frame gap greater than one nominal display interval over the pre-switch cadence. |
| Audio continuity | No introduced silence or overlap longer than 20 ms; no click/pop or audible seam in the captured reference. |
| Player identity | Same element/item and attachment for continuous switches; zero reopen/seek/reset calls. |
| Presentation result | Requested exact manual rung is observed, or a truthful retained/unsupported result; never a false success. |
| Lifetime | One terminal outcome; no leaked producer, child lease, media observer or pending callback. |
| Latency | Report tap → ready → scheduled boundary → presented, including buffer delay; 12 s optional preparation and §4 presentation bound are enforced. |

A retained-current outcome is a safe failure, **not a successful continuous
switch**. The success series requires 20 consecutive completed transitions
per platform and tested family, alternating up/down and including at least
five Auto changes where Auto exists. Record safe refusals separately and
do not silently retry until twenty successes are collected. A failure ends
that series; fix and run a new fully identified series.

Synthetic media has burned-in frame numbers, moving nonblack patterns and
continuous known audio, allowing independent capture to detect freeze,
black, repeats, skips, silence and duplicate audio. Capture at sufficient
cadence and calibrate the capture itself with a no-switch baseline; record
capture drops. Browser frame callbacks and dropped-frame counters are useful
diagnostics, but cannot alone prove pixels reached the display. Access-log
stall counters cannot prove sample-level audio continuity. Use test-only
audio capture or external loopback/HDMI capture rather than rewiring normal
production audio solely for measurement. Missing capture is `not measured`.

Required matrix: Chrome and Firefox desktop; Safari macOS native HLS; Safari
iOS; iOS app; tvOS physical device; Android phone and TV. Test normal and
fullscreen, muted/unmuted, subtitles, 0.5×/1×/2× rate, long prebuffer, rapid
choices, pause/resume, seek collision, background/foreground and end-of-title.
Measure decoder-limited and network-cliff cases separately from healthy
quality changes. Add one real high-bitrate title and one low-end device to
avoid qualifying only the synthetic fixture on the fastest machine.

## 9. Milestones — reviewable tasks on one effort branch

File ownership below is an execution map, **not** a disjoint-file exception.
Tasks overlap and must branch from the latest effort, merge serially into
it, and reverify after integration. No task goes directly to main.

| Task | Owned surfaces | Deliverable and acceptance |
|---|---|---|
| CQ0 — baseline and feasibility | Playback lab, fixtures, this document/evidence; temporary isolated prototypes | Capture current web failures and distinguish prepared/fallback. Prove 1.6.16 same-element two-rung switch with shared audio, bounded append-frontier control, real Safari behavior and native selection semantics. Record encoded joins and denied-admission behavior. This is a runnable prototype, not a literature review. |
| CQ2a — reconcile cancellation negotiation | Landed upstream strict parsers/owner advertisement, relay and readers | After §1.2, reuse the existing negotiation stack; add only missing independent cancel-before-offer semantics. Prove the mixed-version/owner-change matrix. |
| CQ1 — verify upstream safety and fill manual gaps | Landed prepared coordinators and their existing fixtures | Consume upstream voluntary-upgrade retention/admission fixes. Implement only missing manual-change behavior and continuous-media integration; verify recovery owns failure once and cancellation cannot restage/leak. Do not duplicate upstream reducers or tests. |
| CQ2 — protocol and ownership | Playback control, session bootstrap/relay, media-session ownership, client parsers | Versioned opt-in, parent/child identity, transitions and mixed-version fixtures. Prove unsupported peers receive no new strict fields and old epochs cannot settle new work. Freeze schema before CQ4. |
| CQ3 — compatible media and shared audio | VOD encode/serve, recipe/cache identity, playlist construction, FFmpeg fixture tests | Two real H.264 SDR rungs, shared audio, immutable init maps and rational-grid joins. Verify decoded boundary media, seek/tail/VFR cases and no cache collisions. |
| CQ4 — bounded JIT rendition serving | HLS routes, VOD demand, admission, Store/relay, cancellation | Prime at append frontier; one incumbent plus one target, shared audio accounted; denial retains current. Test rapid selection, disconnect, late producer completion, node loss and source-reader contention. |
| CQ5 — web continuous switching | Web player/session/menus/Auto, served-asset registration if needed, browser harness | Same element/Hls/MediaSource/audio buffer; future-load selection; no competing ABR; request versus presented UI. Complete 20-switch Chrome/Firefox series and keep separate Safari result. |
| CQ6 — prepared presentation repair | Web prepared exposure, Swift player/layer ownership, Kotlin player/surface ownership | Frame-derived alignment and target presentation before exposure; safe rollback, audio measurement and lifecycle tests. No change claimed complete using only mocked callbacks. |
| CQ7 — native continuous adapters | Apple and Android quality/session/control adapters, native tests and settings | Adopt continuous mode only with actual runtime/API support; exact manual semantics preserved. Complete native Safari, iOS/tvOS and Android evidence; unresolved API limitations remain explicit incomplete rows. |
| CQ8 — qualification and graduation | Docs/reference updates, settings graduation, validation scope, final evidence | Freeze task merges, integrate current main, run exact-tree Main promotion gate and retain qualification receipt plus all required device evidence. Only then promote and claim complete. |

Execution order is CQ0 → CQ2a → CQ1 → CQ2 → CQ3 → CQ4 → CQ5 → CQ6 →
CQ7 → CQ8, with §1.2's upstream landing/reconciliation boundary between CQ0
and CQ2a. CQ0 may discover an API constraint that changes CQ2–CQ7. Resolve that by
amending this document and obtaining an adversarial delta review before
implementing the affected design. Continue independently owned CQ0 measurement work; CQ1 production edits
remain behind §1.2's dependency boundary. Do not turn an unsupported native mode into a claimed completed task.
There is no permission checkpoint for routine implementation decisions.

### 9.1 Concrete source entry points

Server: [`http/hls`](../../crates/plurxd/src/http/hls.rs) and its
[`preparation`](../../crates/plurxd/src/http/hls/preparation.rs),
[`control`](../../crates/plurxd/src/http/hls/control.rs),
[`playlist`](../../crates/plurxd/src/http/hls/playlist.rs),
[`playlist text`](../../crates/plurxd/src/http/hls/playlist_text.rs),
[`relay`](../../crates/plurxd/src/http/hls/relay.rs) modules;
[`media sessions`](../../crates/plurxd/src/media_sessions.rs),
[`transcode ladder`](../../crates/plurxd/src/transcode/ladder.rs),
[`VOD serving`](../../crates/plurxd/src/vodserve.rs),
[`VOD encoding`](../../crates/plurxd/src/vodencode.rs), and
[`core transcode`](../../crates/plurx-core/src/transcode/mod.rs).

Clients: use the anchors in §2 and
[`menus.js`](../../crates/plurxd/src/web/player/menus.js),
[`session.js`](../../crates/plurxd/src/web/player/session.js),
[`player.js`](../../crates/plurxd/src/web/player/player.js),
[`PreparedReplacement.swift`](../../clients/apple/Sources/PreparedReplacement.swift),
[`PlayerView.swift`](../../clients/apple/Sources/PlayerView.swift),
[`PreparedReplacement.kt`](../../clients/android/app/src/main/java/tv/plurx/app/player/PreparedReplacement.kt).
New web scripts require file, `WEB_ASSETS`, shell tag and layout-table row in
one commit, in plain shared scope; no imports/exports.

Test anchors: [`web-control.test.js`](../../tests/playback/web-control.test.js),
[`preparation-measurement.test.js`](../../tests/playback/preparation-measurement.test.js),
[`web-policy.test.js`](../../tests/playback/web-policy.test.js),
[`playback-lab`](../../scripts/playback-lab),
[`PreparedReplacementTests.swift`](../../clients/apple/Tests/PreparedReplacementTests.swift),
[`PreparedReplacementTest.kt`](../../clients/android/app/src/test/java/tv/plurx/app/player/PreparedReplacementTest.kt),
HLS module tests and VOD encode tests. Extend behavior seams; do not add
string-presence tests as proof of media continuity.

### 9.2 Compiler and merge workflow

Before editing Rust, verify `rustc --version` is **1.97.1** and establish a
working loop. If unavailable locally, follow the
[source-only compile loop](../ci/AGENT-COMPILE-LOOP.md): archive committed
source, transfer neither `.git` nor credentials, keep `target/` warm, and
verify the exact integrated branch again before pushing.

Existing commands, selected according to changed surfaces:

```bash
rustc --version                                  # Verify the repository pin.
cargo fmt --all --check                           # Check formatting.
cargo check --workspace --locked --all-targets    # Compile affected integration.
cargo clippy --workspace --locked --all-targets -- -D warnings
node --test tests/playback/web-control.test.js \
  tests/playback/preparation-measurement.test.js \
  tests/playback/web-policy.test.js                # Current focused web seams.
python3 -m unittest tests.operations.test_docs_index
make web-check                                   # Served syntax/contracts.
make unit-core                                   # Includes hiqlite-store.
make apple-build                                 # iOS and tvOS compilation.
make android                                     # Android debug compilation.
```

The existing playback lab already has a `quality-cycle` case in
[`cases.json`](../../tests/playback/cases.json), plus 100 ms p95 / 250 ms max
video-gap checks and an explicit missing-audio warning. After §1.2's boundary,
extend that harness; do not create a parallel success oracle. Immediate CQ0
writes only the new investigative files allowed by §1.2, and does not edit
that harness or its existing cases. Its current Original↔720p case
crosses delivery families and cannot stand in for compatible 720p↔1080p
switches. Retain that distinction in case names and evidence.

```bash
scripts/playback-lab doctor --browser chrome
scripts/playback-lab plan --suite full --case quality-cycle
# After upstream integration, port CQ0 probes into compatible-rung cases.
```

Add exact focused regression commands per task; broad compilation is not a
regression. Core storage tests must use `make unit-core` or
`--features hiqlite-store`. Run the relevant native unit tests and physical
tests in addition to compilation. The new browser scenario and fixture
commands are deliverables of CQ0 and must be written into §10 once real;
do not invent passing invocations now.

Install the tracked hook with `make hooks` in a normal checkout. In a linked
worktree, `.git` is a file: install the same `scripts/pre-commit` at the path
returned by `git rev-parse --git-path hooks/pre-commit` if not already present;
do not bypass it or change its checks. Commit normally, and use `fix(`
or `perf(` for every user-observable behavior change. Every task PR names
one actual test per `Regression-Test: <path>::<test name>` line and records
its local command. Preserve those lines in the landing commit, including
`MergeMessageField` for Forgejo API merges. Attach every created PR to the
building session. `Effort development gate` blocks task integration;
`Main promotion gate` plus the exact-candidate receipt blocks promotion.
Requalify if main or the effort moves. Do not use CI as a compiler.

## 10. Evidence ledger — empty rows are unfinished work

The implementation session maintains this ledger and stores redacted machine
receipts in the existing evidence area. Every new prose document needs an
index row in the same commit. Update the earlier continuity plan/results and
adaptive-quality Phase 3 to point here as their successor, without rewriting
historical measured outcomes as current evidence.

| Milestone | Commit/tree | Focused command / device run | Result |
|---|---|---|---|
| Upstream ownership | PR #669, main `91917940e`; integrated tree `7c2a950ef` | Forgejo merged receipt and upstream completed status, 2026-10-01; pinned `cargo check --workspace --locked --all-targets` | Dependency released; integrated source compiles |
| CQ0 | `codex/continuous-quality-cq0`, planning base `ea5f76d34`; source hashes retained per run | New isolated lab; commands and limitations below | Runnable Chrome mechanics probe; native Safari and output captures incomplete |
| CQ2a | Integrated upstream route-v1 floor; independent cancellation envelope being built | Pinned workspace/all-target compile; negotiation and exact-cancel regressions authored, not run | Separate bounded public/peer route, exact accepted intent fences and durable cleanup receipts implemented; rapid/pause/seek, disposal, mixed-owner routing and old-server explicit fallback qualified; broader matrix remains |
| CQ1 | Integrated upstream retention/admission | Pending-planning cancellation regression authored; not run | Upstream safety reused; manual retention, normal-pool target-load Retry and older-server Apply with restart qualified; broader matrix remains |
| CQ2 | Strict transaction ledger, owner-fenced storage and serving integration implemented | Pinned workspace/all-target compile; lost append, replay, takeover, pin-pressure and cross-language fixture regressions authored, unrun | Dependency reservations, physical pins and web adapter implemented; pressure/takeover qualification remains |
| CQ3 | Verified two-rung AVC/shared-AAC family implemented | Actual isolated Linux init verification and production probes | BT.709 proof passes; continuity qualification remains |
| CQ4 | Controlled cold admission and demand retirement implemented | Pinned all-target compilation; regressions authored | Measured cleanup and pressure qualification remain |
| CQ5 | Production hls.js enrollment, reserved loader and observers implemented | Exact-source Chrome probes; first frame and first rung observed | Full Chrome fifteen-manual/five-Auto campaign passes on recorded source; Firefox full campaign remains failed and independent optical qualification is ongoing |
| CQ6 | Warm prepared surfaces and original overlap clocks implemented | iOS/tvOS and Android source compilation | Unit execution deferred; physical qualification remains |
| CQ7 | Public API and SDK constraints audited; prepared path retained | Official variant/track API documentation; device inventory | Android continuous adapter implemented and sources compile; Apple policy ownership and physical device evidence remain unfinished |
| CQ8 | — | — | Not run |

### 10.1 CQ0 isolated experiment — mechanics evidence, capture incomplete

The new [probe](../../scripts/continuous-quality-lab.mjs) and its
[receipt checks](../../tests/playback/continuous-quality/receipt.test.mjs)
write only this independent clone's `target/continuous-quality/`. They
serve the vendored hls.js **1.6.16** read-only, with one HTML media element,
one Hls attachment, two H.264 SDR fMP4 video rungs and one separately encoded
shared AAC audio playlist. The generated fixture has moving patterns and a
numbered frame lane, 24000/1001 fps, closed 48-frame GOPs, B-frames and a
short final segment. These fixed synthetic settings are investigative;
production must reuse the repository's actual segment planner.

```bash
node scripts/continuous-quality-lab.mjs fixture
node scripts/continuous-quality-lab.mjs verify-media
node scripts/continuous-quality-lab.mjs verify-joins
node scripts/continuous-quality-lab.mjs run chrome \
  baseline switch cancel-before-append cancel-after-append denied long-buffer
# Run receipt/unit checks at the user-directed final test stage:
CQ_RECEIPTS=target/continuous-quality \
  node --test tests/playback/continuous-quality/receipt.test.mjs
node scripts/continuous-quality-lab.mjs run chrome audio-baseline audio-switch
node scripts/continuous-quality-lab.mjs run safari native-autonomous
# Manual local reproduction, including a native Safari attempt:
node scripts/continuous-quality-lab.mjs serve
# Open the printed localhost URL with ?native=1, then click Start fixture.
```

The final numbered fixture SHA-256 is
`44ac3add25f0322c7f5f5f5f5a207d862c369a323e01159562f35c1baec86231`;
FFmpeg is 9.0.1 on this host. Each browser receipt pins its user agent,
fixture hash, Git planning anchor and probe source hash. The planning anchor
excludes the then-uncommitted prototype; `source-evidence.json` separately
pins the runner, page, probe, checks and read-only hls.js by content hash
and identifies the staged candidate tree. The normal commit supplies source identity after the catalog registration. Raw JSON, request
logs, append range changes, canvas diagnostics and browser screenshots
remain under the private generated target directory; no fleet credentials
or media source paths are needed. These are **not** promotion receipts.

**Observed constraints:**

- In 1.6.16, `nextLoadLevel` alone does not override a locked manual level.
  The initial experiment requested 1080p but kept loading 720p. Those trials
  are retained in `target/continuous-quality/initial-nextLoadLevel/`, but
  lack a complete source identity and are historical diagnostics only. The
  final runnable cases exercise `loadLevel`; the setter distinction is also
  visible in the read-only vendored code. No reproducible failed-setter
  regression or acceptance result is claimed from those initial trials.
  `loadLevel` sets the manual choice for future loads, keeps
  `autoLevelEnabled=false`, and does not invoke the immediate-switch buffer
  flush. Production adoption remains behind the integration delta review.
- Append provenance must use the actual video SourceBuffer, independently
  of the media element's audio/video intersection and playlist timestamps.
  B-frame rebasing makes the first buffered video time 0.083416 s in this
  fixture. Playlist fragment start 10.010000 s corresponds to actual
  SourceBuffer start 10.093416 s. The probe records before/after ranges from
  real append completion before hls.js completion listeners settle. The
  interval start is a **contiguous range-growth inference** from the old
  buffered end, not a decoded first-sample bound: overlapping replacement
  bytes could extend the same range. Only the first target segment is
  recorded as target provenance. General sample-level overwrite exclusion
  and per-interval pinning remain unproved, pending production integration.
- Cancellation before append is exercised while loading is stopped. After
  target append, the probe requests 720p again without removing media;
  already committed 1080p frames still present before the later 720p choice.
  Its result stays `observation_pending`, never false `retained_current`.
  This is local engine evidence; it does not implement or prove the CQ2a
  negotiated cancellation/acknowledgement-loss ownership protocol.
- With 30 seconds of forward buffering, a request at about 3.00 s first
  presents at 34.117416 s: 31.107 seconds after the tap in the final series. A post-append
  deadline based on tap time would falsely report retention. Existing media
  remains buffered and no quality-driven removal is observed.
- The local denied-selection case requests no target media and leaves the
  incumbent moving. It exercises client refusal mechanics only; resource
  admission, producer leases, JIT readiness and denied production work are
  **not measured**. The fixture is fully materialized before playback.
- All 48 independently decoded video segments align across the two rungs,
  including the short tail. Every decoded frame follows the rational grid;
  encoded shared AAC packet timestamps have zero gaps. This proves fixture
  timing, not sample-level audio output at the browser or device. The
  verifier decodes each segment separately; alternating-resolution encoded
  joins, burned frame-number recognition, DTS/sample-entry compatibility
  and cold midpoint joins are not qualified by these checks.
- The no-switch baseline and switch cases both report an initial
  `bufferSeekOverHole` to 0.133416 s; the fixture's startup A/V origin needs
  separate treatment before production-media qualification. It is retained
  as an observed startup limitation, not hidden as a switch success.

The six final Chrome attempts contain one no-switch baseline, two ordinary
safe refusals, two ordinary presented switches (one then returns to 720p),
and one long-buffer presented switch. Nine focused receipt checks pass with
no skipped cases when `CQ_RECEIPTS` is set. Stable callback-gap p95 is
50.1 ms; switch-window maximum is 50.1 ms for the regular/long-buffer cases
and 66.7 ms for post-append supersession. These are callback diagnostics,
not display-gap qualification. The prototype never starts live producers;
no claim is made about maximum live encoders or server cleanup.

**Follow-up actual append-sample experiment:** the new test-only
[MP4 inspector](../../tests/playback/continuous-quality/mp4-provenance.js)
reads the init track clock and shape, `tfhd`, `tfdt` and `trun` sample
metadata from the bytes actually passed to SourceBuffer. It includes signed
composition offsets and the current SourceBuffer timestamp offset. Every
completed media append records sample PTS coverage, shape, sample count,
intent and attachment identity; unsupported metadata is reported explicitly
rather than replaced by a successful range-growth inference.

New Chrome `switch`, `cancel-after-append` and `long-buffer` experiments
have zero sample-inspection errors. The first target's actual sample interval
is `[10.093416667, 12.095416667)` s for the ordinary/cancel cases, matching
the measured prior video frontier at 10.093416 s. Long-buffer actual target
samples begin at 34.117416667 s. Those new rows improve synthetic fMP4
append evidence, not device output or negotiated ownership. Historical
six-case receipts remain under `range-growth-series/`, matched to
`c16e515e1`; new receipts pin all runner/page/probe/inspector content hashes.
The old range-growth limitation remains part of the historical review.
The new parser supports only this inspected fMP4 shape: general trex-only
sample duration defaults, edit-list rebasing, encryption and other media
families remain outside its evidence. Added receipt assertions are written
but have not been run after the user's final-stage-only test directive.

**Follow-up encoded-join experiment:** `verify-joins` alternates all 24
segments between 720p and 1080p, preserving each rung's immutable init.
FFmpeg 9.0.1's HLS demuxer fails strict decoding when the playlist changes
fMP4 init maps; decoder errors are retained in `join-verification.json`.
This is a demuxer-specific failed experiment, not evidence that hls.js or
native Safari behaves the same way. After extraction with
`h264_mp4toannexb`, one elementary H.264 decoding pipeline accepts all 1,151
frames across 23 boundaries. Decoded source heights match every expected
rung and expose 23 resolution transitions. The elementary conversion
includes SPS/PPS but does not preserve MP4 sample timestamps, so this result
qualifies neither fMP4 timestamp joins nor audible/display continuity.
Burned frame recognition remains open. The earlier independent-segment and
Chrome results retain their `c16e515e1` source identity; the follow-up runner
has a separate `join-source-evidence.json` content/commit receipt.

**Decoded browser audio experiment:** `audio-baseline` and `audio-switch`
use a [test-only AudioWorklet](../../tests/playback/continuous-quality/audio-capture.js)
to retain decoded mono 48 kHz float PCM while deliberately outputting zero
samples to the destination. This changes the isolated fixture graph only;
normal production audio is untouched. Both captures have a contiguous
worklet clock and a maximum near-zero run of one sample after excluding
startup. Maximum adjacent-sample delta is 0.016371137 in both cases, with
RMS 0.0883437. The switched capture includes 819,071 steady samples and the
matched baseline 811,904. Captured `.f32le` files and SHA-256 identities
remain in the generated target directory. This is actual decoded PCM
capture, not speaker/HDMI loopback or audible-output qualification. It does
not detect every possible phase error and is limited to the synthetic
997 Hz reference. The added receipt assertion is deferred to final testing.

**Native Safari experiments:** `/usr/bin/safaridriver` starts, but
`POST /session` still times out after 15 seconds, including after unlock.
No automation preference or permission was changed. Direct computer-use
initially failed because the Mac was locked; Paul then unlocked it.
A new temporary Safari tab played the native master via a real Start click.
The bounded local POST collector retained `safari-ui.json` at 20.018 s,
with 476 video-frame callbacks, all 1920×1080, and no media error. Actual
requests included both video playlists/init maps and one shared audio
playlist. Native runtime reports one selected video track (`id=11`), with
empty kind/label and no exposed per-rung selection information.

Every observed frame in this run is 1080p. Fetching 720p does not prove
720p was presented, so **a native presented quality switch is not measured**.
An on-screen screenshot confirms a picture at the short tail, as a point
sample only. Exact manual rendition control, pressured reselection,
autonomous capacity reservation, native audible output and physical-device
qualification remain open. The temporary tab and fixture server were closed;
existing Safari tabs were preserved and the original selected tab restored.
The UI collector is a bounded local investigative receipt sink, not a new
production acceptance harness. Playwright WebKit fills none of these rows.

**How to read the results:** moving canvas pixels, callback PTS and rendition
size diagnose decoder progress; browser screenshots are point samples, not
external display capture. Physical browser output audio and continuous display capture are
**not measured**; decoded test-graph PCM is now captured separately. These muted synthetic runs do not qualify unmuted audio,
fullscreen, subtitles, pause/seek collisions, other rates, backgrounding,
real high-bitrate titles or low-end devices. Nonzero source origin, VFR,
HDR/HEVC, device selection and production JIT/admission remain unqualified.
CQ0 is runnable and retainable, with those evidence rows incomplete; it is
not a second acceptance oracle. Port the measurements into the existing
playback lab after §1.2 is satisfied.

**Ownership reconciliation, 2026-10-01:** the named upstream task is
complete and PR #669 landed on main as `91917940e` at 06:20:23 UTC.
The independent clone integrated that authoritative main in `7c2a950ef`.
Rust 1.97.1 `cargo check --workspace --locked --all-targets` passed against
that integrated source. Shared production work may now proceed. Reuse the
landed display-aware route-v1 worker/owner negotiation and voluntary
retain-current/admission policy. It does not yet provide an independent
cancel-by-intent extension or continuous rendition protocol. The existing
incumbent-wait cleanup takes registered successors but misses planning
candidates; CQ1 closes that gap through the same pending-candidate owner.
The upstream start advertisement cannot negotiate independent cancellation without changing strict reader shapes. The cancellation-only extension therefore uses a separate versioned, capability-authenticated quality-control route (API §10), with an exact-auth owner RPC and old-owner 404 fallback. Existing owner resolution is reused; there is no competing Auto reducer. Cancellation distinguishes initiation from replayable completed cleanup; durable markers fence late admission and commit on both storage backends. The web caller caches support by session/generation/epoch, holds the previous recipe on the wire during negotiation while keeping transport reports live, and verifies exact client/lifetime/recipe identity before cancelling. Its strict response, owner-change, old-ingress, coalesced-discovery and stale-intent regressions are authored but unrun. Completed cleanup receipts are bounded and exact, with immutable preparation bindings and inactive-parent retention cleanup. Cross-backend regressions cover late admission, commit fencing, changed replay/rejoin identity, premature cleanup acknowledgement and incumbent preservation; they remain unrun. The web client now replays the exact cancellation identity through a bounded acknowledgement-loss recovery and rejects unrelated receipts. Manual target failures retain the incumbent and standing wire selection while leaving the saved preference intact. Retry creates a new media revision; Apply with restart is explicit. Optional manual preparation is bounded and leaves incumbent loading active. These owner regressions are authored and remain unrun; continuous-media and native integration remain unfinished. Final adversarial
review follows the workflow below; no intermediate review or unit run.

**Workflow supersession, 2026-09-30:** Paul directed normal commits in the
independent clone, batched into one larger PR, with adversarial review only
when ready for main, followed by the fast lane. This also supersedes the older full
effort-promotion test timing for this session; missing device/media evidence
stays explicit. Per-task PRs, intermediate
focused-unit runs and the pre-integration adversarial review are superseded
for this session. Existing experiments and review remain historical evidence;
no new unit suites run during building. Compiler feedback and the normal
tracked commit hook remain in use. The non-overlap instruction and upstream
landing/release requirement remain intact. Routine decisions proceed with a
note rather than a new permission checkpoint; the new lab's single catalog
path is registered under `playback.pipeline` to satisfy the normal hook.
The [status page](CONTINUOUS-QUALITY-STATUS.html) carries current progress.

Each platform series records total attempts, presented switches, safe
refusals, recovery-owned outcomes, visible failures, capture coverage,
worst frame gap, audio discontinuity, maximum live producers and final
cleanup. Pin server SHA/runtime identity, client build, device/OS, fixture
hash, adapter mechanism, network profile and experiment settings.

**How to read it:** twenty successful state transitions with no captured
audio is video evidence only. Zero dropped frames with a held picture is a
failure. A quality badge that changes while the old rendition still plays
is a telemetry/UI failure. A quiet screen during denied admission is a safe
refusal, not proof that the quality changed. Unit tests protect ownership;
captured media and physical devices establish continuity.

## 11. Builder handoff — begin with evidence, then deliver the effort

The requested implementation model is **GPT-6.1 Sol**. Use the independent clone
`~/code/plurx-agent/continuous-quality`, which contains this
reviewed plan and has its own Git metadata. Do not write to the user's
`~/code/plurx` checkout, its shared target directory, or the other
session's clone. Create `effort/continuous-quality` with this planning commit;
refresh authoritative main and integrate upstream at §1.2's boundary. Do not
build on an unrelated task branch or modify its untracked files. Read the repository instructions and
the review dispositions before editing. Establish the compiler loop, then
start CQ0 within its narrow file allowance. Check the upstream dependency
before CQ2a/CQ1 and continue through the milestones only when the documented
ownership boundary is satisfied; routine permission for authorized work is
already granted.

This document authorizes the build and its ordinary task PR workflow. It
does not waive repository gates or turn absent physical-device access into
passing evidence. If a hardware/API constraint blocks a platform, record the
precise failed experiment and continue independent work. The checkout host was inspected during planning: Homebrew's default
`rustc` reports 1.98.0, but `rustup run 1.97.1 rustc --version` successfully
reports the required 1.97.1. Use the explicit pinned invocation (and verify
again in the builder), rather than concluding this host has no compiler.
The shared source-only cloud loop remains the fallback if local prerequisites
fail. A required design change receives an adversarial delta review. Do not deploy an unfinished
effort to the user's fleet to discover whether it compiles or plays.


### 10.3 Continuous-media transaction storage — October 1, 2026

The shared core owns a strict version-1 request, operation and receipt schema,
with its initial cross-language fixture in
`tests/playback/continuous-quality/contract.json`. This schema is separate
from legacy control readers. The operation object is tagged by `kind` and
unknown fields and operations fail strict decoding. No production discovery
advertises continuous support yet: serving and client adapters remain work.

One generation and attachment initially retained 16 transactions and 64
reserved intervals (128 since §10.75),
256 MiB of reserved media, and 128 replay receipts. The complete durable JSON
is capped at 128 KiB. Exact receipt replay lasts 90 seconds; expiry removes
replay copies, never unresolved reserved intervals. Refusal applies atomically
and backpressures new scheduling rather than discarding committed facts.
SQLite migration 89 and replicated migration 67 add the ledger. Writes CAS
its revision under the active parent owner/epoch/lease. Takeover preserves
reserved and appended media facts while clearing old command authority and
requiring producer readiness to be verified again. Inactive-parent maintenance
cleans records in batches of 256 after the replay horizon; restore clears old
operational ledgers.

A cancellation carrying completed append facts first records those facts.
A cancellation with no append observation conservatively retains scheduled
dependencies. Only completed transport disposal releases its named intervals;
producer cleanup alone cannot prove a scheduled append absent. First
presentation and observation time remain separate from scheduling and append.
After disposal, bounded per-interval metadata may be removed, while the
`ever_appended` fact prevents a later cancellation from claiming retention.
The ledger records dependency reservations; physical cache-pin renewal and
producer serving are the next integration work, not evidence already supplied
by this storage model. All newly authored behavioral regressions remain unrun.

### 10.4 Shared soundtrack command construction

The encoder argument builder now honors a resolved video-only output: it
uses `-an`, omits the audio map and omits AAC encoder options. Continuous
rung planning must set `input_has_audio = false` before resolution so the
validated plan digest describes the actual artifact. Legacy argument
construction retains its existing optional audio mapping.

`vod_shared_audio_args` constructs the independent AAC-only fMP4 producer
from the selected audio recipe. It shares the existing film-global sample
lattice, seek preroll and offset correction with muxed VOD, uses an exact
selected audio map, and refuses silent sources or invalid execution bounds.
Video encoders cannot restart this producer during a rung change. The
existing publisher's AAC priming removal and timestamp restoration must
be integrated before these bytes can be served as the family soundtrack;
command construction alone is not publication or join qualification.

The encoder regression is authored in the existing VOD recipe test and
compiled without execution. Playback actor integration and decoded media
qualification remain outstanding.

### 10.5 Audio-only publication path

`vod_shared_audio_plan` supplies the soundtrack's own 48 kHz clock: each
ordinary interval has 94 AAC frames, and the last interval carries the
remaining declared samples. This grid is independent of every video rung.
The new `PlannedAudioSegmenter` accepts exactly one audio track, checks
contiguous absolute sample times and payload bounds before publication,
refuses gaps or overlaps, and keeps incomplete intervals unpublished.
Publication memory has a 16 MiB interval allowance and a 4 MiB incoming
fragment allowance; refusal does not evict an already published interval.

The existing VOD generation runner now recognizes an encoded audio-only
plan, applies its existing AAC priming removal, restores the absolute film
clock and passes samples to that cutter. Completed intervals use the usual
sink. A trailer that ends short of the promised final interval fails typed;
a killed producer leaves the pending interval unmaterialized.

Sample-preservation, identical restart publication and gap/overlap refusal
regressions are authored and compile. They have not been executed. Family
creation, audio admission/resource accounting, durable media pins and
playlist routing still need integration before this becomes a served
continuous presentation.

### 10.6 Durable dependency lookup

Both stores expose a bounded projection of exact reserved media intervals
from the atomic continuous ledger. Receipt pruning, producer retirement and
owner takeover do not remove those dependencies. An exact disposal CAS does.
The lookup rejects malformed projections or more than 4,096 intervals rather
than returning an incomplete retention set. Store contract regressions cover
takeover retention, an unrelated rendition and exact disposal release. They
are authored and compiled, not executed.

The GC bridge must serialize dependency installation against physical
eviction on the owning rendition. A lookup followed by an unguarded unlink
would race a newly scheduled interval, so the store projection alone is not
a completed physical pin implementation. Directory cleanup and shared cache
GC need the same rule before continuous delivery is advertised.

### 10.7 VOD retention bridge

Working-set eviction now obtains the rendition's existing exact-key build
gate, reads durable dependencies outside the manifest lock, then maps only
whole entries on the exact stored clock into protected windows. Invalid or
unavailable dependency facts retain bytes and retire a capacity-held producer
rather than overriding the retention obligation. Cached GETs can continue
while the store lookup runs. The gate is released before producer retirement.

Dormant purge, obsolete encoded-generation cleanup and adopted-init drift
now retain reserved directories and identities. An encoder restart or
missing marker cannot overwrite a reserved immutable URI; it refuses with
attachment repair needed. A matching head regeneration may still restore
the same init bytes. These retention reads do not depend on a live producer.

The schedule publisher must obtain those same sorted rendition gates while
verifying actual cached artifacts and committing a reservation. That writer
funnel and its HTTP/peer integration remain outstanding. Shared completed
cache publication also needs its existing consumer-pin integration; the VOD
retention bridge alone does not complete CQ2/CQ4. Exact-window eviction and
malformed-clock regressions are authored and compiled without execution.

### 10.8 Verified video family shape

Continuous video uses an explicit video-only H.264 High level 5.0 recipe,
with normalized square-pixel geometry and SDR output. Resolution and bitrate
remain rung facts; source object version, source facts, audio recipe, color,
codec and exact rational frame grid form the shared family identity. An
immutable rung records the hash of its actual init bytes. Families contain
two to eight distinct rung IDs and raster shapes.

Membership inspects the actual single AVC sample entry: codec triplet,
dimensions and BT.709 limited-range `nclx` facts must match the resolved
recipe, and the init must contain only its one video track on the exact
frame-grid clock. A declared family does not prove decoder join continuity.
Actual SPS constraints and platform joins still need qualification.

Admission checks level 5.0 macroblock size and rate limits using rational
integer arithmetic, and bounds the VBR peak. The limits follow the primary
[FFmpeg H.264 level table](https://www.ffmpeg.org/doxygen/4.4/h264__levels_8c_source.html).
Unsupported cadence, deinterlacing or output shape refuses this family recipe
and leaves prepared replacement available. Default recipes retain their
existing cache identities.

Actual-init inspection, family identity separation and exact level-boundary
regressions are authored. Workspace/all-target compilation is the current
verification; tests remain deferred. Production actor creation, resource
admission, audio pairing and delivery are still outstanding.

### 10.9 Frozen soundtrack recipe and worker bounds

`VodSharedAudioRecipe` freezes selected audio, correction, channels and rate
against the held source facts. Its digest excludes video resolution, video
bitrate and video encoder choice; changing a video rung leaves the soundtrack
identity intact. The existing shared-audio command entry point now derives
this recipe, and the recipe owns both its AAC sample-clock plan and argv.

The command caps its decoder, filter worker and AAC encoder to one thread
each. `VOD_SHARED_AUDIO_CPU_THREADS` names the three-thread pipeline admission
reservation. Production actor construction still must use that reservation;
no hardware video slot belongs to this audio producer. The authored recipe
regression checks identity reuse across changed video bitrate and each argv
thread cap. Compilation is verification at this stage; tests remain deferred.

### 10.10 Soundtrack role in immutable VOD

The frozen VOD encoding wrapper now carries an optional shared soundtrack
recipe. That role owns its audio-only sample plan, argv and separate artifact
namespace. The normal stored-plan builder and restarted generation use the
same role-aware plan. Admission and handoff calculations reserve three CPU
threads and no video hardware slot for this producer, regardless of the
parent video estimate. Video-only plan byte estimates exclude audio.

Audio work does not publish or invalidate video-candidate throughput proofs
and cannot satisfy a video-candidate cache offer. Existing video recipes
retain their artifact namespace and defaults. The authored integration
regression checks refusal at two CPU threads, admission at three with zero
hardware slots, cleanup of the permit and actual one-track audio init output.
It is compiled without execution.

The family actor still needs to construct this role, install shared audio
and video attachments and route their playlists. This wrapper is integrated
with generation and admission; it is not yet reachable as a continuous
client presentation.

### 10.11 Bounded continuous transport facts

The continuous transition request now validates its exact wire identity and
operation bounds independently of ledger state. Interval and artifact lists
are bounded and reject duplicate artifact IDs; SHA-256 identifiers use one
canonical lowercase representation. The reducer applies this validation
before changing any fact.

Receipts validate against the exact request sequence, owner, generation,
attachment and transaction. A prepare receipt must bind its requested intent
and target. Media facts must fit the ledger bounds, and a receipt cannot
claim retained-current or superseded after an append. Stored replay receipts
use the same check when decoding the ledger. Duplicate/oversized requests,
wrong sequences and attachments and false retained-current receipts have an
authored regression. HTTP/peer delivery and physical reservation verification
still need integration; this validator alone does not expose the feature.

### 10.12 Reserved bytes at publication

Producer publication now holds the same exact-rendition gate used by
retention and the forthcoming reservation writer. It reads dependencies
outside the manifest lock with a one-second lookup budget. A reserved entry
can be regenerated only with its exact whole-entry clock, byte length and
SHA-256 payload digest. Different bytes cannot replace its immutable URI.
Identical regeneration remains available, and unreserved neighboring entries
remain independent. Artifact IDs name the media payload; verified init
identity is a separate family fact.

The gate remains held through the existing atomic file/manifest publication
and is released before producer progress notifications. Source continuity
is checked again after dependency lookup. Unknown retention facts refuse
publication rather than overwriting a dependency; cached GETs do not wait on
that store lookup. This adds one bounded dependency query per publication,
which must be included in the final sustained-production qualification.

Exact regeneration, changed equal-length payload, wrong clock, partial
interval, neighboring publication and disposal release are covered by an
authored regression. The physical schedule writer and shared-cache pins
remain outstanding; this publication fence is not their completion.

### 10.13 Physical reservation publisher

`QualityReservationPublisher` defines the owner-side write contract; VOD
implements it with its existing sorted exact-rendition gates. Inputs are a
server-reduced candidate ledger, the observed store revision and a verified
family. They are not accepted as client-supplied ledger or family objects.
Both removed and retained dependency keys remain locked through the CAS.
Old dependencies survive takeover without requiring their producer to live.

A new reservation must name a locally attached, materialized video-only
continuous recipe. The held source, frozen object version and frame grid
must still match. The writer bounds init and media reads, verifies their
actual SHA-256 identities, parses the actual init and fragments, and refuses
extra tracks, changed init facts, non-clean starts, composition offsets,
off-grid samples, gaps, overlaps and incomplete intervals. It publishes only
through the store's exact parent-owner/epoch/revision fence.

The inherited caller deadline covers preflight and acknowledgement. Once a
store mutation is submitted, a settlement task retains the physical gates
until that operation finishes even if the caller leaves or times out. A lost
acknowledgement is therefore unknown, not an absence or cleanup receipt.
The store write uses current submission time after preflight for its lease
comparison. No reservation is acknowledged before the CAS completes.

The authored actual-fMP4 regression checks init identity, exact sample bounds,
shifted clock, shortened promise and truncated payload despite a recomputed
payload digest. Workspace/all-target compilation passed; tests remain
deferred. The actor, HTTP/peer callers, durable family metadata and shared
cache consumer pins still need integration before continuous delivery is
advertised.

### 10.14 Normal-path recipe propagation

`TranscodeOptions` now carries the explicit video sample envelope into the
existing source-bound planner and the resolved argv builder. Defaults retain
ordinary encoder behavior. Selecting the continuous video recipe normalizes
geometry and excludes source audio before resolution; it does not strip audio
from an already named muxed artifact. The authored recipe regression verifies
that this normal path and the explicit request builder resolve identical
media identities, including for an audio-bearing source.

The common High level 5.0 envelope supports its validated raster and rational
rate bounds, including qualified 1440p shapes. It does not include 4K's
macroblock frame size; that request needs a separately qualified family or
prepared replacement. The boundary regression reflects that frame-size limit.
Workspace/all-target compilation passed without unit execution.

The family actor still needs its versioned stored request and attachment
contract, creation/admission, audio pairing and routing. The normal options
carry media semantics, not a user feature readiness gate.

### 10.15 Codec buffer bound and final test accounting

The continuous High level 5.0 recipe now bounds its two-second coded-picture
buffer as well as peak bitrate. The conservative High VCL limit is 168,750
kbits, so this recipe accepts at most 84,375 kbit/s; the boundary regression
covers that exact limit. The level and profile factors come from
[FFmpeg's H.264 level table](https://www.ffmpeg.org/doxygen/4.4/h264__levels_8c_source.html).
This corrects a recipe admission bound before family creation uses it.

At final qualification, each fast-lane test needs one passing result for the
code being merged. Record individual results and rerun failures individually.
Keep passing results while repairing failures; rerun only the failed tests,
never the complete lane because one test failed. This is Paul's explicit
October 1 clarification. No unit tests run during implementation.

### 10.16 Versioned worker media roles

A continuous family worker request now carries a strict version-1 media role
and a UUID family generation through the existing stored/peer request. Ordinary
requests omit it, preserving their legacy JSON and idempotency identity. A role,
version or family change changes the request fingerprint. Older strict workers
refuse the new field; they cannot recreate a video-only recipe as muxed media.
Unknown role fields, unsupported versions, live presentation, source copy,
burned subtitles, HDR-output requests and legacy candidate contexts are refused.
Following library channels cannot accidentally become continuous VOD families.

The existing descriptor-bound VOD preparation now resolves the continuous
video role with normalized High level 5.0 video and no audio. The shared-audio
role freezes its AAC recipe and uses CPU-only resource accounting and its own
48 kHz plan. Soundtrack preparation does not require a GPU or video tone-map
proof merely because the source carries HDR. Both roles retain the existing
source attestation and executable/engine capture before naming a rendition.

Authored regressions cover strict wire parsing, distinct request identities,
unsupported-role refusal and real-source video/audio recipe preparation. Rust
1.97.1 workspace/all-target compilation passed; tests remain deferred. This makes worker creation role-aware; the family actor still
needs pairing, parent ownership, delivery routing and consumer-pin integration.

### 10.17 Actual soundtrack configuration

Shared soundtrack init publication and head regeneration now verify the actual
MP4 audio sample description against the frozen AAC recipe. The structural
parser follows the selected track to its sole `mp4a`/`esds` entry, bounds every
MPEG-4 descriptor within its parent, and verifies AAC-LC, 48 kHz, 1024-sample
frames and actual AudioSpecificConfig channel count. It refuses ambiguous
entries, extra tracks, unsupported descriptor flags, HE-AAC, PCE layouts,
short-frame modes and unknown extensions before publication. Channel count
comes from AudioSpecificConfig rather than the older container default.

The descriptor and configuration layouts are checked against FFmpeg's
[ISO-media descriptor parser](https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/libavformat/isom.c)
and [MPEG-4 audio configuration parser](https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/libavcodec/mpeg4audio.c).
Authored regressions exercise actual mono/stereo encoder init segments and
malformed/configuration boundaries; unit execution remains deferred.

Inspection also found that the legacy video-boundary helper would restart an
audio-only plan at zero on every seek. Shared soundtracks now restart at their
requested AAC interval; mixed video/audio plans retain their final-video
boundary behavior. The authored regression checks both paths.

Rust 1.97.1 workspace/all-target compilation passed for the exact tree.

### 10.18 Source-bound audio/video pairing

Verified presentation families now pair actual video init facts with an actual
shared-AAC rendition. The soundtrack records its immutable rendition/init
identities and frozen recipe. Pairing requires that every video rung names
that exact soundtrack recipe and source object. Missing audio, extra audio on
a silent family, another source object or another selected-track recipe is
refused. The authored family regression covers these substitutions.

Standalone video and shared-audio workers no longer reopen an unused second
source reader: only legacy muxed encoded media needs that separate audio
input. This retains the existing attested descriptor path for each producer.

Pairing is media validation, not actor activation or advertised availability.
Parent ownership, bounded child attachment and playlist routing remain.

Pinned workspace/all-target compilation passed. Physical reservation preflight
also checks the source object retained by the verified rung directly.

### 10.19 Prepared first-frame active-wall budget

The web prepared first-frame deadline now excludes explicit viewer Pause and
resumes with the remaining active budget. Decoder pauses and stalls while Play
is wanted still spend the deadline. Transport intent updates the deadline
owner directly, including a Play whose media promise fails without a native
event. Revision fencing rejects a queued older deadline; settlement and every
teardown release the deadline closure and presentation callback.

The authored regression covers a long explicit pause, remaining-budget resume,
stale deadline, actual presented-frame settlement and a decoder pause that must
still time out. Its focused command is
`node tests/playback/web-control.test.js --prepared-first-frame`; it has not run.
Offer, overlap, server and native budgets still need their CQ6 integration.

### 10.20 Prepared rollback retains current transport intent

If the successor fails its first-frame proof, the web rollback restores the
incumbent media and session metadata while preserving the latest viewer Pause
or Play. Previously it restored the intent captured before exposure, which
could resume a paused viewer or undo a newer Play. The authored regression
covers both directions and checks that the incumbent has one restored owner.
Its focused command is `node tests/playback/web-control.test.js --prepared-rollback`;
execution remains deferred to the final fast lane.

### 10.21 Prepare immutable children without public sessions

The VOD create funnel now separates immutable rendition preparation from
public session registration. Both ordinary and cluster creation use the
extracted preparation path. It returns the existing rendition build guard,
which stays held until the caller commits its reader graph; source attestation,
recipe resolution, cache adoption and cancellation-independent build settlement
retain their prior ordering. This is the seam for parent-owned children, not
activation of continuous delivery. Pinned workspace/all-target compilation
passed; no unit execution was added during implementation.

### 10.22 Apple prepared first-frame active-wall budget

The Apple first-frame wait now spends its six-second proof budget only while
Play is requested. Transport intent updates the monotonic budget on the
Pause/Play edge, and polling never mistakes decoder stalls for viewer Pause.
The proof also rejects a detached item or replaced video output, so a queued
pixel from an old attachment cannot settle the new one. Pure regressions
cover remaining-budget resume, long Pause, active stalls, saturation and
backward clock samples; execution is deferred to the final lane.

iOS and tvOS arm64 simulator compilation passed with Xcode 27.0; this is
compile evidence, not device or physical-display qualification. The existing
item-transfer prepared exposure still needs repair and qualification.

### 10.23 Android prepared first-frame active-wall budget

Android's switched-successor deadline now preserves its remaining five-second
budget through explicit Pause and background suspension. Playback commands and
lifecycle edges update the budget directly; active decoder stalls still spend
time. The proof owner clears the budget on first frame, failure and release.
Pure regressions cover long Pause, remaining-budget resume, active stalls and
backward clock samples, with unit execution deferred.

Production and unit-test Kotlin sources compiled successfully using the
installed Android 37.0 SDK and Java 21 runtime. The pinned CI environment uses
Java 25; this local compile is not a receipt for that environment. The surface
transfer and native/device qualification remain unfinished.

### 10.24 Integrate current playback ownership repairs

Main through `3a512c890` adds terminal-owner lifetimes, captured-attachment End
reporting, measured delivery Activity and the updated seek controls. The
continuous-quality branch now integrates those changes. Two overlapping web
conflicts retain both terminal Keep waiting refusal and the manual retained
quality Retry action; the prepared harness includes both transport telemetry
and cancellation dependencies. Unit execution remains deferred. Compiler
evidence was refreshed against the merged tree: Rust workspace/all-targets,
iOS production/test sources, tvOS, and Android production/test sources passed.
No unit tests executed.

### 10.25 Verified shared-audio master construction

Verified presentation families now render a deterministic HLS master with one
shared soundtrack URI and the actual codec, channel, raster and cadence facts.
Each variant's peak bandwidth includes its video and soundtrack; an average
appears only when both component averages are known. The caller supplies
container-inclusive server budgets. Missing, duplicate or foreign budgets,
invalid averages, overflow and audio/video identity aliasing are refused.
Silent families omit the audio group and codec.

The renderer makes no independent-segment or physical presentation claim from
init facts alone. Parent ownership, admission and bounded child serving remain
required before advertising these paths. The authored family regression covers
the above cases; unit execution remains deferred. Attribute construction follows
[RFC 8216 §§4.3.4.1–4.3.4.2](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.4.1).

### 10.26 Immutable role-specific media playlists

Verified video and AAC renditions now render child VOD playlists from their
own clocks, with immutable init-artifact URLs and bounded segment paths. A
plan must have the expected role, timescale, consecutive ordinals and complete
ordinary intervals; video tails keep whole frames, while AAC retains its
existing final-packet trim. Empty/oversized plans, displaced boundaries and
understated target durations are refused. Regressions compare the rational
video interval with the separate AAC interval and exercise malformed plans.
The serving actor still needs to connect these paths to authorized parent
readers; rendering does not grant admission or advertise availability.

Pinned Rust 1.97.1 workspace/all-target compilation passed for master and
child playlist construction. Unit execution remains deferred.

### 10.27 Android rollback retains live viewer controls

A failed prepared handoff now restores the predecessor media with the current
volume and playback speed from the successor and the standing transport intent
filtered through the current lifecycle pause. It no longer restores controls
saved before the switch. The obsolete predecessor control snapshots are removed.
The existing prepared-authority regression checks these bindings; execution is
deferred until final qualification.

### 10.28 Web rollback retains live audio and speed controls

After a failed exposed successor, web rollback now copies the successor's
current mute, volume and playback speed to the retained predecessor. The
regression drives the shipped rollback with settings changed since preparation
and verifies they survive alongside standing Play/Pause intent. Script syntax
checks pass; unit execution remains deferred.

### 10.29 Shared soundtrack covers the final video frame

Continuous AAC plans and worker duration now end at the frozen video grid's
last whole frame, rounded outward across clocks by less than one audio sample.
Ordinary AAC intervals remain 94 frames; the final packet retains its trim.
This avoids a short soundtrack without adding an entire AAC interval or
changing the attested source duration. The encoded identity includes the
changed worker duration, so older shorter media cannot inherit its cache key.
The worker receives source duration to avoid rounding an already aligned tail
onto another video frame. Regressions cover rational/integer cadences and the
planner/worker duration agreement. Unit execution remains deferred.

### 10.30 Atomic bounded producer-group admission

The existing node admission pool now supports a group of up to three producer
permits in one CPU/GPU counter transition. A group fits its total allowance
without the single-job idle oversize exception. Capacity, priority or arithmetic
refusal changes no counters; each successful child permit remains independently
owned until retirement. The normal single-producer API uses the same engine
and preserves its established policy. The regression covers a two-video plus
AAC group, partial release, waiting-viewer priority, overflow and refusal.
Encoder permits now support shared ownership so a parent can retain its reservation while a worker clone remains held through reap. Ordinary producers still release with their exact process. Parent ownership still needs to retain these permits for its advertised family;
this allocator alone does not grant child serving. Unit execution is deferred.

### 10.31 Exact shared-audio dependency projection

A verified presentation family now derives AAC interval dependencies from
its immutable video/audio plans using integer cross-clock comparisons. The
projection validates both clocks and their common film end, includes both
AAC intervals when a video boundary crosses them, and refuses missing,
foreign, gapped or extended soundtracks. A silent family returns no audio
dependencies. Each video interval names at most three AAC intervals. The
regression covers boundary drift and the final whole-frame tail. This is the
server-side projection; durable AAC reservations and serving integration still
need to call it. Unit execution remains deferred.

### 10.32 Durable shared-audio reservations and verified publication

The parent ledger now retains shared AAC separately from its video
transactions, within the same total interval and byte allowance. Video
disposal, cancellation and owner takeover do not remove these facts; named
audio transport disposal does. The soundtrack identity remains frozen even after its byte pins are disposed, so the same attachment cannot substitute another audio rendition. SQLite and Hiqlite retention queries include
the AAC dependencies. Empty fields remain absent in older ledger fixtures.

The physical reservation publisher derives audio dependencies from verified
family plans and checks cached init identity, AAC-LC shape, payload bounds,
contiguous sample clocks and permitted final-packet trim. It holds all video
and audio keys through the one durable CAS settlement. Budget refusal writes
nothing. Regressions cover durable backend projection/takeover/disposal,
capacity refusal and cached AAC bytes. HTTP/peer and parent actor callers,
shared-cache pins and final qualification remain unfinished. Unit execution
is deferred.

### 10.33 Exclusive use of retained producer reservations

A retained family CPU/GPU reservation now grants one exclusive worker claim.
The real VOD generation claims it before opening inputs or launching FFmpeg,
and the producer slot holds that claim until process cleanup releases it.
Cloning the reservation preserves capacity but cannot launch a second worker
under the same credit. A duplicate launch refuses before spawning; a later
generation can claim the reservation after the previous worker is reaped.
The existing bounded producer-group regression now covers duplicate refusal,
claim reuse and capacity retained through parent teardown. Pinned compiler
checks and the normal hook apply; unit execution remains deferred until final
adversarial review. Parent integration remains outstanding.

### 10.34 Media-reader retirement and parent captions

Rendition reader retirement is now separate from ending the public playback's
subtitle window. Existing single-rendition endings still perform both in the
same order. Family children can retire their media demand and parked requests
without fencing the parent out of its next caption window. This is a lifecycle
refactor for parent integration, not a claim that family children are attached
yet. The normal Rust compiler and commit checks apply; no unit execution.

### 10.35 Exact family membership identity

The presentation-family identifier now hashes the canonical verified video
membership, each actual init identity and the exact shared soundtrack. The
video compatibility hash remains a join class; it no longer doubles as
attachment authority. Reordering the same members preserves family identity,
while replacing a rendition, init object or soundtrack changes it. The
physical reservation writer already compares the attachment family ID, so
it now refuses a different compatible set under an existing attachment. The
family regression covers these distinctions; pinned compilation applies and
unit execution remains deferred. Durable parent reconstruction still needs
the family descriptor and actor integration.

### 10.36 Parent-owned media-reader cleanup

The public VOD parent now owns private media readers and their retained
admission handles. Terminal cleanup drains them before ending the parent's
caption window; replay cannot remove another parent's later reader. A
same-ID replacement takes the outgoing child graph and retires it without
fencing the new parent's captions. Registry-committed replacement cleanup
and idle reap keep an owned lifecycle guard in a cancellation-independent
task, so a cancelled requester cannot leak children or let resurrection
race the departing graph. The committed replacement driver is kicked before
asynchronous teardown.

Authored regressions cover private child isolation, terminal replay, same-ID
replacement and cancelled idle reap with a concurrent resurrection. Pinned
Rust compilation applies; unit execution remains deferred to final review.
Family construction, admission attachment and child HTTP/peer serving are
still needed before this graph carries production continuous media.

### 10.37 Retained capacity reaches real producer starts

Each immutable rendition now weakly records the exact capacity held by its
worker. A parent can adopt that credit without counting the same physical
producer twice. Real VOD starts bind admission to the rendition and take its
exclusive worker claim; restarts borrow a still-retained parent entitlement
after reaping the predecessor. A racing duplicate admission is released.
The cache keeps only a weak link, so the final parent/worker release returns
CPU/GPU capacity rather than leaving a warm rendition permanently admitted.
The authored regression covers duplicate admission, shared parent ownership,
a cold restart, adoption during reap and expiry. This connects capacity to
the real driver; family group allocation and parent attachment still need
their caller. Pinned compiler and normal hooks apply; no unit execution.

### 10.38 Private-reader response ownership

Media lookup can now resolve a child only through its exact public parent's
owned reader graph and matching source object. Cache keys alone cannot read
another parent's media. A child response captures the private reader identity
as well as the parent incarnation; detach/rebind of the same cached rendition
invalidates the old header, status and EOF owner. Completed child delivery
advances its own reader frontier, while parent marker/presentation observations
remain independent. The authored regression exercises cross-parent refusal,
frontier isolation and stale responses after rebinding. Pinned compiler checks
apply; unit execution remains deferred. This is serving ownership integration;
the family constructor and HTTP/peer child routes remain to be connected.

### 10.39 Parent-owned child HTTP and peer media

Typed child media routes now dispatch only through the exact parent's private
reader graph, share its delivery meter and response-publication fences, and
attribute blocked demand to the private reader. Audio and continuous video
roles cannot alias each other. Init URIs require the frozen served-init SHA
and rehash the opened bytes before publication; segment ordinals are bounded
and canonical. Peer relay carries a separate strict child-resource variant
with the existing segment deadline; the legacy flat-resource path remains
unchanged. Older strict peers refuse the new variant rather than interpreting
it as another resource. The authored relay regression covers traversal,
identity aliases, role refusal and deadline ceilings. Pinned compiler and
normal hooks apply; no unit execution. Family construction, durable restoration
and playlist exposure remain unfinished, so continuous playback is not yet
advertised or qualified.

### 10.40 Parent control projects to private media clocks

Accepted nonterminal parent control now advances every owned private reader
on its own immutable plan, including AAC-only entries and a private reader
sharing the root rendition. All reader maps are acquired before sequence
acceptance; cancellation while a child map is unavailable cannot partially
accept a seek. Replays leave the graph unchanged, and later child downloads
cannot override an accepted playback anchor. End retains the existing detached
cleanup path. The existing seek regression now includes shared AAC and root
private readers, forward/backward seeks and late audio delivery. Pinned
compilation and normal hooks apply; no unit execution.

### 10.41 Child downloads share parent admission

Private video/audio downloads now spend the public parent's single blocked
GET allowance and fairness reserve, including retained requests whose bytes
arrived but whose file is not yet opened. Scheduler demand and retirement
remain attributed to the exact private reader. Activity diagnostics aggregate
the parent's child waits. The authored regression covers shared caps, another
parent's independent allowance, exact retirement, and capacity release after
notification/cancellation. The real child HTTP serving path supplies both
identities. Pinned compilation and normal hooks apply; no unit execution.

### 10.42 Verified child playlist delivery

Child playlists now have parent-capability HTTP and typed peer relay routes.
The server verifies the opened init against its frozen SHA, checks the actual
AVC or AAC sample entry against the executable recipe, and renders the exact
immutable role plan. Video from a source with sound requires one unambiguous
parent-owned AAC recipe with the same source object and selected track;
missing or conflicting children cannot produce a soundless family playlist.
Header/status/completion authorization keeps the private response owner.
Init byte verification is shared with child media delivery. The existing
relay regression now covers child playlist identity and role validation. The
existing actual AAC fixture also exercises private playlist delivery, exact
init bytes/ETag, wrong-role refusal and cross-parent refusal without creating
another media fixture campaign.
Pinned compilation and normal hooks apply; no unit execution. Parent family
construction, admission and durable restoration still precede master exposure.

### 10.43 Catalog contexts for continuous workers

Continuous workers accept trusted normalized SDR catalog contexts, including
the existing 1440p profile only on its matching rung. Legacy geometry and HDR
contexts remain incompatible with the AVC family contract. The context stays
out of worker JSON and must be reconstructed from the retained catalog
envelope. Video-only and shared-AAC production cannot publish a speed proof
for the ordinary muxed catalog recipe. The existing strict-wire regression
covers these combinations. Compiler checks and normal hooks apply; unit
execution remains deferred to final qualification. Family attachment and
client switching remain unfinished.

### 10.44 Atomic continuous video and soundtrack attachment

The normal manager now resolves shared AAC for a continuous video request
and reconstructs it during same-node durable restoration. It borrows the
selected video's end grid, independent of its CPU-only encoder recipe.
Catalog identity is checked against the original muxed plan before deriving
role-specific recipes; their work remains excluded from muxed speed proofs.

Creation prepares media independently, reacquires build gates in sorted key
order, and rechecks the exact cache objects and source fences. It reserves
video and AAC together before registering either private reader. Existing
workers contribute their exact retained credits; only missing roles consume
new capacity. The whole logical group must fit current CPU/GPU policy even
when just one missing permit is requested. Refusal or cancellation before
registration leaves no partial reader graph. Parent End, replacement and
idle cleanup retain their existing cancellation-independent retirement.
Prepared promotion now includes all owned media.

The existing AAC campaign now authors a one-credit-short refusal, successful
paired attachment with retained credits, private playlist/init delivery, and
whole-group release after End and confirmed reap. The manager planning
regression consumes an actual normalized SDR catalog candidate. Pinned
all-target compilation and normal hooks apply; unit execution is deferred.
This connects one video and one soundtrack in production; additional video
rungs, immutable master exposure, schedule transport, durable family
descriptors and client switching remain unfinished.

### 10.45 Admission refusal preserves the incumbent

Continuous parent creation skips the legacy pre-create supersession sweep.
A failed paired admission cannot End the currently healthy parent before a
replacement exists. The existing prepared/CAS owner or an explicit client
release remains responsible for retiring the old attachment after success.
The manager regression now creates an incumbent, lowers capacity to fit only
AAC, refuses the new video/audio group, and asserts that the incumbent still
serves its playlist. Synthetic fixture facts also declare their known square
pixel ratio for normalized AVC planning. Pinned compilation and normal hooks
apply; unit execution remains deferred.

### 10.46 Android manual failure retains playback

A failed manual offer or prepared successor now settles once as retained
current when the incumbent has established playback, is ready, and has no
player error. It preserves the saved preference while restoring the exact
incumbent wire selection and media recipe; a later seek cannot implicitly
apply the failed saved choice. The viewer can Retry the choice or explicitly
Apply with restart in Playback settings. The latter publishes its current
intent before routing and respects newer commands. Genuine incumbent failure
keeps the existing recovery path.

A failed exposed successor restores its predecessor without scheduling a
reopen when that player is healthy; recovery otherwise uses the latest viewer
destination, rather than the old exposure position. Existing latest transport,
volume and speed restoration remains intact. Pure regressions cover replay
settlement, stale epochs, standing-wire versus saved-preference separation,
Pause retention, later seeks, retry and stale failure receipts. Android
production and unit-test sources are compiled without unit execution. Native
warm-surface exposure and device qualification remain unfinished.

### 10.47 Apple manual failure and rollback retain the standing recipe

Apple now separates a failed saved choice from the exact incumbent wire
quality. Manual offer/preparation failure retains an established, ready,
error-free incumbent whose recipe was attached before the request. Retry and
explicit Apply with restart are available in the Quality menu on iOS/tvOS.
Apply publishes its latest intent before reopening; subsequent unrelated
media operations keep the standing quality until an explicit retry or apply.
The failed optional destination is cleared, or a separately pending viewer
seek is resumed against the retained recipe under its current owner.

A failed exposed manual successor can restore the incumbent under the same
exact-attempt fence used by Auto. An exposed item without first-frame proof
cannot be mistaken for a healthy incumbent. Latest Pause/Play and speed
remain authoritative; successful exposure also uses the preferred speed.
A superseding viewer epoch refuses old pre-exposure work. Successful manual
commit settles the recipe revision, so a later seek cannot reopen solely
because of the already completed quality change. Pure retention regressions
cover stale epochs, replay, attached-recipe eligibility and explicit retry.
iOS production/test-source and tvOS production compilation apply; unit
execution remains deferred. Warm player/layer ownership and actual device
continuity evidence still remain unfinished.


### 10.48 Autonomous companion registration

A continuous video request can name one additional catalog candidate. The
owning worker reconstructs both contexts from the same source and retained
decoder snapshot; companion contexts stay out of JSON. The companion must
be a distinct normalized SDR encode rung, and its derived immutable recipe
must share the source, soundtrack selection and video grid with the primary.
Same-node durable reconstruction now restores the catalog context first.
Standalone role fingerprints and wire omissions remain unchanged.

Creation prepares each media role independently and rechecks all cache
objects under sorted build gates. It reserves both videos and optional AAC
as one group before registering any private reader, with every foreground
credit retained for the attachment lifetime. Missing contexts, mismatched
roles and recipe aliases fail explicitly. Existing End and reap ownership
covers all three roles. The existing AAC fixture now includes a three-role
one-credit-short refusal, successful attachment, and full release after reap;
strict-wire coverage checks companion identity and context omission. Pinned
compilation and normal hooks apply; unit execution remains deferred.
Verified master exposure, controlled scheduling and client switching remain
unfinished, so continuous capability is still not advertised.


### 10.49 Verified autonomous master delivery

The existing capability-authenticated master route and typed peer relay now
resolve continuous parents from their owned reader graph. Each actual init
is opened and hash-checked before constructing the exact two-rung AVC family
and shared AAC pairing. Init waits hold no build gates; final verification
uses sorted gates and rechecks source, init identities, parent incarnation,
reader membership and retained admission before publishing. An incomplete
family cannot fall through to an ordinary single-video wrapper.

Bandwidth is a conservative server delivery ceiling, including container
bytes and the shortest planned tail. Video allows three nominal rates plus
two nominal-rate seconds of burst and 256 KiB of container allowance; AAC
allows twice the nominal rate plus 64 KiB of container allowance. Burst and
container allowances are divided by the shortest planned interval. These
are enforced on full objects before production publication and again on
cached child delivery. They are not measured averages or evidence of an
encoder's peak behavior; JIT masters omit average bandwidth. Tail-heavy
plans may advertise a large conservative ceiling and still need ABR
qualification. Oversized objects fail explicitly instead of violating the
advertised budget.

The existing AAC campaign now authors actual master and all child-playlist
verification, stable repeated master bytes, and stale-owner refusal after
End. The manager regression covers exact byte-boundary acceptance/refusal
for video and AAC. Pinned compilation and normal hooks apply; unit execution
remains deferred. Durable family descriptors, controlled scheduling and
production client integration remain unfinished.


### 10.50 Apple warm player and layer ownership

Prepared Apple playback keeps its item in its original player and attaches
that player to a muted staging layer. The inline surface promotes the
already-ready layer synchronously; it never moves the item into another
player. Layer warm-up precedes the final playhead sample and alignment, and
an alignment that falls more than 250 ms behind current playback is refused.
Promotion refuses active or starting PiP and external playback rather than
rebinding those surfaces optimistically; the healthy incumbent stays owned.
The staging player cannot claim external playback. Ordinary external playback
is restored after successful inline frame proof.

Player ownership, periodic observation, item observation, subtitles, audio
controls and current session identity move together. The muted predecessor
keeps its player and layer until proof, follows latest Pause/Play and rate,
and can be promoted back without an item transfer. Rollback fences title,
open, seek and recipe identity while preserving newer transport commands.
Explicit transport changes advance manual retention without reviving an
older quality choice. Predecessor health is sampled before entering the
transition. An absolute 12-second overlap bound releases the second pipeline
even when Pause parks the active-time frame budget.

The existing attempt-fence matrix covers the new rollback scope, and a pure
retention regression covers transport advancement and stale choices.
iOS production/test-source and tvOS production compilation apply without
unit execution. AVPlayerLayer readiness and decoded output remain software
facts; physical display and audible continuity still require device
qualification. The Android warm-surface path remains unfinished.


### 10.51 Android finite prepared overlap

Android's prepared exposure now has the same absolute 12-second dual-pipeline
limit as Apple, independently of its five seconds of active first-frame
observation. Pause and background still park observation; they cannot retain
the predecessor decoder forever while the target has no frame. The existing
rollback and retain-current owner settles expiry. A pure regression covers
paused overlap expiry, active budget preservation and backward-clock samples.
Android production/test-source compilation applies without unit execution.

Warm Android composition still needs an application-owned surface hierarchy.
The [SurfaceView contract](https://developer.android.com/reference/android/view/SurfaceView#getSurfaceControl())
forbids arbitrary transactions on its internal control; only child reparenting
is supported. Directly changing that control's visibility or stacking would
violate the platform contract. The [surface guidance](https://developer.android.com/media/media3/ui/surface)
also requires retaining SurfaceView for full-resolution TV rendering. No
unqualified conversion of all devices to TextureView has been introduced.
Connected Apple devices were inventoried for later qualification; no Android
device was connected to ADB at this point. Native device evidence remains
unfinished.


### 10.52 Catalog provenance and verified family description

Each private video reader now retains its exact catalog candidate identity.
The family verifier returns reusable init-verified media facts; the master
and independently versioned `quality-family` metadata derive from that same
verifier. The bounded metadata names exact candidate, rendition and init IDs,
actual raster/codec/cadence, container-inclusive delivery ceilings, stable
relative playlists and the honest `autonomous_reserved` resource mode. It
cannot invent a candidate for a rung whose provenance was not retained.

The read-only capability route has a typed peer relay and existing response
ownership fences. Ordinary parents answer family absence under their own
response owner; a missing local owner uses bounded reconstruction and keeps
terminal/owner-loss refusals. Legacy start and control JSON remain unchanged.
The existing AAC campaign covers candidate mapping, two verified video rows
and the exact shared soundtrack description. Pinned compilation and normal
hooks apply; unit execution remains deferred. Schedule mutations, durable
family descriptors and production client adoption remain unfinished.


### 10.53 Owner-bound schedule delivery

An independent bounded `quality-schedule` POST and exact-write-authenticated
peer endpoint now connect the durable ledger to the production VOD owner.
The autonomous family remains fully reserved for its attachment; Prepare
creates no extra producer. It records Preparing before waiting, materializes
at most two exact video entries and their shared AAC dependencies without
holding build gates, and verifies actual init, payload hashes and sample
intervals. A preparation refusal retains current playback. Canonical command
receipts remain separate from the current ledger snapshot.

The original append frontier and preparation deadline are durable and cannot
be moved or extended by replay. A fixed 64-owner pool bounds detached cleanup
ownership across HTTP disconnects. Later exchanges settle expired Preparing
rows; cancelled or superseded preparation cannot publish Ready. Scheduled
writes invoke the physical reservation publisher and derive shared AAC pins
in the same CAS. Exact parent lifetime and build guards survive any submitted
Store write until its settlement. Disposal and completed append facts can
still reduce existing reservations after a source or producer failure.

Targeted regressions cover immutable frontiers, owner refusal, HTTP body and
peer-auth bounds, and the actual autonomous campaign from preparation through
shared reservations, lost-append cancellation and named disposal. The correct
campaign name is `shared_audio_vod_reserves_cpu_only_and_publishes_one_audio_track`;
this is the regression for the family metadata added in §10.52 as well.
Pinned all-target compilation and normal hooks apply without unit execution.
This delivers the autonomous-family writer, not controlled cold-rung admission
or production client switching. Durable family reconstruction, shared-consumer
accounting and native qualification remain unfinished.


### 10.54 Independent family creation and common text renditions

Authenticated clients can now request a family through the separate versioned
`/files/{id}/hls/continuous-sessions` route. Its nested ordinary start uses the
existing recipe planner, source/capability validation, durable activation,
placement and atomic three-role admission. Both exact normalized SDR encode
candidates must belong to the same current worker catalog; Original, copy,
HDR and burned-subtitle recipes refuse this incompatible media contract.
Explicit family creation does not depend on a readiness setting or enable a
second Auto policy. Ordinary and Library-channel start JSON remain unchanged;
a missing route on an older server cannot silently discard the family ask.

The response points to the actual multivariant master rather than the silent
video-only root playlist. That master now reuses the existing native text
rendition rules, with one common subtitle group on every verified video rung.
The transform retains exact video/audio identities, budgets, codecs and
rasters; source metadata never substitutes for those facts. Initial native
selection remains in the master query. Caption and strict-envelope regressions
are authored. Pinned compilation and normal hooks apply without unit execution.
Production client adoption, controlled cold-rung behavior, durable family
reconstruction and native qualification remain unfinished.


### 10.55 Rolling readiness for one selection

The autonomous schedule envelope can now request a bounded next append window
for an existing wanted transaction. It verifies the next actual video/AAC
samples and publishes owner readiness without inventing another selection,
advancing the command sequence, or changing scheduled dependencies. A window
cannot also carry a selection command. Every scheduling operation still runs
through physical verification and durable reservation publication. Cancellation,
supersession and owner changes reject late window results.

The real autonomous campaign covers advancing readiness after reservation,
preserving the original intent/sequence and pins, and refusing a renewed window
after lost-append cancellation. Source and normal-hook compilation apply;
unit execution remains deferred. Production append acknowledgements and
presentation integration remain unfinished.


### 10.56 Late transport facts after End

End does not prove that a client's buffered fragments were disposed. The
schedule route now accepts bounded late completed append, presentation,
cancellation and named disposal facts under the exact terminal generation,
owner epoch and attachment. It cannot Prepare, renew readiness or schedule
new media. A distinct SQLite/Hiqlite CAS reducer applies only those operations
and compares the old canonical ledger JSON as well as its revision: even a
forged snapshot cannot introduce terminal dependencies. Ordinary active
reservation writes remain refused after End.

The existing backend contract covers End winning before shared AAC disposal,
wrong-owner refusal, forged-snapshot refusal, exact replay and stale revision.
This closes the acknowledgement race without interpreting End as absence of
client media. Pinned compilation and normal hooks apply without unit execution.
Client disposal and presentation acknowledgements remain unfinished.


### 10.57 Independent client bootstrap

The dedicated family creation response now wraps ordinary playback with the
quality protocol's own durable parent generation, current owner epoch and
schedule/metadata endpoints. It reads the active durable route after
idempotent creation, with bounded storage lookup, and rejects expired, ended
or malformed ownership. This negotiation does not depend on optional legacy
M1 control. Ordinary and Library-channel response JSON remain unchanged.
Retries retain the original start identity when the bootstrap read fails.

The ownership regression covers a route without legacy control, exact endpoint
binding, terminal/expired ownership and JavaScript-unsafe epochs. Source and
normal-hook compilation apply; unit execution remains deferred. Production
web append and presentation integration is the next step.


### 10.58 Production sample provenance inspection

The served web app now includes a bounded, single-track AVC/AAC fMP4 inspector
for the verified family. It reads exact sample clocks, composition offsets,
lengths and payload locations; checks init clocks/raster/configuration, mdat
bounds, overlapping payloads and safe integers; and hashes sample lengths
plus elementary bytes independently of container headers. Invalid parses
cannot replace retained init context. Payload, box and sample counts are
bounded and overlap verification sorts offsets rather than scanning every
earlier sample. This is the provenance helper for the production adapter; it
does not install callbacks or alter playback by itself.

Synthetic regressions cover real sample boundaries, container header changes,
changed elementary payload, signed composition, truncated/out-of-mdat data,
and failed-init context isolation. Syntax and source compilation apply; unit
execution remains deferred. The loader and completed SourceBuffer receipts
still need wiring.


### 10.59 Bounded web schedule protocol

The served continuous protocol helper validates exact family membership,
clocks, identities, bounded ledger dependencies and canonical receipts.
Responses are read as bounded streams under an absolute request timer.
Mutations are serialized; lost acknowledgements retry the identical sequence,
transaction and operation before any newer request can run. A failed pending
exchange remains owned rather than turning uncertainty into cancellation or
absence. Inputs are copied when queued so later caller mutation cannot change
an outstanding command. The queue itself is bounded.

Regressions cover a lost receipt followed by newer work, immutable queued
commands, contradictory append facts and wrong attachment/owner responses.
Syntax and compiler checks apply without unit execution. Loader, completed
append, disposal and decoded-frame observers remain in progress.


### 10.60 Production web family enrollment and append ownership

Cold compatible hls.js starts now negotiate a read-only catalog and a
dedicated family session. The catalog reuses existing worker recipes and pairs
only decoder-compatible normalized SDR encodes from one worker, with distinct
actual rasters. It does not depend on the existing Auto setting or choose an
Auto policy. The existing selected candidate or height owns the primary; the
companion is a bounded adjacent family member. Ordinary, Original, native HLS
and Library-channel paths retain their existing contracts. Unsupported route
responses fall back to ordinary creation.

The hls.js fragment loader withholds progressive bytes and success until init
identity, actual sample clocks/payload/configuration and durable reservation
match. Rolling owner readiness extends one choice. Quality changes select
future video loads on the same player; shared audio stays attached. Completed
SourceBuffer append and removal observations are captured before hls.js can
start its next queued operation. Facts run in completion order even when
hashing or acknowledgements lag. Only actual decoded-frame callbacks with
matching raster and sample time publish presentation, separately from asking
or appending. MediaSource transfer is explicitly not a disposal barrier.
Unexposed aborted video reservations can settle; exposed media retains its
owner until completed removal or full detach.

Compatible continuous control snapshots decline prepared replacement while
retaining ordinary transport/recovery actions. Other recipe changes still
use the prepared path. Failed optional readiness restores future incumbent
scheduling while retaining older media facts. LAN HTTP clients have a bounded
software SHA-256 fallback; sample fingerprints include each timestamp,
duration, length, elementary payload and decoder configuration.

Regressions are authored for withheld loader data, append-versus-presentation,
failed append, same-player quality selection, detach/transfer distinction,
cryptographic fallback and action negotiation. Pinned all-target compilation
and normal hooks apply; unit execution stays deferred. Browser/media-device
qualification, lost-ack reconciliation across End, controlled cold-rung
scheduling, shared-cache consumer accounting and native adapters remain
unfinished. This implements the autonomous two-rung web path in source; it
does not claim physical audiovisual qualification.


### 10.61 Reconcile lost reservations under durable End

The schedule route now permits a bounded read of an existing ledger under
the exact terminal parent, owner epoch and client attachment. Its explicit
terminal marker proves durable End; the read neither creates a ledger nor
reduces any dependency. Active responses omit this additive marker. Late
Prepare, window and Scheduled operations remain refused.

After actual MediaSource detach, the web adapter first recovers any pending
canonical acknowledgement. If End has overtaken it, a validated terminal
snapshot discovers the reservations that actually landed. Cleanup commands
use a sequence above both durable acceptance and the uncertain request, so
a late fact cannot overtake disposal. An active snapshot cannot clear the
uncertainty. Named video and shared AAC disposal then uses the late-fact path
from §10.56. Owner changes still refuse stale cleanup; they are not absence
evidence. Regressions cover lost reservation acknowledgement, false active
proof, read-only retained pins, wrong attachment and refused post-End scheduling.
Pinned source and normal-hook compilation apply without unit execution.


### 10.62 Sustained receipts fit the existing bounds

Canonical acknowledgements now retain accepted transaction metadata, while
current media facts live once in the ledger. Durable replay stores the exact
operation and accepted metadata with the ledger's fenced identity, rather
than duplicating identity and accumulated media arrays per command. Exact
replay after later disposal still returns the original acknowledgement;
changed operations at the same sequence still conflict. Epoch adoption clears
replay authority as before. Clients read current pins from the ledger.

The web adapter reports the first presented frame once per transaction and
batches subsequent actual completed video appends in pairs. Removal facts
are captured at updateend, then sent in batches of four or after ten seconds.
Pending append facts settle before disposal. A seek reloading an already
removed object and a quality change flush pending evidence before scheduling
new bytes. Detach uses its actual absence barrier and clears pending timers.
No timestamp, raster, append or AAC disposal evidence is inferred by batching.

A regression models 300 rolling four-second windows with video and AAC,
durable roundtrips, canonical lost acknowledgements and conflicting replays
under the unchanged 90-second, 128-receipt and 128 KiB bounds. Web regressions
cover batching, first presentation and disposal-before-reload ordering.
Pinned compilation and normal hooks apply; these tests are authored and
remain deferred until the final review and fast lane.


### 10.63 Android keeps application-owned warm video outputs

Android API 35 and newer now stage the successor on its own SurfaceControl
child beneath the existing PlayerView SurfaceView. The SurfaceView's control
is used only as a parent; visibility, geometry and lifetime changes apply to
application-owned children. PlayerView receives a presentation delegate for
tracks and cues, so changing its player does not rebind either decoder output.
The two-output bound applies across preparation, promotion and rollback.

Actual output-specific rendered-frame evidence and sample time must match
the parked rendezvous before promotion. A visibility transaction's presented
callback then settles the warm commit. A hidden rendered frame, an old seek,
a removed output, or a later rollback cannot satisfy that receipt. The
predecessor keeps its Surface until settlement; rollback changes visibility
on the retained output. Sample pixel aspect ratio survives geometry changes.
Surface destruction drains owned controls, clears decoder bindings and
invalidates outstanding exposure receipts. Release and failed preparation
also drain owned controls. Existing pause, transport and finite physical
12-second overlap ownership still apply.

The platform boundary is an actual API dependency, not qualification status:
[transaction completion](https://developer.android.com/reference/android/view/SurfaceControl.Transaction#addTransactionCompletedListener(java.util.concurrent.Executor,%20java.util.function.Consumer))
reports presentation starting at API 35. A committed callback only reports
readiness for presentation. Older systems retain their ordinary handoff;
this implementation makes no continuity claim for that path. The
[SurfaceView parent contract](https://developer.android.com/reference/android/view/SurfaceView#getSurfaceControl())
forbids mutating the SurfaceView's own control. Physical screen, audio,
HDR/tunneling, PiP and older-Android qualification remain open.

Production and regression-source compilation passed. Authored receipt
regressions cover hidden rendering, rollback overtaking exposure, seek and
surface recreation, stale callbacks and the two-output bound. Unit execution
remains deferred until final main-readiness review and the fast lane.


### 10.64 Shared cache dependencies keep each consumer's authority

The existing SQLite/replicated query already deduplicates physical interval
JSON while retaining each parent's separate ledger. Typed dependency decoding
now also deduplicates equivalent field order and refuses contradictory facts
for one immutable artifact. An unknown or conflicting dependency remains a
retention refusal, never permission to evict. No consumer's disposal can
release another consumer's reservation.

A cross-backend regression publishes two independent parent video/AAC ledgers,
checks one physical dependency per artifact, disposes each consumer in turn,
and verifies the shared bytes stay reserved until both settle. The existing
private reader and retained-admission ownership remains in place. Physical
consumer accounting is implemented; pressure and lifecycle qualification
still remain. A typed decoder regression covers duplicate and contradictory
artifact facts. Pinned all-target compilation applies without unit execution.

Android warm exposure additionally checks a valid present fence without
blocking the application looper, closes every acquired fence, and bounds
pending observation by the same physical overlap allowance. An invalid fence
uses the platform's completed-transaction receipt on devices that do not
supply present fences. No committed-only callback is accepted as presentation.


### 10.65 Verified family proof survives durable parent restoration

Before master or family metadata exposure, the owner now binds a strict
32 KiB-bounded description into the existing durable parent recipe. It names
the exact candidate/rendition/init mapping, raster, AVC/AAC codecs, rational
grid, playlists and conservative delivery ceilings. The Store write requires
that exact active generation, owner epoch and unexpired lease, and that both
advertised candidates match the recipe's primary and companion. An existing
description can replay exactly; it can never be replaced by different media.
This uses the existing recipe column and requires no schema migration.

Source, capabilities, intent and worker recipes remain unchanged JSON values.
The proof does not renew playback or allocate capacity. It is omitted from
ordinary requests, does not change intent fingerprints, and is removed from
private companion/AAC worker recipes. Restored parent requests retain it and
rebuild catalog contexts as before; actual verified exposure must reproduce
the same proof. Changed init, membership or delivery facts refuse exposure
instead of reinterpreting the old family authority. End and owner changes
fence the write. Header/body ownership still revalidates the response owner.

A cross-backend regression covers owner/epoch refusal, exact replay, changed
init and candidate refusal, durable roundtrip, source/intent preservation and
post-End refusal. Pinned all-target compilation includes both Store backends.
Unit execution remains deferred. Controlled cold-rung admission and native
continuous adapters remain unfinished; this closes the autonomous family's
durable description path, not physical-media qualification.


### 10.66 Integrate current main without reusing shipped migration numbers

Main through `0f71852bc` is integrated. Its result lookup, preparation index
and Dolby Vision request provenance migrations retain their published order.
The unpublished quality cancellation and continuous ledger migrations follow
as SQLite v91/v92 and replicated v69/v70. The migration-chain assertions name
both new predecessors, and independent web control regressions are retained.
Pinned workspace/all-target compilation checks the integrated source; unit
execution remains deferred to final review and the fast lane. Controlled and
native integration and physical qualification remain unfinished.


### 10.67 Production continuity evidence belongs to playback-lab

The existing `scripts/playback-lab` now has a `continuous` suite. It exercises
the shipped player and daemon, requires VOD and one session, and records weak
identities for the actual element, Hls, MediaSource and video/audio buffers.
Completed buffer removals are observed at updateend, with error/abort refusal;
normal eviction behind the playhead is allowed, while removal of future media
or a replaced buffer fails the continuous contract. Truncated removal evidence
also fails. The target needs a fresh durable Presented receipt inside an
actual appended interval and the independently decoded target raster.

The suite performs twenty alternating 720/1080 selections. Its opt-in
25-minute SDR fixture leaves room for the existing sixty-second forward buffer;
qualification does not shorten that buffer or flush it to make switches look
fast. Each selection may wait up to ninety seconds for future media. Existing
video-gap, clock, runway and reopen scoring still applies. Shared audio-buffer
identity is recorded, but physical audio output remains a separate evidence
requirement. The prototype remains historical feasibility evidence.

```bash
scripts/playback-lab run --suite continuous --browser chrome \
  --server target/debug/plurxd --json target/playback-lab/reports/continuous-chrome.json
# Repeat with Firefox; retain Safari/native API limitations separately.
```

The suite and observer/scorer regressions are authored and syntax-checked;
no unit execution or twenty-switch production qualification is claimed yet.
Controlled cold-rung ownership and native adapters remain unfinished.


### 10.68 Apple warm promotion verifies the post-seek decoded sample

A hidden AVPlayerLayer's readiness can describe the frame from before an
alignment seek. Apple preparation now attaches an item-specific video output
when constructing the successor. After alignment, promotion requires a real
pixel buffer with a finite item-local display time within 250 ms of the
rendezvous and a nonempty raster, under the same item/player/viewer lifecycle
fences. The incumbent stays visible throughout this bounded check.

Warm promotion retains that exact video output for the successor's ordinary
seek and first-frame observation; it does not install a new decoder sample
observer at exposure. Discard removes the staged output and its delegate.
Stale samples, failed seeks, backgrounding and ownership changes retain the
incumbent. This improves the pre-exposure proof; it does not turn pixel-buffer
availability into a physical-display or audio-output acknowledgement.

Production and test-source iOS compilation and production tvOS compilation
passed. The authored rendezvous regression covers exact/tolerance-edge times,
stale/nonfinite timestamps and missing rasters. Unit execution remains
deferred. Device audiovisual qualification and native continuous adapters
remain open.


### 10.69 Production startup exposes the replicated placeholder contract

The isolated Chrome production probe completed fixture indexing but could not
create playback: the maintenance query introduced `$6` before `$5`, which the
replicated Store correctly refuses before I/O. This is a failed integration
receipt, not continuity evidence. The same inspection found first-appearance
ordering mistakes in cancellation settlement and verified family binding.

All three statements now introduce placeholders in order with their bindings
reordered accordingly. The common family statement also uses that binding
order in SQLite, where `$N` is a named parameter rather than a numeric index.
The existing placeholder census now includes the shared family, cancellation
and ledger SQL constants so those statements cannot escape the final fast
lane. Owner, time, cancellation and immutable media predicates are preserved.

Pinned compilation and the normal hook apply before repeating the isolated
handoff probe. Unit execution remains deferred. Retain the failed production
receipt at `target/playback-lab/reports/continuous-chrome-partial-before-sql.json`; it
contains no successful playback or native qualification claim.


### 10.70 Terminal shared-ledger SQL uses the same binding contract

The follow-through inspection of the newly censused shared constants found
one additional named-parameter ordering mistake in the post-End ledger write.
That statement and both Store callers now bind owner, epoch, revision, JSON,
time, generation, attachment and old JSON in their first-appearance order.
The exact prior-ledger comparison and terminal owner predicates remain intact;
this cannot create a reservation after End. Existing cross-backend late-fact
regressions and the expanded placeholder census cover the landing candidate.
Pinned all-target compilation applies without executing the unit lane.


### 10.71 Isolated Linux runtime for production browser qualification

The repeated macOS probe completed fixture indexing but refused normalized
continuous preparation because production decoder identity deliberately accepts
only a self-contained Linux ELF. The macOS FFprobe is not that artifact; no
identity or geometry check was relaxed. The failed receipt is retained as
`target/playback-lab/reports/continuous-chrome-partial-macos-probe.json`.

The documented deploy key authorizes `pjunod` on lab3. An isolated temporary
source extraction there receives `git archive` of committed `cd9bb38ad`, never
Git history or repository credentials. Its verified compiler is Rust 1.97.1
`8bab26f4f`. A static FFprobe is copied from the existing daemon image through
a stopped disposable container; no running service or production data changes.
The build uses two jobs and no debug information to bound temporary resources.
The synthetic 210-second fixture supports an initial two-handoff investigation
only; the full twenty-switch and physical audiovisual qualification remain open.

The existing playback lab remains the acceptance oracle. A temporary launcher
uses its server dependency injection to own a remote daemon, isolated data and
three ephemeral listeners, with Chrome on the Mac connected through an SSH
tunnel. Its bootstrap uses the same setup, scan and index API sequence. No
unit suite has run; final review and the single-pass fast lane remain deferred.


### 10.72 Production AVC emits its required explicit color record

The isolated Linux probe indexed the fixture and created the continuous parent,
but family verification refused the AVC init because FFmpeg inherited missing
source color tags. The continuous envelope already promises limited-range
BT.709 SDR and verifies that exact `nclx` record; its VOD encoder now explicitly
sets primaries, transfer, matrix and range on the output. Ordinary VOD recipes
retain their existing arguments. This sets output signaling, not a new color
conversion or evidence for arbitrary source color layouts.

The continuous semantic fingerprint advances to `continuous-avc-high50-bt709-v2`
so old material cannot share the changed immutable encode recipe. The existing
VOD argument regression now requires all four scoped output values and their
absence from the ordinary recipe. The strict media verifier is unchanged.
The failed Linux receipt remains `continuous-chrome-partial-linux.json`; it
contains no successful continuity claim. Source compilation and the tracked
hook precede a new exact-source production probe; unit execution is deferred.


### 10.73 Empty-moov color metadata needs frame values and explicit emission

The exact v2 production probe still failed the strict color check. Inspection
of its actual immutable init bytes confirmed the box was absent. A bounded
one-second Linux FFmpeg 8.0.1 experiment separated three cases: output codec
color flags alone omitted `colr`; adding `write_colr` emitted unspecified
primaries/transfer (`2/2/1`); adding explicit output-frame `setparams` produced
the required limited-range BT.709 `nclx` (`1/1/1`, range flag zero).

Continuous VOD now applies both the frame metadata and the muxer presence flag,
with the semantic fingerprint advanced to `continuous-avc-high50-bt709-colr-v3`.
Ordinary VOD arguments are unchanged. This is explicit signaling for the
existing SDR envelope, not qualification of other color layouts. The authored
regression requires frame values and box emission together. The failed v2
production receipt is retained as `continuous-chrome-partial-linux-color.json`.
No unit execution or successful continuity claim follows from this experiment.


### 10.74 Controlled families reacquire cold video work under the parent

The continuous create route now distinguishes an explicitly controlled loader
from an autonomous engine. hls.js requests the controlled mode. The durable
family descriptor retains its exact immutable two-rung graph and init proof;
a cold video child may release its own admission without withdrawing a URI
or changing family identity. Autonomous masters retain all advertised credits.

Parent control readers and cold child readers keep their identities but create
neither background encode demand nor eviction windows. Accepted control still
updates them, and another viewer's active reader continues to drive shared
work. A selected cold target reacquires only its video and existing AAC group
under sorted media gates, the parent lifecycle and the original preparation
deadline. Optional cold admission is speculative. It restores the same child
reader before actual two-segment readiness and durable reservation publication.

Pending preparation keeps incumbent demand. Once the latest noncancelled
Scheduled promise accepts future loading, old producer demand is released
while immutable child identity, loaded media and committed Store pins remain.
The worker independently retains its credit until confirmed reap; another
active reader keeps shared work alive. Settlement rereads the durable ledger
under the lifecycle so a stale response cannot retire a newer accepted intent.
This source implementation still needs measured cleanup, pressure, cold seek
and cancellation qualification; no physical timing result is claimed.

The v3 color probe passed family verification and attached to the shipped
continuous master, then failed before a presented frame with a JavaScript
stack-overflow observation. Its failed receipt is retained as
`continuous-chrome-partial-linux-colr.json`. A repeated debugger-assisted probe
retained the same failure but captured no exception pause. The existing lab
now retains the adapter's bounded error stack to locate the actual recursive
call without changing scoring or publishing credentials. The controlled
regressions cover passive-reader fairness, future-load retirement without
disposing incumbent facts, and strict metadata in both delivery modes. Their
source is compiled; execution remains deferred to the final fast lane.


### 10.75 Normal buffering fits the interval bound

The ordinary web buffer policy retains up to 60 seconds ahead and 30 seconds
behind. With independent two-second video and AAC artifacts this is about 90
physical intervals, before a pending join. The previous 64-interval limit
could refuse ordinary healthy playback even when the byte budget was ample.
The common ledger, web receipt validator and provenance map now allow 128
intervals. The 256 MiB pin ceiling, bounded encoded ledger, transaction count
and receipt horizon remain in force; buffer lengths are unchanged.

Authored Rust and web regressions retain 45 video and 45 audio intervals and
require over-capacity refusal without losing live pins. They await the final
fast lane. The exact-source production probe of the preceding committed
controlled implementation is running separately; it remains partial evidence.


### 10.76 hls.js loader destruction does not emit another abort

The exact controlled production probe captured the first-frame RangeError:
our loader's destruction called abort, whose hls.js callback reset and
redestroyed that same loader recursively. Destruction now marks the wrapper
closed and calls the base loader's silent destruction directly. Explicit
abort is idempotent and still sends its single transport notification.

The authored adapter regression models hls.js abort callback re-entry and
requires one abort, one destruction, and silent normal destruction. The
failed production receipt is `continuous-chrome-partial-linux-controlled.json`.
Its stack identifies the cause; it does not qualify first-frame playback. The
fixed committed candidate will receive a fresh isolated production probe.


### 10.77 Outgoing callbacks cannot authorize against the target intent

The committed loader fix produced the first real continuous frame. The first
quality selection then retained an outgoing fragment callback after its loader
was aborted; authorization ran against the newer wanted rung and reported an
unreserved superseded load. Both callback entry and its serialized work now
check the loader's closure before inspecting or reserving bytes. Aborted work
cannot publish an error into the current stream. Future level selection is
installed before abort callbacks can synchronously retry outgoing work.
The authored regression requires outgoing payload privacy and no later
protocol request or current-stream error.

That partial probe remains failed as `continuous-chrome-partial-linux-loader.json`.
It also exposed the lab's dependence on a bounded console tail for counting
session births. Qualification now reads the durable VOD lifecycle stream,
scoped by exact file identity and case start. Replacement attachments count
even if the public session identity repeats; a truncated or unavailable
stream fails qualification. The census regression preserves large file IDs
and rejects incomplete evidence. The normal-buffer 25-minute fixture was
generated once on Linux with two encoder threads. Firefox 157.0 and signed
geckodriver 0.37.1 are staged in an owned temporary folder for qualification.
Unit execution remains deferred until the final adversarial review.


### 10.78 AAC starts select a window that actually covers them

A bounded debugger replay captured the missing pins directly: an AAC fragment
started at tick 192512 on its 48000 Hz clock, while the reused video readiness
ended at tick 96 on its 24 Hz clock. Selecting the preceding video entry let
that old window satisfy the membership check without covering the requested
audio. The adapter now selects the video entry containing the actual AAC start.
The owner's existing two-entry rational projection supplies all crossing audio
artifacts; only its returned immutable hash permits delivery.

The authored regression loads a separate AAC init and an AAC fragment whose
start lies just beyond the old video window. It requires a new forward window
and the real audio pin before payload delivery. The original failed full run
is `continuous-chrome-full-linux-race.json`; its durable census correctly
counted three attachments after recovery. The diagnostic replay and bounded
interval captures are retained separately and cannot qualify continuity.

### 10.79 Native overlap keeps the original pipeline construction clock

Apple and Android no longer restart the 12-second physical overlap budget at
exposure. Both first-frame budgets carry the successor's original construction
clock, including time spent preparing and aligning. Pause still parks active
frame observation but consumes physical overlap. Android checks the deadline
before rendezvous exposure; Apple bounds both its initial staging seek and
commit alignment by the remaining overlap, cancels timed-out pending seeks,
and checks the same remainder while obtaining decoded post-seek output.

Authored regressions start exposure after 11 seconds of preparation and require
only one remaining second even under Pause; an already exhausted deadline stays
exhausted. iOS production and test sources, tvOS production, and Android
production and test sources compile. No unit execution or physical device
qualification is claimed. The public Apple SDK and official documentation
([variant preferences](https://developer.apple.com/documentation/avfoundation/avplayeritem/variantpreferences)
and [maximum resolution](https://developer.apple.com/documentation/avfoundation/avplayeritem/preferredmaximumresolution))
still expose preferences rather than exact manual variant selection; the existing warm prepared path preserves exact
manual semantics. [Android's exact track overrides](https://developer.android.com/media/media3/exoplayer/track-selection)
need matching runtime groups and device adaptation evidence before a continuous adapter can claim support.


### 10.80 Current main test fixes integrate without changing production behavior

Main advanced to `c63859963`: concurrent pretranscode claims now select by job
identity, cleanup-gate assertions no longer depend on scheduler order, and the
rolling producer fixture accounts for removed task/timer ownership. These
three test files merged cleanly into this branch. The combined pinned all-target
source compilation passed; no unit suite ran.

The production Chrome replay currently uses the preceding committed candidate
`6309c5d70` and remains diagnostic until its series completes. Although this
integration changes no production source, final qualification must identify the
actual landing tree. The standing user workflow defers unit execution until
main readiness and adversarial review, retains each passing fast-lane test,
and reruns only failed tests. That overrides the older document's whole-suite
retry convention; no passing qualification receipt is fabricated for a new tree.


### 10.81 Logical fragment abort releases hls.js loading state

The AAC-corrected replay no longer reported missing pins but stalled after
selection. Inspection of the vendored hls.js abort handling identified a
separate boundary: it resets fragment loading only when `stats.aborted` is
true. The underlying XHR sets that flag only while its network request is
unfinished. Our wrapper can still be waiting on durable authorization after
the XHR reaches done, so aborting that logical fragment emitted an abort
callback with false network stats and left the controller in `FRAG_LOADING`.

Explicit wrapper abort now marks the logical stats before delegating the
transport notification. Normal successful destruction stays silent and does
not mark successful fragments aborted. The authored regression queues a
completed network payload behind selection and models hls.js's stats-based
loading reset, requiring Idle and no outgoing exposure or current error.
The failed receipt is `continuous-chrome-full-linux-aac.json`; it is retained
without a continuity claim. Final replay will use the current integrated tree.


### 10.82 Reservation bursts have independent bounded admission

The exact `6462b41e3` diagnostic replay captured HTTP 429 before its first
selection completed: reservation windows, Scheduled, Appended and Presented
facts shared the eight-per-second manual control budget. Immediate retries
hit the same window; loading stopped and recovery replaced the attachment.
The retained receipt and ledger capture are failed diagnostic evidence.

Quality scheduling now has a separate 32-per-second session budget, a
512-per-second global budget and the existing bounded map and 64-owner pool.
Admission precedes route lookup. Manual controls retain their own eight-request
budget. Rate refusal carries Retry-After; the client waits up to one second
before its one identical retry, preserving sequence and pending ownership.
Authored regressions cover isolated budgets, global spray refusal and the
ordered delayed retry. They await the final fast lane; no unit execution is
claimed. Browser replay remains required on the committed candidate.


### 10.83 Native readiness and track loading cannot extend physical overlap

Android's pre-metadata poll still allowed the old 20-second readiness limit.
It now uses the earlier physical limit and arms an item-bound deadline job
at construction, independently of metadata callbacks or the one-second poll.
Release and promotion cancel that job; exposure inherits the original clock.

Apple's post-promotion audio/subtitle asset loading could suspend before the
first-frame budget check. Reconciliation now waits only for the original
remaining overlap, cancels its task and routes timeout through existing warm
rollback. Late cancellation-ignoring asset results cannot apply tracks or
start the next reconciliation stage. The authored ownership regression
suspends audio preparation, cancels it, then releases its late result and
requires zero audio commits or subtitle preparations. iOS production and test
sources and Android production and test sources compile; unit execution and
physical qualification remain deferred.

The status page was condensed to current milestone rows. Historical CQ0
mechanics remain explicitly separate from failed production replay receipts.


### 10.84 Continuous quality does not dispatch a legacy prepared successor

The local-client diagnostic checked installation at startup but login then
reloaded and discarded that replacement. Its actual playback therefore used
the existing `6462b41e3` server and client. Both selections reached actual target
presentation on the same element, Hls instance, MediaSource and buffers with
no removals. The run remains failed: its first gap was 516.7 ms and the durable
census counted two VOD attachments. This older-source run cannot qualify the
landing tree. Both attempted local replacements remain failed diagnostic
evidence; neither proves the new delayed retry. The diagnostic now reinstalls
the client after every reload and records active-code identity in each sample.

Read-only inspection of the isolated database confirmed the extra attachment
was an active ordinary recipe with one legacy preparation row, alongside the
controlled family parent. Ordinary control's SelectionChange dispatcher now
recognizes verified controlled-family video intent and leaves it to the
rendition ledger. Other recipe axes, out-of-family choices and planned
relocation retain their existing owner. The authored route regression requires
no staging response, pending candidate or durable prepared successor, while
out-of-family height and audio changes retain the legacy path.

Apple's final layer-readiness wait also uses the original remaining overlap,
rather than another fresh four-second allowance. Pinned all-target source
compilation and iOS production/test compilation passed. Exact-tree replay
remains required. Source transfer to lab3 is pending explicit destination
authorization requested after automatic approval review rejected it; no new
private source was sent there. Unit execution stays deferred until final review.


### 10.85 Final handoff alignment uses successor frame cadence

Web exposure now compares the decoded incumbent and successor media PTS in
film time, projecting to the incumbent's expected display time using the
actual playback rate. Adjacent callback PTS and presented-frame counts derive
one frame's duration even when callbacks skip frames. Missing cadence,
non-advancing timestamps or differing player rates cannot establish alignment.
The earlier 250 ms seek heuristic remains a coarse preparation aid; it no
longer earns final exposure. A regression covers 24 fps, skipped callbacks,
a stale picture inside the old quarter-second allowance and rate projection.

Apple loads the actual successor asset track's minimum frame duration within
the original physical overlap deadline. Decoded post-seek alignment, incumbent
position revalidation and first-frame acceptance use that interval. Unknown
cadence retains the incumbent; it does not invent a frame rate. Android's
owned warm output records frame duration from the rendered Media3 format and
compares its frame PTS with the film rendezvous mapped into successor time,
rather than checking against the successor's own playhead with 250 ms slack.
Unknown format cadence cannot establish alignment. Raster readiness remains
separate from the frame alignment receipt.

Pinned iOS production and test-source compilation, tvOS production compilation
and Android production and test-source compilation passed. JavaScript syntax
passed. The focused regressions are authored and unexecuted, following the
user's final-review-first fast lane. These changes do not establish physical
display or audio continuity. Apple's incumbent comparison still uses its item
clock; Android's older single-surface fallback and the native continuous
adapter still require their remaining work and device qualification.

### 10.86 Diagnostic asset identity survives navigation

The attempted reinstall-after-reload diagnostic also sampled the older retry
implementation during playback: CDP's reload returned while the old document
was still complete, so replacement could precede the actual navigation. Its
failed receipt is retained with an explicit source-attribution correction.
The diagnostic now fulfills only its owned Chrome tab's continuous-quality
script request with the local committed asset. No repository source goes to
the Linux host. All 133 sampled states in this run identified the delayed
retry code as active, with one intercepted asset response.

This mixed-source run uses the unchanged `6462b41e3` Linux daemon and the local
`be001d003` client asset. It remains failed: the first target presented, the
second selection did not commit, the durable census counted two attachments
and a final schedule request returned 503. It does not qualify the isolated
rate-budget server fix or the legacy-dispatch ownership correction. Exact
candidate replay remains pending the requested source-transfer authorization.
Earlier attempted local-client receipts preserve their original metrics and
claims, with the correction recorded alongside them rather than becoming
successful evidence.


### 10.87 Apple parks at a future rendezvous rather than chasing seek latency

A one-frame acceptance check against the playhead sampled before seeking can
refuse an otherwise usable successor whenever seek latency exceeds one frame.
Apple now parks one wall-second ahead, expressed in media time using the
viewer's rate, proves the parked decoded frame, and waits for the incumbent
to reach that film instant. The eight-millisecond observation loop ends at the
original overlap deadline or the existing alignment bound. Pause, background,
rate change, stale ownership or passing the frame window retains the incumbent.
There is no new overlap clock and no seek of the visible player.

The authored rendezvous regression covers the future lead, unchanged item
origin, negative lead and overflow. Inspection also corrected a fixture edit
that had accidentally changed a rejected 8.251-second sample into 8 + 1/241;
this was found during source review, before unit execution. The rejected
sample is now 8.05 seconds for a 24 fps boundary. iOS production/test-source
compilation passed; physical timing remains unmeasured.

Pinned Media3 1.10.1 source inspection identified a separate Android design
constraint: `HlsSampleStreamWrapper.selectTracks` resets buffered media when
the primary selection object changes. Replacing public track overrides alone
cannot prove future-load continuity. The native adapter needs one retained
selection object whose chosen index changes internally; queue retention and
physical disposal still need integration. The inspected implementation is
[the pinned upstream source](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer_hls/src/main/java/androidx/media3/exoplayer/hls/HlsSampleStreamWrapper.java).


A fresh isolated native Safari probe on October 2 also timed out creating its
WebDriver session (`Safari POST /session`, 15-second deadline). Its own driver
and local HTTP server were closed. The failed receipt remains
`safari-native-autonomous-blocked.json`; no native media or switch evidence
was obtained, and no lock-state diagnosis is inferred from that timeout.
The future-rendezvous iOS production/test-source and tvOS production builds
both passed. No unit test was executed.


### 10.88 Android preserves the metadata named by its first-render event

The renderer thread can submit several frame metadata callbacks before the
application looper receives its first-render event. The pending slot now keeps
the first valid frame until explicit seek/output invalidation, so later queued
metadata cannot replace the picture used by alignment. The authored regression
queues a later frame before render settlement and requires the original PTS,
then checks seek invalidation and a fresh frame. Android production and test
sources compile; unit execution remains deferred.

This concerns the ordinary renderer metadata path. Pinned Media3's tunneled
buffer callback does not invoke the standard frame-metadata listener, so TV
PTS proof still needs its renderer integration. It is not claimed from a
format change or the first-frame event alone. The inspected paths are in
[the pinned video renderer](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer/src/main/java/androidx/media3/exoplayer/video/MediaCodecVideoRenderer.java).
Physical-device and audible/display qualification remain outstanding.


### 10.89 Tunneled Android rendering supplies its actual frame timestamp

Finite and prepared players now use a narrow subclass of the pinned codec
video renderer. Its tunneled hardware callback resolves the decoded format
for that timestamp, subtracts the renderer's stream offset and sends the
item-local frame metadata before the usual first-render event is posted.
The ordinary metadata path stays with Media3. Unset, negative, end-of-stream
and overflowed timestamps cannot satisfy alignment. The authored regression
maps a large codec offset into the same one-frame boundary as ordinary output.

The factory preserves the inspected 1.10.1 defaults: codec adapter, decoder
selection/fallback, joining allowance, 50-frame dropped-frame reporting,
AV1 dependency parsing, late-input threshold, duration scheduling and TV
tunneling. Audio/text construction remains inherited. Explicit extension
renderer configuration keeps its existing factory path; the application
currently requests the bundled codec renderer. No new decoder or permanent
audio graph is added. Android production and test-source compilation passed.
This is implemented timestamp integration, not physical presentation proof.
No phone/TV appears in ADB or its mDNS inventory; device qualification remains.


### 10.90 Android rendezvous waits for decoded readiness and stays live after a miss

Seek completion and contiguous buffered media can precede the parked output's
first-render callback. Warm-output rendezvous readiness now requires that
actual output frame at the intended film instant. Once ready, the meeting
window is bounded by its decoded frame duration rather than the older
quarter-second scheduling allowance. The final check reads the incumbent
again. A refused final check leaves the bounded rendezvous coroutine running,
so it can observe or repark instead of leaving the preparation idle until its
overlap deadline. The original physical deadline still bounds every attempt.

Authored regressions distinguish an early observation, an accepted one-frame
arrival and a 100 ms miss at 24 fps, and reject invalid cadence. Android
production and test-source compilation passed (`compileDebugKotlin` and
`compileDebugUnitTestKotlin`, 13 seconds). No unit test was executed. This
repairs the prepared path; the continuous adapter and physical qualification
remain unfinished.


### 10.91 Android converts rendezvous seek latency into the incumbent's film clock

The measured seek duration is wall time. The old repark calculation added it
to a film-time lead without applying playback rate, so a fast incumbent could
outrun every attempt despite a usable decoder. The initial estimate and the
observed seek duration plus margin now become film distance at the current
rate. Paused or invalid rates use the ordinary parked estimate; calculation
saturates rather than wrapping near the timeline bound. The controller keeps
the same physical overlap deadline and bounded repark count.

The authored clock-model regressions cover 0.5x, 2x and 8x delayed seeks, a
fixed wall-time estimate across rates, saturation and bounded failure beyond
the supported lead calculation. Android production and final regression
sources compile. Unit execution remains deferred until the final review;
physical timing and the continuous adapter remain outstanding.


### 10.92 Android transaction foundation — compiled, not yet enrolled

The native adapter now has a version-one receipt validator, bounded serialized
exchange owner and profile-bound HTTP transport. The owner retains uncertain
requests across failed acknowledgements and coroutine cancellation, replays
identical wire data before newer intent, and bounds queued exchanges at 32.
Rate-limited retries wait at most one second. Only durable End proof permits
terminal reconciliation. Incoming identities, sequences, revisions, intervals,
transaction collections, shared-audio pins, total pin count and byte sum are
validated before advancing state. String booleans and unsafe integers cannot
stand in for protocol values. Family binding verifies the two-to-eight-rung
AVC clock and raster graph, playlist paths and optional shared AAC metadata.

The HTTP client captures the creating profile, checks the exact same-origin
schedule path, rejects redirects, bounds both response and request bytes, has
a fourteen-second call deadline, rejects malformed UTF-8 and cancels its owned
calls on close. Authored regressions cover lost acknowledgement ordering,
cancellation, delayed rate limits, foreign and malformed receipts, terminal
proof, family binding and cross-transaction reservation bounds. Compilation
of production and test sources is the evidence here; unit execution is
still deferred. These foundations do not enroll playback by themselves.
The retained track-selection, reserved data source, accepted-sample ownership
and disposal integration remain required before native enrollment is wired.
No new feature switch or readiness gate was introduced.

Pinned Media3 exposes the HLS extractor output and the actual public
`SampleQueue` indices. A metadata callback can be rejected by the queue;
therefore append proof needs the accepted write-index change, observed under
its monitor rather than an unsynchronized UI poll. Front indices establish
queue retirement, but cannot establish release of decoder or audio-sink
ownership. The adapter must combine real queue lifetime with actual renderer
and sink observations, and fence queue resets and reused extractors. These
are implementation constraints, not qualified native playback evidence.
The inspected implementation is
[SampleQueue 1.10.1](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer/src/main/java/androidx/media3/exoplayer/source/SampleQueue.java).


### 10.93 Android retains its selection object and publishes only reserved intent

The native selection component matches actual AVC track-group formats to the
frozen family and caches one selection object for unchanged supported indices
and type. Future-load intent is published from the owning protocol's accepted
latest transaction only when an undisposed reservation covers the requested
frontier. Preparing, cancelled, superseded, unreserved or conflicting intent
cannot replace the published choice. The selected index accounts for Media3's
bitrate ordering; source track indices are not assumed to be selection indices.

The component retains queued chunks, declines automatic load cancellation and
never excludes a track to select an unreserved substitute. Ordinary periods
use the existing adaptive factory. A controlled period without a verified,
reserved group refuses instead of falling through to an independent ABR
owner; enrollment must handle that refusal before adoption. Existing native
Auto remains the quality-policy owner. The component is not yet connected to
runtime enrollment: reserved loads, actual accepted-sample ownership, disposal
and optional-failure retention still need integration.

Authored regressions cover the real selection-index reorder, stable instance
reuse, reservation-before-selection, an interval boundary, stale/unknown
choices and supported-definition changes. Production and regression sources
compile. Unit execution and physical buffer-retention proof remain deferred.


### 10.94 Android verifies reserved media bytes before extraction

The native media verifier resolves resources under the captured same-origin
session parent, checks rendition and init paths against the immutable family,
and bounds every payload at 16 MiB. Initialization bytes must hash to their
exact descriptor identity. Fragment bytes must match an accepted, undisposed
reservation by hash, rendition, timescale and length. Video fragment numbers
also bind to the declared rational-grid interval, including a shorter tail;
frontier arithmetic refuses overflow. Every matching transaction owner is
retained for the future append/disposal observer rather than arbitrarily
crediting one when the same artifact has several owners.

The server already verifies the reserved fragment's actual fMP4 sample grid
before publishing that hash; matching the bytes preserves that provenance.
This verifier does not establish queue acceptance or rendered presentation.
The loader must still reserve before a cold request, fence its attachment,
reject foreign requests within its bound media source, and connect actual
sample/decoder/sink ownership. Authored component regressions cover init and
fragment byte changes, missing and disposed pins, foreign identities, segment
interval mismatch, payload bounds and overflowing frontiers. Production and
test sources compile; unit execution remains deferred. Native enrollment is
still not connected.


### 10.95 Android reads the actual AAC decode clock before reservation

A bounded structural reader extracts the first single-track fragment decode
clock, refusing duplicate, truncated, malformed and unsafe clock boxes. Exact
integer scaling maps that AAC clock to its containing video entry without
intermediate overflow. This chooses the reservation window; it does not
establish sample acceptance or presentation. Production and regression
sources compile. Authored clock and malformed-input regressions await the
final fast lane. Native loader and ownership integration remain unfinished.

The native UI tool confirmed on October 2 that the Mac is locked and could
not unlock it automatically. Safari qualification is pending a manual unlock.
The isolated lab3 source transfer remains pending explicit destination
authorization following automatic approval rejection. Independent native
source work continues while those qualification paths are unavailable.


### 10.96 Android connects reserved loading to actual queue acceptance

The controlled data source uses a captured-profile upstream, confines every
request to the owning parent and family playlists, reserves cold video before
its GET, and reserves missing AAC pins using the actual decode clock. It
verifies the complete immutable artifact before exposing any retry slice;
inherited Range headers cannot turn that verification into a partial read.
Media payloads remain bounded at 16 MiB and VOD playlists at 2 MiB. Pending
reservation cancellation and final byte publication share a lifetime fence.
Loader-thread provenance remains available until close, including extractor
callbacks after a read returns. It carries the actual attachment owner.

The reservation owner serializes initial and changed demand, schedules exact
ready intervals before publishing the retained selection, and refuses an
unsupported target before preparing it. Actual supported formats are
published from the selection thread as an immutable snapshot. On uncertain
optional admission the previous demand is retained; pending ordering must be
replayed before a restorative preparation can enter the ledger. A failed
optional admission now attempts that restoration within the caller's remaining
budget; cancellation propagates to the owning teardown instead.

The extractor wrapper delegates the pinned Media3 implementation and checks
the queue write index before and after metadata insertion under its monitor.
Rejected metadata never credits acceptance. Reused extractors use the current
verified load context rather than the URI from extractor construction. A
bounded inventory requires extraction EOF, the expected accepted sample
count and a contiguous single-queue span before crediting an entire append.
Queue front removal remains distinct from decoder and audio-sink release.
No requested discard or player clock is treated as physical disposal.

Each constructed player now has its own registry. A wrapped controlled source
binds selection before creating the actual Media3 period and removes only
that binding on release. Ordinary periods retain the adaptive selection
factory. The controller still needs enrollment, quality intent, render/sink
ownership and teardown integration; these components do not qualify native
playback by themselves. Production and regression sources compile, including
reservation ordering, unsupported target retention, retry ranges and actual
supported-format snapshots. Unit execution remains deferred to the final
fast lane after adversarial review.


### 10.97 Android binds bootstrap and output facts to their creating owner

The native bootstrap negotiates bounded candidate pairs on a captured profile,
validates candidate digests and the controlled family, and requires the exact
parent schedule, descriptor and master-playlist paths. A malformed admitted
bootstrap attempts bounded parent release on that same profile. Unsupported
codec, grade, burn or native-text selections retain ordinary creation. Stable
request identities retain their family generation for negotiation retries.
The controller still needs to adopt the result and own its lifetime.

One captured-profile JSON transport now serves bootstrap, family and schedule
work. It refuses redirects, path normalization outside the requested API
path, malformed UTF-8 and oversized bodies. The authored local HTTP fixture
checks authority after another profile changes, redirect refusal, response
bounds and closed transport behavior; its sources compile without execution.

The output observer captures each processed video frame's format and owner
against its actual codec timestamp, including the offset for a skipped flush.
A hardware frame callback consumes that exact record; later format changes,
reset epochs and another attachment cannot borrow it. It preserves Media3's
existing tunneled callback and prepared-frame metadata. The bounded timestamp
map refuses unsafe positions and cannot grow beyond 512 entries. Audio-head
observations come from the actual sink, normalized at its stream offset.
A returned sink flush/reset is recorded separately and does not establish
complete audio ownership release or externally audible continuity.

Successful codec flush and release primitives report decoder disposal. The
renderer state-reset hook is insufficient: Media3 calls it from a finally
block even when flushing throws. The wrapper therefore credits no decoder
release on an exception. Authored regressions cover this failure, timestamp
format binding, older epochs and attachment ownership. Production and test
sources compile. Actual AudioTrack retirement, controller adoption, optional
quality changes and complete terminal reconciliation remain to be connected
and physically qualified. No unit tests or final adversarial review ran.
The inspected implementation is
[MediaCodecRenderer 1.10.1](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer/src/main/java/androidx/media3/exoplayer/mediacodec/MediaCodecRenderer.java)
and [MediaCodecVideoRenderer 1.10.1](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer/src/main/java/androidx/media3/exoplayer/video/MediaCodecVideoRenderer.java).


### 10.98 Android bounds future loading and observes actual audio retirement

Controlled periods retain Media3's existing allocator and byte budget while
limiting new loading to eight seconds of playout at the current speed. Ordinary
periods retain their original load control. This bounds future rendition-change
latency without removing buffered media. The authored regression covers period
ownership, playback-rate conversion and the allocator refusing further load.

The audio provider preserves the pinned SDK's default track construction and
captures its actual AudioTrack. Retirement requires STATE_UNINITIALIZED for
every track belonging to that attachment. Media3's release notification is
insufficient: its finally block can notify after a failed flush, and its posted
callback can be lost after the playback looper stops. The attachment can poll
the bounded ownership inventory independently. Authored regressions cover
failed or unknown release state, multiple outputs and capacity recovery.

A cold video load selected just before a reserved quality change now has a
distinct pre-fetch refusal. The controlled-source error policy can request
track fallback for that zero-byte failure. The retained selection accepts it
only when a supported, valid reserved choice exists and differs from the
failed track; it installs no blacklist that could obstruct a later explicit
choice. The pinned HLS loader removes this failed chunk and keeps the previous
queued chunks. The regression also rejects stale, conflicting and unsupported
choices and verifies returning to the previous rendition.

Attachment cancellation now closes admission and cancels owned I/O separately
from loader retirement. The extraction lease survives cancellation until the
loader's own close completes. Queue inventory keys include rendition and
artifact, can observe actual empty queues after writers retire, and retains
partial extractions until proven disposal. A media-period release callback is
explicitly a release request, because HLS frees queues asynchronously.
Production and test sources compile in 13 seconds; no unit tests ran.
Controller adoption and terminal reconciliation remain unfinished. Relevant
pinned implementations are
[HlsSampleStreamWrapper 1.10.1](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer_hls/src/main/java/androidx/media3/exoplayer/hls/HlsSampleStreamWrapper.java)
and [AudioTrackAudioOutput 1.10.1](https://github.com/androidx/media/blob/1.10.1/libraries/exoplayer/src/main/java/androidx/media3/exoplayer/audio/AudioTrackAudioOutput.java).


### 10.99 Android adopts one retained continuous source and its terminal owner

Compatible initial finite HLS creation now negotiates a continuous parent on
its captured profile, reserves its initial load window and installs the bound
HLS source. The controller retains that source for compatible manual and Auto
quality requests. Those requests publish the existing viewer intent, reserve
at the current buffered film frontier and update the retained selection;
they do not wait for a legacy prepared offer or replace the media item.
Actual hardware presentation, after accepted queue samples and durable append
receipts, settles the displayed candidate and quality recipe. It does not
certify a concurrently changed audio or subtitle media recipe. A presented
quality updates the retained plan's authority so later seeks do not reopen
merely because the original plan named the previous quality.

The attachment owns bounded append observations, exact transaction ordering,
frame-grid conversion and disposal. It can credit a newer exact reservation
against samples physically accepted and still retained in this attachment,
without inventing another append. Actual queue retirement plus rendered video
or audio sink progress authorizes normal disposal. End closes admission,
cancels only captured media calls, joins its fact pump, ends the captured
parent and reconciles the terminal ledger. It reports disposal only after
loaders, queues, decoders and AudioTracks have actually retired. Its cleanup
scope survives composition cancellation and has one five-second bound;
missing proof remains a failure, never an empty-ownership receipt.

Media3's ordinary data-source close does not cancel a call still waiting for
headers. The attachment therefore wraps its captured Call.Factory, retaining
calls through body close and cancelling them explicitly. Control exchanges
have a separate owner and remain available for End. The authored regression
covers body lifetime, pending-header cancellation, refusal of later media
calls and leaving independent control calls untouched.

The controlled future-load limit is now twelve seconds of playout. Inspection
of the existing Auto policy found that its upgrade branch requires ten
seconds of buffered media, so the earlier eight-second bound could prevent
upgrades. The allocator's byte budget still wins and existing buffers stay
retained. Authored clock regressions cover 24 fps microsecond rounding,
30000/1001 cadence, segment frontiers and overflow. Production and test sources
compile in 14 seconds. No unit tests or adversarial agent review ran.

Android source integration still needs pending-quality seek/race coverage,
optional presentation timeout handling, restart and teardown qualification,
and physical phone/TV audio and display evidence. The existing main-backed
Chrome/Firefox production replay and Apple/Safari qualification also remain.
The native UI tool was checked again on October 2 and still reports the Mac
locked. Source transfer to the isolated runtime remains pending the explicit
approval requested after automatic approval review rejected the transfer.


### 10.100 Android keeps pending-quality seeks and discarded queue epochs separate

A compatible quality request no longer changes the controller's executed
video recipe before hardware presentation. A seek during that request stays
on the retained source and executes against the quality actually presented;
the desired quality remains a separate viewer preference. After the owned
frame receipt, the controller advances the recipe and retained plan. Audio,
subtitle, Original and out-of-family media changes retain their replacement
semantics.

The queue inventory now observes actual reset generations. Reading or front
removal preserves absolute sample indices and cannot establish reset. A zero
write index after accepted samples, or an observed empty queue with all three
indices zero, retires the previous generation. Fresh acceptance of the same
artifact starts a new physical span rather than borrowing earlier append
counts. Partial extractions can retire after the independently observed
reset and actual decoder release.

AAC disposal across a seek additionally requires a successful sink flush and
actual retirement of every AudioTrack allocated before that flush. A new
active AudioTrack cannot hide that retirement, and cannot be credited as
released itself. Codec wrappers retain their creating attachment even when
a successful empty flush happens before the first input; an older wrapper
cannot credit another subscription. Normal front disposal still requires
actual rendered video or advancing sink head past the artifact.

Authored regressions distinguish reset from normal front consumption, isolate
queue generations, reject invalid sample indices, separate old and new audio
outputs, and retain an empty codec's creating owner. Production and test
sources compile in 11 seconds. Unit execution remains deferred to the final
main-ready adversarial review and fast lane. Physical seek/disposal evidence,
optional observation deadlines and restart races remain unqualified.


### 10.101 Android preserves committed observation uncertainty

The existing playback sampler now supplies the continuous attachment's clock,
rate and active state. Only committed target intervals with actual accepted
queue samples can start an observation deadline. A future buffered boundary
cannot consume the grace period. Once the observed clock reaches that
boundary, two seconds of active wall time without the target hardware frame
reports observation unknown once for that intent. Pause and background time
are excluded; rate changes and an independent seek update the boundary clock.

That outcome keeps the committed media and pending preference, continues
observing late hardware frames and does not silently restage, reopen or claim
retained current. The notice cannot repeat for every later artifact in the
same unresolved intent. Quality settlement requires an actual numeric
presented tick in the durable receipt; an omitted optional field is not
presentation proof.

Authored regressions cover a forty-second future boundary, a long pause,
changed playback rates, seek clock reset, new revisions and one notice per
intent. Production and test sources compile. Unit execution and formal agent
review remain deferred to the final main-ready candidate. Optional target
load failure before exposure, control-phase cancellation and their runtime
race/pressure evidence remain to be completed.


### 10.102 Android serializes physical retirement against artifact reentry

Disposal now establishes a per-resource read barrier atomically with loader
admission, after all current loaders have actually closed. The queue retirement
proof is rechecked inside that admission guard. A newly opened loader waits
before reservation or extraction of the retiring resource; unrelated resources
remain available. The barrier survives an uncertain disposition and is released
only after its exact protocol work settles and the old provenance is removed.
Cancelled readers do not remove another reader's barrier.

An AAC hash missing from the shared reservation now renews its window even
when the video ready window already covers the same entry. Shared audio can
be reserved again under a transaction whose historical disposed list contains
that hash, so audio retirement and terminal cleanup no longer skip the new
physical reservation on that historical membership alone.

Production and test sources compile in eleven seconds. A regression exercises
blocked reentry, cancellation, independent resources and barrier reuse; unit
execution remains deferred to the final main-ready fast lane. Optional target
load failure before exposure and native runtime qualification remain open.


### 10.103 Android retains a failed optional target only before exposure

Video byte publication and unexposed cancellation share one ownership monitor.
A target is eligible for restoration only when the previous rendition has a
durable hardware presentation receipt, the target has never exposed bytes,
and no accepted physical queue span aliases its reservation. Appended or
partially extracted media stays on the committed observation path.

A failed cold target load cancels its unappended transaction, restores the
previous rendition with a higher intent and accepted reservation, then yields
the zero-byte failed chunk through the existing retained selection. Manual
failures retain the viewer request for retry or explicit restart. Auto failures
settle only their matching private request token. A late failure cannot settle
a newer manual request or Auto candidate. Canceled reservation cleanup waits
for actual loader closure and uses the same disposal/read barrier. Exposure
fences are pruned only while loaders are quiescent.

Authored regressions cover exposure before cancellation, cancellation before
publication, physical alias refusal, mixed-owner publication refusal and
restorative control ordering. Production and test sources compile; unit
execution remains deferred to the final main-ready fast lane.

The native UI returned Safari's accessible page once on October 2, proving
the Mac had become unlocked at that moment. A renewed WebDriver probe still
timed out creating a session. The next native action reported a locked Mac
again. No media evidence was obtained; the isolated fixture server was closed.
Production replay, physical native qualification and source-transfer approval
remain outstanding.


### 10.104 Android requires operation-specific receipt evidence

Receipt validation now checks the requested operation's durable result in
addition to identity and bounds. Scheduled intervals must be reserved;
appended intervals must be appended; presentation requires a durable first
tick and the requested artifact covering its observed tick. Cancellation must
be acknowledged with completed intervals preserved. Disposal must list the
artifact as disposed and remove its ready, reserved and appended entries.
Malformed acknowledgments remain pending and cannot advance the ledger.

The new regression supplies correctly identified but unperformed operation
receipts and verifies rejection, then supplies actual operation facts. Source
inspection also corrected the restoration fixture's simulated presentation to
include its accepted append, observed timestamp and ever-appended flag; a
first tick alone is not a valid presentation receipt. Production and test
sources compile in twelve seconds. No unit tests were executed.


### 10.105 Android separates End from physical cleanup and bounds control work

Ending the active server session now closes admission and sends captured-profile
End immediately, without unsubscribing output observers or starting the physical
cleanup clock while the controller is still constructing a replacement. Actual
player stop, source removal or player release starts the bounded reconciliation
phase. That phase awaits the durable End and then observes loader, queue, codec
and actual AudioTrack retirement before sending disposal. Unknown retirement
remains unacknowledged. Unadopted sources still finish directly because no player
ever acquired them.

Unappended scheduling and revalidation now have a thirty-second active-time
budget per intent. Pause and background do not consume it. Expiry attempts the
same proven-unexposed restoration path; any byte exposure or physical alias
refuses retained-current, and committed target media stays on the independent
observation deadline. Authored regression source covers pause, independent
revisions, one expiry per intent and committed-target exclusion. Production and
test sources compile in twelve seconds. No unit tests were executed.

The remote main has advanced from the prior integrated c63859963 to 4f55ae17e
with native startup/readiness and producer-capacity fixes. Completed CQ commits
are backed up through a73f0add9; this newer main needs integration and matching
compiler evidence before runtime qualification or final review.


### 10.106 Current main integration preserves continuous publication ownership

Main 4f55ae17e is integrated into the batch. The single playlist conflict was
resolved by preserving continuous-family master publication before the ordinary
master path, while retaining main's readiness deadline for ordinary session and
context lookup. Each publication budget starts after the corresponding ready
resource is available. Native readiness and producer-capacity fixes remain
intact. Web player, startup/failure ownership and documentation changes merged
without textual conflicts.

Rust 1.97.1 (8bab26f4f) workspace/all-target source and test-source compilation
passes against this integrated tree in 59.21 seconds. The normal commit hook
provides formatting, all-target Clippy and served-JavaScript syntax evidence.
Unit execution, adversarial review, exact-source production replay and physical
native qualification remain pending. No runtime receipt from the older Linux
binary qualifies this merged source.


### 10.107 Caller cancellation cannot reopen an optional continuous change

Continuous manual control failure no longer enters the generic prepared-change
reopen path when the incumbent is buffering or its health is unknown. An
unsupported target retains immediately because it issued no target prepare. An
uncertain control result preserves the pending request, offers Retry or explicit
restart, and leaves genuine playback failure to the existing recovery owner.
Auto uncertainty retains its pending candidate rather than restaging every tick.
Late notices and settlement require the matching request and media epoch.

The attachment scope owns restorative work after caller cancellation. It
replays the exact pending request, refreshes the ledger, checks zero exposure
and absence of any queued target-rendition alias, then cancels eligible target
work and reserves the previous choice through a higher intent. Only a durably
presented incumbent and proven-unexposed target produce retained-current. An
uncertain or committed target cannot borrow that label. Recovery survives the
caller's twelve-second timeout and remains bounded by owned transport requests;
End still closes the attachment's scope and captured transport.

The reservation regression now cancels an in-flight target prepare, verifies
exact replay before cancellation and restoration, and checks the original
request token. Production and test sources compile in thirteen seconds. Unit
execution remains deferred to the final main-ready fast lane. Read-only ADB
inventory still has no physical devices. Runtime ordering, pressure, display,
audio, and terminal cleanup qualification remain unmeasured on this exact tree.


### 10.108 Mobile release counters and compilation match integrated main

Android versionCode is 143, above main's 142. Apple CURRENT_PROJECT_VERSION
is 205, above main's 204, shared by iOS and tvOS. Semantic version remains
0.3.0. The ignored Xcode project was regenerated from the tracked project.yml
in the independent clone. Android production/test sources compile in nineteen
seconds; iOS build-for-testing and tvOS production build both succeed. These
commands compile test sources but execute no unit tests and install no apps.

The merge-target counter validator reads committed HEAD in changed-from mode,
so its precommit invocation correctly still saw the old counters. It is checked
again after this commit against origin/main. Physical app and output evidence
remain separate from compilation. The local ADB inventory is empty and the
read-only node inventory found no existing ADB service; no remote ADB service
was started and no source was transferred.


### 10.109 Coalesced actor wakeups preserve actual active-time budgets

The controller records every transport and lifecycle sample before actor wakeups
coalesce. Its accumulated active clock excludes a pause/background interval
even when a network exchange prevents the actor from observing both transitions.
Deadline consumers distinguish that accumulated metric from ordinary wall time,
so a previously observed pause cannot discard later active time either. Film
position and playback rate remain observed values; an invalid rate cannot
produce a speculative boundary crossing.

Restorative prepare acknowledgment can also arrive only on exact replay. The
recovery owner now reuses that live acknowledged transaction instead of issuing
another intent on every retry or after the incumbent loader restored it. The
regression loses two restorative acknowledgments and verifies the revision does
not grow on replay. Clock source regression covers a long background interval,
coalesced resume, active control and presentation budgets, and invalid rate.

Production and test sources compile in eleven seconds. One earlier invocation
pointed ANDROID_HOME at the Gradle cache, failed before compilation and was
corrected to the existing SDK; no SDK package or license directory was created
in that cache. Unit execution remains deferred to final review and fast lane.
Committed mobile counter validation passed against origin/main before these
source-only changes. The branch is backed up through 0515f1d2a.


### 10.110 Android disposal waits for actual compressed-allocation release

The retained load-control wrapper now observes allocation and successful release
through Media3's public Allocator interface while delegating the original byte
budget and allocator accounting. A write conservatively associates all live
allocations of this attachment with its artifact. Shared allocations may delay
disposal; another attachment's allocation cannot prove retirement. Failed
single or batch release leaves ownership unknown. The inventory is bounded to
4096 allocations and 128 artifacts per allocation; the existing player byte
target remains at most 64 MiB and is unchanged.

Verified byte exposure now creates provenance before extraction. Zero accepted
samples do not invent an append or queue-front proof. Actual metadata acceptance
from other output formats is kept as physical provenance, while only verified
video/AAC samples count toward a complete expected append. An artifact with no
accepted samples can retire only after loader closure and release of every
associated allocation. Normal front/reset disposal additionally waits for those
allocations, and terminal disposal requires all owned allocations released.

A second read barrier is keyed by the verified artifact digest after fetch and
before reservation/authorization. It protects AAC aliases under different media
URLs as well as same-URI reentry. Both resource and digest barriers release
only after exact disposal acknowledgment and old provenance removal. The two
barriers per artifact are bounded to 256 entries for 128 artifacts.

Authored regressions cover shared allocations, separate owners, reused allocation
identity, failed single and batch release, unchanged byte accounting, exposed
bytes with no accepted metadata, and same-digest URL aliases. Production and
test sources compile in thirteen seconds. No unit tests were executed. Physical
allocator/codec/audio cleanup and runtime pressure qualification remain pending.
The Android compiler invocation now uses a temporary script with fixed existing
SDK and Gradle-cache paths; that script belongs to final task cleanup.


### 10.111 Android records the expected committed boundary delay

The attachment records target boundary PTS and expected active delay before
acknowledging an accepted append, using current film position and playback
rate. Later boundary, rate or active-state changes refresh that evidence. A
paused or invalid clock reports an unknown delay rather than promising a wall
time. Healthy retained prebuffer can legitimately delay presentation beyond
thirty seconds; it is informational telemetry, not a degraded-playback warning.
The observation grace still starts only when the actual clock crosses the
committed boundary. The source regression covers slow and fast playback, pause,
invalid rate and overflow; production and test sources compile without unit
execution.

The human explicitly approved committed-source transfer to
operator@10.42.4.7 under /tmp/plurx-cq-cd9bb38ad/, without .git or credentials.
That resolves the earlier destination-authorization rejection. The next Linux
qualification build uses this committed tree; older runtime receipts remain
failed or unqualified and are not reused as current evidence.


### 10.112 Current main catalog integration preserves both continuous recipes

Main advanced to 15e36f7f4 with canonical catalog, scoped worker revalidation,
startup allowance and planning-generation changes. The batch now carries those
changes. Published replicated planning schema v69 precedes quality cancellation
v70 and dependencies v71; published SQLite planning v91 precedes cancellation
v92 and dependencies v93. Earlier ledger migration numbers describe their
then-current unpublished base and are superseded by this sequence.
Superseded again by the main #793 integration: main shipped replicated
v70–v73 and SQLite v92–v97 first, so quality cancellation is now replicated
v74 (from encoded output v73) and dependencies v75, and SQLite cancellation
v98 and dependencies v99.

Continuous starts reuse the canonical catalog and startup allowance. The exact
companion recipe is carried inside the negotiated continuous-media envelope and
revalidated alongside the primary against one retained source/settings snapshot
and decoder capability set. Each validation scopes to its selected recipe; the
worker does not enumerate another complete catalog. The local companion context
remains omitted from wire. Incomplete or non-dispatchable workers are not
advertised as a continuous family. Authored source assertions cover those rows
and the companion descriptor's identity, strict parsing and wire retention.

Rust 1.97.1 workspace and all test-source targets compile. The compile loop
identified context boxing, retained-snapshot API, fixture and derive mismatches;
these were repaired locally before commit. No unit tests ran. Android production
and test sources compile at versionCode 144; iOS build-for-testing and tvOS
production build pass at Apple build 206, above current main's 143 and 205.

The approved Linux build of 9565c98c1 succeeded in 121 seconds. It predates this
main integration and is not qualification evidence for the integrated branch.
The next source archive refreshes that isolated build before playback probes.
Native Safari's UI action again reported a locked Mac; its local fixture server
was closed. Physical Android, Apple display and audio evidence remain pending.


### 10.113 Exact current-code startup refusal exposed derived-role evidence

The full twenty-switch Chrome case started against Linux build 649687dc3,
verified by its system response. It failed before the first frame: zero VOD
session creates and continuous-role incompatibility. The failed receipt is
retained as continuous-chrome-full-linux-649687dc3.json; it is not a partial
pass. The launcher closed its isolated daemon and removed its browser runtime.

A standalone companion-video or shared-AAC request cleared its parent companion
identity and local context but retained the newly serialized companion catalog.
Both recipe derivations and the later VOD AAC attachment now clear that
parent-only evidence together. AAC also drops video-only candidate context
and the parent family descriptor. The existing
real worker-role regression also constructs a canonical two-video/AAC family
and verifies it reaches the deliberately denied capacity result, preserving
the incumbent, rather than failing recipe validation. Its source is compiled
by the normal hook; unit execution remains deferred to final review. The next
probe starts a fresh fully identified series after the source rebuild.


### 10.114 Current-code playback exposed inherited-wait and physical-pin bounds

Linux build fea65d8fa compiled in 121 seconds. The fresh twenty-switch Chrome
series created one VOD parent, started its first frame and recorded a 720p
target presentation at film tick 240. Its next 1080p request retained current
and the series failed. Repeated later transitions reached Capacity. The failed
receipt remains continuous-chrome-full-linux-fea65d8fa.json; a target
presentation alone is not continuity or physical display/audio qualification.

Private preparation inherited up to twelve seconds but each child wait was
capped by the ordinary eight-second media-request budget. Preparation now
spends only its inherited remaining allowance across both video and AAC;
ordinary HTTP media retains the configured cap. A bounded reason records
Pending, deadline, capacity, source or owner/media refusal without raw errors.

Physical dependency accounting now counts an exact immutable interval once
across logical intent owners. Conflicting interval facts for one rendition/hash
are rejected. The 128 dependency and 256 MiB physical limits remain unchanged.
Each intent still retains its own reservation and append/disposal facts. Replay
records retain a SHA-256 digest of the entire canonical transition request
instead of duplicating operation interval arrays. Exact replay restores the
original acknowledgment; a changed payload is a conflicting replay. The count,
ninety-second horizon and 128 KiB serialized ledger bounds remain unchanged.

Authored regression covers two logical owners of 64 video plus 64 AAC objects,
one physical budget, persistence and exact lost-ACK replay, altered payload
rejection, conflicting immutable facts and a genuinely excessive new dependency.
Source compilation and normal commit checks precede the next Linux rebuild;
unit execution remains deferred to final main-ready review and fast lane.

The production harness now ends a continuity series immediately on an explicit
retained-current result instead of waiting another ninety seconds for a frame
that the failed optional request cannot produce. This remains a failed series;
healthy playback continuing does not qualify the requested change. JavaScript
syntax is checked without executing the unit suite.


### 10.115 Current-code refusal and native Safari measurement

Exact Linux build bc572ca2d passed compilation in 283 seconds. Its fresh full
Chrome series again presented 720p but retained current on the next 1080p
request. The failed receipt remains continuous-chrome-full-linux-bc572ca2d.json.
The isolated target cache stopped at segment 30 while preparation requested
segment 36. Admission's boundary could be overwritten by an ordinary control
heartbeat before the private segment wait registered; speculative production
then started behind the requested future boundary. A separate preparation
frontier now drives optional ahead-fill while ordinary control retains its
playback anchor. Settlement clears the preparation frontier on scheduling,
cancellation or refusal. Dependency pins and ordinary playback windows retain
their existing authority. Pending diagnostics recognize the actual structured
VodError variant. The authored regression covers a heartbeat arriving between
boundary admission and wait registration; test execution remains deferred.

The Mac accepted native Safari actions after unlocking. A fresh isolated
synthetic master recorded 426 frame callbacks through 20.01 seconds at
1920 by 1080, one selected VideoTrack, and no exact-height control API.
The receipt is safari-ui.json under the ignored continuous-quality evidence
folder, with fixture and probe digests. This measures autonomous native fixture
playback only: no requested 720p switch, production transaction enrollment,
physical display capture or audio output is qualified. The experiment's tab
and local server were closed; production Safari pages were not changed.


### 10.116 Auto settles on durable target presentation

The frontier-repair Chrome series prepared and appended its second target,
then durably presented 1080p at film tick 1632. Its full series is still
running; this intermediate observation is not a qualification pass.

Web Auto previously released its move claim when continuous scheduling
returned, before the buffered target reached presentation. That path also
missed Auto's completion record and cooldown update. A continuous directed
change now retains its owner until its exact latest transaction has a durable
Presented receipt and the target candidate has an actual frame observation.
The existing settlement reducer records one Auto move and cooldown, then
releases ownership. A superseded, canceled or different same-rung transaction
cannot settle it. Continuous settlement clears the temporary requested height;
prepared handoff retains its existing acknowledgment rule. No ten-second
prepared timeout is attached to a healthy future buffered boundary.

The regression source covers scheduled-only, frame-without-receipt,
superseded, wrong-transaction, exact presentation and duplicate callbacks.
JavaScript syntax and normal commit checks run before committed-source
qualification; no unit execution is performed before final adversarial review.


### 10.117 Auto source coverage preserves the real policy

The AVC manual fixture also offers a compatible Original route to the normal
Auto catalog. That choice is outside the normalized two-rung family, so
forcing five continuous Auto changes by hiding Original would change the
policy being qualified. A separate thirty-minute 1080p MPEG-4 Part 2/AAC
fixture forces video encoding through ordinary capability negotiation. Its
catalog can exercise real Auto decisions between normalized encoded rungs
without removing candidates or replacing the policy. It has a deterministic
24 fps grid, two-second keyframes and a continuous 48 kHz sine soundtrack;
source generation is bounded to one encoder thread. The existing manual AVC
fixture and its qualification criteria remain unchanged. The new fixture is
source coverage; its switches and physical output are not yet qualified.


### 10.118 External review handoff before fast lane

The human updated the landing sequence on October 2: finish implementation
and qualification, obtain the adversarial agent review, then stop for external
Fable reviews. The handoff must include the concrete changes, agent findings
and unresolved issues. No fast-lane unit execution or main merge happens
before the human resumes work following that external review. This supersedes
the earlier autonomous review-to-test-to-merge instruction at that boundary;
independent implementation and current runtime qualification continue now.

### 10.119 First complete production Chrome manual series

The fresh isolated Linux Chrome run on exact committed source `6ad6c51c9`
completed twenty alternating 720p / 1080p manual changes in one playback,
with durable target presentation for every change. The machine receipt is
`target/playback-lab/reports/continuous-chrome-full-linux-6ad6c51c9.json`.
Its browser-video score passed: one durable VOD session creation, zero wait
events, reopens, stalls, hitches or dropped frames, with maximum and p95
frame gap 66.8 ms. Playback ran 1,193,142 ms including startup and observation.
This receipt qualifies that manual browser series only. It does not prove
physical display or audible continuity, real Auto decisions, Firefox, native
adapters, cancellation, seek, pressure or terminal producer retirement.

The later Auto settlement change is absent from that source snapshot.
Committed source `a7db2ac28` is now rebuilding with pinned Rust 1.97.1 in
the explicitly approved isolated Linux directory. The generated thirty-minute
MPEG-4/AAC fixture has been transferred there for real Auto qualification.
No unit test has executed, and the adversarial / Fable stop boundary remains
as recorded in §10.118.

### 10.120 Firefox launch diagnosis and retained-credit preparation frontier

The macOS Firefox 157 / geckodriver 0.37.1 run on `a7db2ac28` failed
before playback. A fresh explicit profile reproduced `Could not find
profile folder.` both with and without WebDriver. Mozilla records the
matching direct-exec failure on macOS 27 in
[bug 2062988](https://bugzilla.mozilla.org/show_bug.cgi?id=2062988).
No user profile or browser security setting was changed.

An official Linux Firefox 157 archive, verified against Mozilla's SHA256SUMS,
and geckodriver 0.37.1 were prepared under the approved isolated directory.
That browser started and entered the production quality cycle on `a7db2ac28`,
but the return to 1080p failed with `media_wait_pending` at frontier 2592.
The complete failed receipt and daemon log were copied to the independent
clone's ignored reports directory. This is failed production evidence,
not a successful Firefox series.

Inspection found that controlled admission returned immediately whenever the
target already retained a credit. That bypassed the preparation-frontier
update, allowing ordinary playback demand to remain its production anchor.
Admission now checks the attachment and source under the original lifecycle
and build gates, reuses retained capacity, and publishes the new preparation
frontier in both the warm and cold cases. A focused authored regression
`admitted_controlled_target_moves_preparation_frontier_without_duplicate_credit`
calls the actual admission path twice with an existing credit, checks the
production demands across an ordinary heartbeat, and proves the credit count
stays one until parent removal. This patch is not yet runtime-qualified.
No unit tests have run.

### 10.121 Cached init verification does not restart idle work

Pinned local compilation and the normal hook passed on `03e45c409`; the
isolated Linux rebuild passed in three minutes. Its fresh Linux Firefox
series still retained current on the return to 1080p (`media_wait_pending`,
frontier 2448), so the retained-credit repair alone did not resolve the
observed failure. The failed receipt and daemon log remain in ignored reports.

Inspection also found that `serve_init` armed materialization and kicked
the producer before checking for an already-cached immutable init. Family
verification calls this path for every rung. An idle rung could therefore
be woken at ordinary playback demand before target preparation installed its
frontier. The init path now registers its notification before the disk check
as before, but creates materialization ownership and wakes work only when
the init is actually absent. Source fences and the bounded missing-init wait
remain in place. Authored regression
`cached_init_read_does_not_wake_an_idle_controlled_producer` verifies an
actual cached read leaves no materialization owner or producer wake.
Pinned all-target compilation passed; no unit test executed. The change
and the repeated Firefox failure still require runtime qualification.


### 10.122 Interrupted encoded-source qualification

The exact `655b4e884` Chrome MPEG-4/AAC run entered the production manual
cycle and recorded nine completed target presentations before its log
WriteStream failed with `ENOSPC`. Revision 11 was appended but had no first
presentation in the last observation. The process exited without a final
case verdict and never entered the real Auto phase. This is an interrupted
run, not a successful twenty-change qualification. Its last ledger snapshot,
compressed log tail and producer census were preserved in ignored reports.

The census began after startup and sampled 277 times at approximately two
seconds. It saw one video plus one shared audio producer in 273 samples and
two video plus one audio in four samples. Sampling does not prove shorter
handoff overlap, initial admission or five-second terminal retirement. The
owned daemon was terminated after the probe exited; that forced teardown is
not application End evidence.

The failed probe's daemon logging is now a bounded two-MiB memory tail rather
than an unbounded live disk stream. The receipt will declare how many log
bytes were omitted. A fresh exact-source run has started; all qualification
rows remain open. No unit tests, final adversarial review or merge occurred.
The human will be notified when the final adversarial review is finished and
the handoff is ready for Fable, as requested in §10.118.


### 10.123 Startup isolation and native autonomous M0 evidence

The bounded-log Chrome retry on `655b4e884` failed before its first frame:
its local worker exceeded the placement deadline while startup FFmpeg
validation and caption probes were still active. The failed receipt is
`continuous-chrome-mixed-auto-linux-655b4e884-index-fixed-bounded.json`.
No isolated worker or FFmpeg process remained after its normal cleanup.
This startup failure is preserved separately from switching evidence.

A subsequent wrapper observed this daemon's own startup FFmpeg children
quiet for eight seconds before opening playback (49,014 ms observed wait).
It changes no product deadline, admission or quality policy. That exact-source
run is now progressing through the fifteen manual changes preceding real
Auto decisions; a fresh producer census began before playback. It has no
final verdict yet.

A separate generated native Safari M0 fixture exposes two real AVC High
Level 4.1 / 24 fps video playlists and one shared AAC soundtrack. FFprobe
verified 1280×720 and 1920×1080 against actual init plus fragment bytes;
manifest bandwidth comes from actual generated segment sizes. Its first
four-minute run observed native callbacks at 720p initially and 1080p from
film time 0.5 seconds, on the same video element with one video and one audio
track. It recorded 5,759 callbacks and maximum callback gap 83 ms. The
receipt is `native-safari-autonomous-short-pressure.json` in ignored reports.

The actual shaped-link interval did not produce a downgrade: Safari retained
1080p with advancing playback. Network `stalled` events were recorded and
must not be erased or called zero stalls. This fixture proves an autonomous
initial selection and upgrade only; production adapter switching, exact
manual selection, physical display, audible continuity and resource admission
remain unqualified. The generated fixture is not a production-family receipt.

The experiment tab was closed and its own server stopped. The Mac then locked
before a fresh longer-pressure experiment could start; manual unlock was
requested while independent browser work continues. No production tab,
profile or security preference was changed. The final adversarial / Fable
boundary remains pending, with no unit-test execution or merge.


### 10.124 Bounded removal evidence across real Auto observation windows

The startup-settled `655b4e884` Chrome receipt completed fifteen manual
changes and three real Auto presentations (1080p, 720p, 1080p), then failed
its evidence check before continuing to the fourth Auto decision. The third
Auto window contained 69 completed video removals and 69 audio removals,
while the browser observer intentionally retains only the last 64 per buffer.
Five earlier removals in that window were therefore absent from the final
snapshot. The complete case stays failed: no evidence gap is treated as a
pass, despite zero measured waits, reopens, stalls or hitches in that window
and a 66.7 ms maximum callback gap.

The qualification harness now folds each sampled removal interval into two
bounded counters, tied to the original SourceBuffer identities and starting
sequences. It rejects missing or non-contiguous observations, replaced
buffers, and removal ahead of the playhead. The final check binds those
counters to both original and final snapshots. The browser's 64-row journal
is unchanged; no unbounded removal history is retained. Existing callers
without a sampled proof still fail on a truncated final snapshot.

Authored regression `sampled removal evidence survives a long Auto window
and refuses observation gaps` drives the actual observer through 300 completed
removals, checks the journal remains bounded, and covers missed sampling,
future removal and replacement. Syntax checks passed; no unit test executed.
The mixed qualification will use this sampled proof on its fresh retry.


### 10.125 Admitted preparation demand precedes stale materialization waits

The fresh `f67d99aa4` Chrome run retained 720p on the return to 1080p and
failed before reaching its Auto phase. Its target frontier was 1152
(film time 48 s / plan index 24), while the target producer restarted at
index 7. This is a real preparation failure, separate from the sampled
removal-evidence repair. The failed receipt and bounded daemon log remain
in ignored reports.

The scheduler ranked existing blocked GETs at the reader's ordinary playback
anchor before its idle preparation hint. Waking an admitted target before
its later segment waiter registered could therefore restart at an older
request; registering the new waiter afterwards still ranked it behind that
old anchor. Cached-init and retained-credit repairs alone did not cover
this interval.

An admitted, bounded Prepare now publishes its actual waiting demand before
the producer wakes. Blocked requests belonging to that reader are ranked
against the preparation anchor while it is active; their old obligations
remain retained. Ordinary playback reporting and eviction windows are
unchanged. Preparation retains speculative capacity and does not overtake
another viewer's ordered foreground GET. Settling preparation returns the
reader to ordinary demand.

Authored regression
`admitted_preparation_outranks_its_stale_get_before_target_wait_registration`
checks the actual wait pool and production decision before a target segment
GET exists, another viewer's priority, and return to the original request
after preparation settles. The earlier heartbeat regression now expects an
active preparation wait rather than an idle hint. Pinned all-target Rust
compilation passed in 15.83 s; no unit tests executed. Runtime qualification
of this scheduling repair remains open.


### 10.126 Pause/resume preserves the attached manual quality request

Exact-source Chrome `63e56e3ef` passed both sequential manual changes,
including the repaired return to 1080p. The following rapid-choice experiment
failed after pause/resume: the pending target was superseded and the incumbent
was restored. Pause and resume each advanced the shared control generation,
invalidating the manual quality callback despite the retained attachment and
saved preference. The cold pending-quality seek was not reached.

Transport pause/resume now carries forward only an unsettled manual continuous
request from the immediately preceding generation, bound to the exact adapter,
media attachment and incumbent session. Other commands retain their existing
fences; automatic trials still cancel. The adapter and attachment are captured
when the continuous request starts. Authored regression
`pause and resume preserve only the attached manual continuous quality intent`
covers repeated transport changes, seek fencing, stale generations, adapter /
attachment / session replacement, settled and legacy requests, and automatic
trial cancellation. JavaScript syntax checks passed; no unit test executed.
Runtime qualification of this repair remains open.

The previous End census found no FFmpeg children five seconds after End,
but did not prove that the daemon remained alive. That result is incomplete
cleanup evidence. The next probe must verify the daemon identity throughout
that interval and preserve failed-stage snapshots before returning a verdict.


### 10.127 Initial placement blocks the fresh transport qualification

Commit `66488b13a` passed the normal hook and its exact-source Linux build
in 3m41s. Its fresh Chrome probe failed before initial playback: the local
worker exceeded the placement deadline. The trace also showed background
indexing of an older AVC fixture, so the retry used a library containing only
the MPEG-4 fixture. That retry failed the same placement deadline; background
indexing was therefore not the full explanation. Both failed receipts and
bounded daemon logs are preserved separately. Neither run exercised the
pause/resume repair or the improved live-daemon End census.

In the fixture-isolated attempt, VOD creation completed in 17,562 ms, after
the request had already returned 503. Aggregate node readings showed CPU
contention, but do not establish the cause. Bounded debug timings now identify
capability discovery, normative plan storage and rendition construction
separately. Admission, deadline and selection behavior are unchanged. The
startup delay remains under investigation; no unit tests executed.


### 10.128 Encoder captures share a bounded, revalidated attestation

Instrumented source `fde80eb27` failed initial placement again. Its capability
read took 0 ms, normative plan storage 0 ms per role, and rendition setup
2–3 ms per role. Most of the 13,922 ms VOD create preceded those phases.
An explicitly labeled warmed diagnostic issued the ordinary Activity detail
read before playback; engine attestation there took 6,784 ms. Creation still
took 10,033 ms and missed its placement deadline. Neither attempt reached
quality switching; cold and warmed failures remain separate failed receipts.

Recipe preparation captures the same configured encoder separately for the
video, AAC and companion recipes. Encoder capture now retains one attestation
and serializes concurrent captures. Every reuse checks the same exact object
identity used by production launch and publication fences. A changed object
is rehashed; missing or unreadable objects cannot return the cached digest.
The cache keeps one executable rather than growing with paths or recipes.
No deadline or admission rule changed.

Authored regression
`encoded_executable_capture_shares_hash_and_rechecks_replacement` covers
concurrent captures performing one actual hash, same-size / same-mtime atomic
replacement producing a new digest, and deletion refusing cached evidence.
The existing executable and dependency replacement regressions remain in the
final lane. Pinned workspace/all-target compilation passed in 1m05s; runtime
verification of the new capture path remains open. No unit tests executed. The transport pause/resume repair still
needs runtime evidence. Native input confirmed the Mac remains locked,
despite readable Safari accessibility state; the longer-pressure native
experiment did not start and its owned loopback server was closed.


### 10.129 A running target must reach its bounded preparation boundary

Exact-source `1301cafac` compiled locally, passed its corrected normal hook,
and built on Linux in 3m12s. The cold probe still missed initial placement:
VOD create took 15,739 ms. A separately labeled warmed-engine diagnostic
reached playback with 7,767 ms creation, but failed the return to 1080p before
rapid-choice/pause or seek. The new capture path therefore has no successful
runtime qualification yet; cold and warmed failures are preserved.

The failed target needed film tick 1680 / plan index 35, while its producer
was already running from index 10. The preparation demand outranks old GETs,
but the ordinary scheduler lets a running producer read forward across a
60-second gap. That policy suits fast copy; an optional encoded preparation
cannot spend its bounded readiness wait producing every old gap in between.

Admitted preparation demands now carry an explicit bounded-preparation fact.
When that demand wins scheduling, the producer targets its boundary directly
rather than using the copy restart horizon. A producer already positioned at
the target is not restarted again. Foreign foreground GETs retain arrival
priority and ordinary policy; old obligations remain protected, and settled
preparation restores ordinary scheduling. No capacity or deadline changed.

Authored regression
`bounded_quality_preparation_repositions_an_already_running_producer` covers
ordinary forward production, preparation reposition, repeated wake stability,
foreign priority and settlement. The actual wait-pool regression now also
checks a running target inside the ordinary restart horizon. Pinned
workspace/all-target compilation of the scheduling change passed in 21.99s;
the extended wait-pool test source is compiling through the normal hook. No
unit tests executed. Runtime qualification remains open.


### 10.130 Retain verified reserved artifacts when an encoder traverses them

Source `6b524dc4d` passed its normal hook and built on Linux in 3m17s.
The warmed sequential experiment reached the return to 1080p, but failed
continuity with a 516.6 ms callback gap. That failed receipt remains failed.
A targeted transport probe initially used an invalid empty quality-cycle;
its setup error was preserved, and the corrected probe used plain playback
as its precondition rather than repeating the sequential pair.

The corrected probe parked the presentation clock through pause and retained
the pending 720p target, which became Ready while paused. It then stalled at
15.9 s and destructively reopened, so rapid-change qualification failed and
the pending-quality cold seek was not reached. The first causal server fault
was `regenerated media differs from its reserved immutable artifact`: a
restarted encoder traversed an already cached interval with a different
rate-control history, and the guard correctly refused replacement bytes.

The sink now retains an existing materialized artifact only when its cached
bytes reverify against the exact live reservations and manifest byte count.
Those original bytes stay at the original URI. Traversing them advances the
process without another publication identity, marker credit or working-set
charge. New publication still verifies incoming bytes; missing or corrupted
reserved media fails closed. Source, engine, epoch and exact-key reservation
fences remain enforced. Authored actual sink / SQLite regression
`restarted_sink_keeps_verified_reserved_bytes_and_refuses_corruption` checks
changed regeneration leaves the original bytes, accounting and publication
identity intact, then checks corruption and deletion are refused. Pinned
workspace/all-target compilation passed in 17.16s; no unit tests executed.

The failed targeted case nevertheless completed a narrower End experiment:
owned FFmpeg children were absent at the immediate, one-, three- and
five-second samples, with the same daemon PID and executable identity verified
at every sample. This is process-census cleanup evidence, not physical audio,
display or queue-retirement qualification. The complete case remains failed.


### 10.131 Exact reserved-artifact repair is under runtime qualification

Committed source `4904742cb` passed its normal hook: catalog lint, pinned
Rust formatting, all-target Clippy with denied warnings, and 72 served-script
syntax checks. Source-only transfer to the approved isolated Linux root built
that exact commit with Rust 1.97.1 in 3m14s. No unit tests executed.

The targeted Chrome diagnostic is running rapid choices across pause/resume,
then pending-quality cold seek and a five-second End census. Its engine
attestation is explicitly warmed by an ordinary Activity read; it is not cold
startup qualification. Runtime verdict remains pending. The status page now
separates active work, latest failures, partial evidence and remaining work
so the current state can be read without the full chronological ledger.


### 10.132 Startup failures still prevent transport qualification

The first exact-source `4904742cb` diagnostic reached healthy playback but
failed a 500 ms callback gap immediately after its first frame. It therefore
did not attempt rapid choices. That failed receipt is preserved. A separate
diagnostic now preserves any failed precondition while allowing later
transport measurements only when the attached player is healthy; the whole
case can never become green by this continuation.

That follow-up failed before presentation: VOD creation completed in 8,756 ms,
then successful response publication lost its exact durable activation and
returned 503. It reached neither rapid choices nor cold seek. Both receipts
remain failed and the reserved-artifact repair remains unqualified.

Bounded debug phase timings now distinguish source fence, held-source probe,
catalog decoder planning, execution planning and encoded engine capture.
Earlier timings establish that the delay precedes rendition setup, but do
not identify which preparation operation dominates. The new instrumentation
changes no startup deadline, activation rule or media qualification threshold.
No unit tests executed.

Pinned workspace/all-target compilation of these diagnostics passed in 29.00s.


### 10.133 Rapid/pause now reaches presentation; cold seek needs a new frontier

Diagnostic source `79e099f1c` built on Linux in 3m55s. Its explicitly warmed
probe retained a failed startup precondition (516.5 ms callback gap) while
continuing transport measurements from a healthy attached player. Rapid
720p/1080p/720p choices across pause/resume reached a fresh 720p Presented
receipt at film time 13.345 s without changing session or player. Pause
parked the clock exactly at 2.771 s. No reserved-artifact regeneration refusal
occurred. This is a passed transport stage inside a failed complete case, not
current-source continuity qualification.

The subsequent 1080p request and cold seek to 900 s retained 720p. At the
forty-second deadline the original session was playing at 924.307 s, with
`Continuous target retained current`. Preparation still used the pre-seek
future frontier, and the global transport generation fenced the manual ask.
The owned End census again verified the same live daemon and zero FFmpeg
children at immediate, one-, three- and five-second observations. Physical
queue, display and audio retirement remain unqualified.

New phase timings attribute most startup work to decoder planning: catalog
2,679 ms plus execution 1,583 ms for primary video; shared audio execution
1,479 ms; companion catalog 1,577 ms plus execution 1,509 ms. Held-source
probes took 71/132/93 ms, source fences 0/2/0 ms, and encoded engine captures
0–1 ms. Decoder lookups rehash the held probe, snapshot and current path;
the diagnostic build is unoptimized. No verification fence was weakened.

An attached local VOD seek now carries only the same pending manual quality
owner. The adapter records the latest destination and its contiguous exposed
video frontier, retaining every old byte obligation. If a newer seek arrives
while preparation is pending, that obsolete destination cannot choose the
rung: a ready old ask is cancelled before preparing the newest frontier, and
a refused old ask may retry only because that seek advanced. An unchanged
destination never grants another retry. Forced reopen, changed attachment
and automatic trials retain their intent fences.

Authored production-adapter regression
`attached quality preparation follows a newer cold seek without reviving a fenced ask`
covers both old Ready and retained-current replies, exact 900 s frontiers,
backward seeks, invalid input and caller fences. The paired transport test
`local seek preserves only its attached continuous manual request` exercises
the actual seek-intent and supersession functions. JavaScript and test-source
syntax checks passed; no unit tests executed. Runtime qualification remains
open, alongside the measured initial callback gap.


### 10.134 Optimize development hashing without reducing verification

The pending-quality seek repair committed as `136ed5db2`; its normal hook
passed pinned all-target Clippy, formatting, catalog lint and served-script
syntax. Its authored unit regressions have not executed.

The measured decoder-planning delay occurs in an unoptimized development
executable. Each lookup validates the held probe, its sealed execution
snapshot and the current path, including content digests before any cached
fact is reused. Those checks remain intact. The development profile now
optimizes only the `sha2` dependency, matching the existing Argon2/Blake2
profile treatment while retaining workspace assertions and debug behavior.
Release already optimizes this dependency. This is a development-build cost
repair, not permission to publish stale identities or enlarge deadlines.

The existing regressions `a_replaced_probe_cannot_reuse_cached_facts`,
`transient_path_swap_cannot_change_the_executable_object` and
`snapshot_path_swap_cannot_change_the_executable_object` remain required in
the final lane. New runtime phase measurements must establish the effect;
no startup improvement is claimed yet, and no unit tests executed.

Pinned workspace/all-target compilation with optimized SHA-256 passed in 1m46s.


### 10.135 An identical seek frontier cannot renew bounded preparation

Development hashing optimization committed as `dfc8ea4ea` and passed its
normal hook, including all-target Clippy in 1m56s. No unit tests executed.

A follow-up tightens the seek repair: repeated notification of the same
segment-aligned destination is a no-op rather than another preparation
revision. Only a changed destination may supersede the pending frontier. The
authored adapter regression holds the second preparation exchange open,
repeats 900 s, and requires exactly the original and rebased prepares. It also
checks that fenced owners restore the incumbent instead of retrying the new
rung. Source and test syntax pass; combined committed-source runtime evidence
is still pending.

The follow-up hook initially failed while writing compiler metadata because
the Mac had 195 MiB free. Two obsolete owned incremental caches last used at
05:08–05:09 on October 2 were removed (about 5.5 GiB), retaining current warm
caches, source and all runtime evidence. This was a compiler-storage failure,
not a failed unit test; the normal hook is being retried.


### 10.136 Rebased cold seeks must retire the old network loader too

Combined committed source `40565116d` built on Linux in 5m11s. Optimized
SHA-256 reduced the ordinary Activity attestation from about seven seconds
to 497 ms. Primary catalog/execution planning took 151/50 ms, soundtrack
execution 48 ms, and companion catalog/execution 52/49 ms; complete initial
VOD creation took 798 ms. Every executable rehash remains enabled. This
measures the development-profile repair, not cold attestation qualification.

Rapid/pause again completed in the original session. The cold seek now
prepared the requested 1080p at exact tick 21600 / 900 s under transaction
revision 6, but no target video appended. HLS remained in
`FRAG_LOADING_WAITING_RETRY` after an old-rung load lost authorization. At
the local-seek deadline it reopened and only then presented 1080p at 900 s.
The complete receipt remains failed: initial callback gap 516.7 ms, session
replacement and two VOD creates. Recovered playback is not a passed seek.

The adapter now resets HLS network controllers with the shipped SDK's public
`stopLoad` / `startLoad(currentTime, true)` after an in-flight quality choice
spans a seek. The `true` parameter skips a second media-element seek. The
MediaSource, SourceBuffers and old byte obligations remain attached; there is
no buffer flush or session reopen. Fenced choices do not restart loading.
The latest preparation destination is also published before transport demand,
closing the interval before scrub coalescing; the actual local execution
rechecks the same frontier without renewing its revision. Duplicate frontiers
recompute current contiguous exposure but cannot grant another preparation.

The existing authored adapter regression now asserts a single network restart
at 900 s without an element seek, and no restart for a fenced owner. The
transport regression checks the destination is recorded before demand is
reported. Production and test-source JavaScript syntax checks passed. No
unit tests executed; exact committed-source runtime qualification is open.


### 10.137 Current transport stages pass; initial callback gap remains failed

Committed source `a5476334f` passed the normal hook (26.15 s) and the
source-only Linux build (3m04s). Its targeted runtime receipt retained the
failed steady precondition rather than turning recovery into a green result:
initial frame-callback gap 500 ms against the 250 ms bound. Diagnostic
continuation then completed rapid choices across pause/resume and the pending
1080p cold seek to 900 s with empty stage error lists. Both stages retained
session `c767311b-fadf-40d9-a681-d7c5a9a03e22` and player generation 3; the seek
presented at its destination in approximately 3.134 s. This qualifies those
measured transport operations only, not the complete case or physical output.

End census verified the same owned daemon executable before and after End.
Two children before End became zero at the immediate, one-, three- and
five-second samples. This is FFmpeg process retirement evidence, not device
queue, display or audible-output retirement. The Activity attestation was
explicitly warmed before playback (767 ms). No unit tests executed.

Native Safari's four-minute generated autonomous fixture now supplies an
actual pressure downgrade: initial 720p, then 1080p, then 720p at film time
42 s. The trace ended at 240.004 s with 5,760 frame callbacks, a 100 ms maximum
callback gap, one video track, one audio track and no media error. Waiting
occurred only at startup; the network stalled event followed end of playback.
The low link was 2,289,996 bit/s, derived from the actual fixture envelopes.
All media requests finished before the planned restoration at 220 s, so no
restorative upgrade was measured. This remains fixture mechanics evidence;
production native Auto enrollment and physical display/audio are unqualified.
The Mac was unlocked and native input succeeded.

The native experiment tab triggered the user's Live TV page's existing
background-stop behavior. Both owned tabs and the fixture server were closed.
An attempted restoration stopped when a fresh UI observation showed the user
had navigated to their TV library; further automation must not override that
navigation. Future native experiments require a separate owned window.


### 10.138 The full current-source run exposed startup publication refusal

The fifteen-manual / five-real-Auto campaign on `a5476334f` failed before its
first frame: VOD creation completed in 553 ms, but the final create response
was refused because exact activation publication did not settle. The ordinary
Activity read had warmed attestation (356 ms). The failed receipt is retained
as `continuous-chrome-mixed-auto-linux-a5476334f-current-transport.json`; no
switch or Auto result is claimed from that run. Owned runtime cleanup finished.

The replicated Store and HTTP publication boundary now report bounded refusal
facts: route state/publication boundary, claim state and identity-match booleans,
and exact recipe/response equality. No media bytes, credentials or serialized
recipes are logged, and no predicate, deadline, admission or recovery rule is
changed. The next committed-source probe must identify the failed predicate
before another long campaign. No unit tests executed.


### 10.139 Steady observation origins and native restorative upgrade

The earlier 500 ms steady callback receipt spans the startup preload frame
at browser time 4921.2 ms to the next callback at 5421.2 ms. Its steady start
already had a running media clock at 0.013 s but retained the preload callback.
The harness now starts the steady frame window atomically after startup,
clearing its maximum and clipping only the interval crossing that explicit
origin. A later blackout and an open interval with no subsequent callback
remain measured. Quality switches retain their full outgoing-frame interval;
no threshold changes. The old failed receipts remain failed. Authored
`steady frame window excludes preload time but preserves later and switch gaps`
covers startup clipping, later blackout, switch preservation and absent/open
callback evidence. Syntax checks pass; no unit tests executed.

The separate owned Safari recovery window completed the generated four-minute
fixture with initial 720p, 1080p at 0.792 s, a pressure downgrade to 720p at
52 s and restorative 1080p at 80 s. The trace ended at 240.004 s with 5,755
callbacks, 68 ms maximum callback gap, one video and one audio track, and no
media error. Its measured link returned high after 60 s while requests were
still active. This is native autonomous mechanics evidence, not production
adapter, physical display or audible output qualification. The owned window
and server were closed; the user's two tabs and TV-library navigation remain.
Receipt: `native-safari-autonomous-pressure-recovery.json` in the ignored
owned report directory.


### 10.140 Integrate current main and keep native policy ownership explicit

Authoritative main advanced from `15e36f7f4` to `2abd65f47`. Its GPU-resident
VA-API/Vulkan tone-map path, telemetry writer registrations bound to Store
lifetimes, native web startup handover timing and associated regressions merged
without conflicts. Current manual/Auto runtime still identifies `9b1dd149b`;
it cannot qualify this newer integrated tree. Pinned workspace/all-target compilation and the normal
hook passed before this integration was committed. No unit tests executed.

Three bounded diagnostic starts used daemon `331dc37cb` with the corrected
steady harness. All passed, with no waits, stalls or hitches; the first measured
66.7 ms maximum gap and zero owned FFmpeg children through five seconds after
End. These receipts identify both daemon and harness scope. The earlier exact
activation refusal remains unresolved; the longer current-source run retains
its bounded diagnostics.

Native Auto has an explicit design conflict: the native quality design says
to stop if AVPlayer chooses its own rung, while this plan permits a bounded
autonomous adapter with one policy owner. The human was asked to choose between
retaining Plurx policy/prepared handoffs and delegating only the admitted
compatible two-rung attachment to the native engine. Pending that choice,
the existing policy and prepared path remain; the Safari fixture results do
not silently change production policy or claim native enrollment complete.


### 10.141 Require advancing playback before a quality campaign

The `9b1dd149b` campaign completed fifteen manual changes in one attachment,
with zero waits, reopens, stalls, hitches or dropped frames. Its first change
failed the callback bound at 516.6 ms; the other fourteen measured at most
66.8 ms. The campaign stopped before Auto and remains failed. Its first
request began at film time 0.017 s, while the harness accepted a saved preload
callback at film time zero as the outgoing frame. The quality baseline now
requires a fresh callback with positive media time while playing and not
seeking before issuing the request. The complete interval from that callback
remains measured; no switch gap is clipped and no threshold changes. Authored
`quality baseline requires an advancing outgoing frame rather than preload`
covers the preload, stale callback, paused and seeking cases. Syntax checks
only; no unit tests executed.

The integrated `58bc56035` candidate is building on the approved isolated Linux
node after the older daemon and producer monitor ended. The old receipt does
not qualify this integrated tree. Producer census is preserved in the ignored
owned report directory. Final adversarial review and the Fable stop remain
pending.


### 10.142 Exact-source focused manual and actual Auto qualification passes

The focused `c8484d19b` campaign passed three manual changes followed by five
actual Auto changes: 1080 → 720 → 1080 → 720 → 1080, with the lower link derived
from the real catalog peaks and restored only after actual presentation.
All eight transitions measured at most 66.8 ms callback gap; all Auto
transaction/removal checks passed. There were zero stalls or hitches and the
final media clock measured 1.001x. The complete run took 648.706 s. This is
browser video evidence, not physical display or audible output qualification.
Receipt: `continuous-chrome-mixed-auto-linux-c8484d19b-focused-baseline-auto.json`.

End was measured while the same owned daemon remained alive: two FFmpeg
children before End, zero at the 0/1/3/5-second samples, with exact daemon
identity checked each time. The bounded producer census is retained as
`continuous-chrome-mixed-c8484d19b-focused-baseline-auto-census.jsonl`.
The earlier fifteen-manual receipt remains failed; it is not relabelled green.
The focused pass resolves the preload baseline defect but does not replace the
full current-source browser/operation matrix or intermittent startup evidence.

The committed continuous-suite CLI is now running twenty manual changes using
owned Linux Firefox, the generated AVC/shared-AAC fixture and daemon
`c8484d19b`. Chrome and its isolated daemon closed before Firefox started.
No units executed. Final adversarial review has not started; the human's Fable
stop remains immediately after that review and before fast-lane units or merge.


### 10.143 Preserve failed Firefox diagnostics and commit mixed qualification tooling

The first Linux Firefox CLI lost its connection without writing a result,
leaving an owned daemon and browser behind. Its retained daemon log shows
`Disk quota exceeded (os error 122)` during producer writes at film segment
324, followed by storage self-fencing and 503s. This is unqualified infrastructure
failure, not a passing playback receipt. Bounded daemon/browser log tails and
an explicit orphan diagnostic were preserved; exact process identities were
verified before termination. Only the completed owned runtime, its browser
profile and the older completed mixed-campaign runtime were removed, freeing
about 1.2 GiB. The warm compiler and generated fixtures remain.

A new supervised Firefox run persists status and results independently of
SSH/tool lifetime, has a forty-minute deadline, and finally cleans only its
own process group and job runtime. It runs the committed twenty-manual AVC
suite on daemon `c8484d19b`. Its result remains pending; no units executed.

`scripts/continuous-quality-qualification` makes the mixed campaign reproducible
from committed code instead of a private temporary harness. It uses the existing
lab and generated MPEG4/shared-AAC fixture, fifteen manual changes and five real
Auto changes (or three manual changes for a focused diagnostic), a 1920×1200
browser surface, catalog-derived pressure bounded between the two actual rung
peaks, exact build identity, sampled removal evidence and alive-daemon End census.
The complete mixed p95 must remain at most 100 ms and every Auto maximum at most
250 ms. Unsupported pressure intervals fail; no scripted height impersonates
Auto. Startup owned FFmpeg probes settle for eight seconds and ordinary Activity
attestation is explicitly recorded as warmed. Physical display/audio remain
unmeasured. Syntax checks pass; authored regressions are unrun.

The lab now skips the copy-fragment indexing wait only when the selected known
video codecs cannot use the AVC/HEVC copy index. Missing scan entries and unknown
codecs fail rather than become false evidence. It records this as not required,
not a completed index pass. Shaping receipts use the actual supplied five-stage
profile. These are qualification-tool changes, not production policy changes.

After the pinned source-only compiler loop builds the exact committed archive,
set `PLURX_BUILD_REF` to the reference used for that build and run on the isolated
Linux node (archive extractions carry no `.git`):

```sh
node scripts/continuous-quality-qualification \
  --server target/debug/plurxd --source-ref "$PLURX_BUILD_REF" \
  --browser firefox --firefox ../browsers/firefox/firefox \
  --geckodriver ../browsers/geckodriver --fixtures ../fixtures \
  --json ../reports/continuous-firefox-mixed.json
```

Use `--manual-count 3` for the focused eight-change diagnostic; the default
fifteen manual plus five Auto changes is the full twenty-change campaign.
Run one browser case at a time. Final main-ready adversarial review and the
subsequent human-requested Fable stop remain ahead.


### 10.144 Retain the completed Firefox failure and prepare physical iOS evidence

The supervised `c8484d19b` Firefox run completed all twenty manual switches
in one VOD session, with zero waits, reopens, stalls or hitches. It failed
the unchanged p95 video-gap limit: 133.66 ms against 100 ms. Changes eighteen
and nineteen measured 183.36 ms and 133.66 ms; the other changes were at most
84.02 ms. The run recorded 23 dropped frames out of 28,617 and a 1.001x media
clock. No disk-quota error occurred. Its persisted JSON, JUnit, console log and
supervisor status are retained, and its owned runtime was removed. This failed
receipt is not a pass.

The lab now retains bounded maximum-gap endpoints for each manual switch:
film timestamps, callback and expected-display timestamps, presented-frame
counts, attachment identities and the dropped-frame delta. These observations
will distinguish delayed callbacks from missed presentations without changing
measurement origins, scoring or thresholds. JavaScript syntax checks pass;
no units executed.

A separate signed `tv.plurx.cq.qual` / Plurx CQ Lab build 206 is installed on
17promax. Its app identity has no shared keychain access group. The production
app and its settings were not modified. The exact `b30f09ec9` Mac daemon built
with Rust 1.97.1 for isolated generated MPEG4/AAC playback. Two launch attempts
reported the phone locked, including a fresh retry after the human said it was
unlocked. No native first frame or physical output is claimed. Keep the phone
unlocked through isolated server preparation before retrying. Final review,
the requested Fable stop and fast-lane tests remain ahead.


### 10.145 Focus late-window diagnostics without replaying earlier switches

The committed mixed qualification command accepts `--start-seconds` only with
`--manual-count 3`. It uses the ordinary playback resume position in milliseconds
across browser drivers, refuses nonfinite, negative or beyond-fixture positions,
and records the requested start in the receipt. For example, start at film 990
seconds to investigate the late Firefox window with three manual and five actual
Auto changes. This is a focused diagnostic, not a replacement for the full
twenty-change campaign. Default campaigns still start at zero. Unknown dropped
frame counters remain unknown rather than being reported as zero. Syntax checks
pass; no units executed.


### 10.146 Separate focused Firefox backward-frame evidence from gap evidence

The first focused `8e722ca14` attempt omitted the node's `PLURX_BOUND_FFPROBE`
setting. It failed before creating a VOD session; its receipt is retained and
is not playback evidence. The corrected operational launcher uses the existing
verified `/tmp/plurx-cq-cd9bb38ad/ffprobe` with unchanged committed source.

That corrected run completed three manual changes from film 990 seconds in one
session. Gaps were 67.36, 83.82 and 84.26 ms, so the earlier p95 failure was
not reproduced in this focused window. The run still failed: the production
hitch detector recorded two 333 ms backward steps, at 990.54 and 1053.42
seconds. Auto was not executed after the manual failure. No waits, reopens or
stalls occurred. End had one zombie child at the immediate sample and zero
children at one, three and five seconds on the same living daemon. The receipt
and supervisor status are retained and its job runtime is removed.

The independent lab frame observer now keeps at most sixteen backward-frame
pairs, including metadata timestamps, presented-frame sequence and live element
position/state, and includes the relevant pairs in each switch receipt. This
will check whether the continuous subscription agrees with the production
detector's renewed subscriptions. It changes neither hitch criteria nor
presentation authority; no browser defect or production root cause is claimed.
Syntax checks pass; no units executed.

The Mac daemon cannot establish a production descriptor-bound decoder identity:
that implementation supports Linux production images. Physical phone playback
therefore uses a fresh exact-source Linux daemon and the generated fixture,
through an owned SSH forward and the lab's separate LAN proxy. Its process has
a twelve-minute deadline and verified identity at cleanup. Browser and native
cases run serially on that node. The native unlock window remains bounded;
physical playback has not been observed.


### 10.147 Confirm the backward step and isolate quality requests from steady playback

The `2c4240c5e` observer comparison completed three manual changes at 67.30,
83.62 and 83.92 ms maximum gap, with no independent backward-frame pairs in
those intervals. Its first actual Auto upgrade presented 1080p, but the Auto
window failed on one backward step while the incumbent was still 720p. Both
independent subscriptions recorded the same pair: 1097.041666 to 1096.708333
seconds, presented-frame count 2572 to 2573, same element, session and 720p
dimensions. The live element position was 1096.687129, without pause or seek.
This rules out a disagreement between the two observers; it does not establish
the media/decoder root cause or physically calibrated display continuity.
Maximum Auto callback gap was 84.02 ms; later Auto stages were not run. End
retired both children by one second, and its runtime was removed. The receipt
remains failed.

The mixed command now offers a bounded `--steady-seconds 1..300` control at
manual 720p, with no quality requests or Auto stage. It refuses simultaneous
manual-count selection, records its diagnostic scope and applies a zero-hitch
threshold. Combined with `--start-seconds 990`, this checks the same film
window independently of quality-change work. It cannot replace switch
qualification. Default mixed campaigns and their thresholds are unchanged.
Syntax checks pass; no units executed.

The Linux-backed physical phone launch remained locked through its bounded
window. A blocked launch receipt and bounded logs were preserved; its own
daemon, forward, LAN proxy and runtime were removed. No native playback is
claimed. The installed separate lab app remains for the requested device
qualification; production app settings and credentials were untouched.


### 10.148 Pin the retained HLS choice across startup and network resume

The `b4a2db82d` manual-720 steady control failed before its first frame:
`Unreserved superseded video load`, with one created session and no media
buffers. No steady-playback result is claimed. End retired both owned producers
by one second, and the receipt and cleanup status are retained.

The vendored hls.js `loadLevel` setter updates its manual level but leaves an
already seeded `startLevel` intact. `startLoad` can consequently select that
stale seed at initial startup or network-only resume. The continuous adapter
now explicitly sets both `startLevel` and `loadLevel` to its reserved primary
before initial loading, and updates both when a retained quality request
changes the target. This preserves the existing owner, future-load boundary
and media attachment; it does not relax an unreserved-load refusal or replace
the source. The failed control's root cause is not declared resolved until
the exact-source runtime rerun completes. The independent backward-step
failure remains open.

Authored, unrun regressions in `tests/web/continuous-adapter.test.js`:

- `continuous startup overrides a seeded start level with its reserved primary`
- `future loader resumes its retained quality rather than a stale startup level`

JavaScript syntax checks pass; no units executed. Final adversarial review
and the human-requested Fable stop remain ahead.


### 10.149 Preserve the failed retained-level rerun and identify its loaded rendition

The exact `56538a7ab` rerun still failed before its first frame on
`Unreserved superseded video load`. Pinning both HLS levels removes the stale
seed hazard, but has not resolved this observed startup failure. The failed
JSON, JUnit, console and supervisor receipts are retained. End retired both
children by one second, and the runtime was removed. No steady-playback or
media-timestamp result is claimed.

The refusal now reports bounded loaded/retained heights, fragment film tick
and the current HLS level indices. Lab snapshots record the controlled HLS
start/load/current/next indices and at most thirty-two level geometries, without
resource URLs or credentials. This identifies a wrongly selected level versus
a mismatched advertised rendition while retaining the original refusal. The
independent backward-step failure remains open. Syntax checks pass; no units
executed.


### 10.150 Preserve manual quality authority during HLS error recovery

The exact `2237f12c1` steady control failed before its first frame. Its
reserved primary was 720p, but hls.js attempted 480p with start level 1 and
load level 0. The library defaults to clearing its manual level during
fragment error recovery. The controlled constructor now explicitly preserves
that manual level: Plurx remains responsible for choosing and reserving every
rung. The original primary preparation or delivery refusal is still under
investigation; this authority fix does not claim successful startup.

The adapter retains the last sixteen timestamped refusal observations so
subsequent errors cannot erase the first refusal. Bounded steady controls use
debug daemon logging. The failed control preserved thirty-two generated
init/fragment objects (12,571,032 bytes) for offline diagnosis; those copies
have not been matched to publication identities and are not qualification
evidence. End retired its children by one second and its runtime was removed.

Authored, unrun regression:
`tests/web/continuous-adapter.test.js::controlled HLS errors preserve Plurx quality authority`.
It exercises the shipped constructor configuration and the vendored error
controller. No unit tests have run. Physical iOS launch is being retried after
the human unlocked 17promax. Final adversarial review and the requested Fable
stop remain ahead.


### 10.151 Manual authority holds; first reservation mismatch remains

The exact `9ca90cf0f` steady rerun retained start/load/next level 1 (720p),
with no unreserved 480p fallback. It still failed before the first frame.
The bounded observation history now identifies the first refusal as
`Continuous fragment is not reserved`, preceding the later 503. Video load
frontier advanced to film tick 23904/24; no SourceBuffer was created. The
scheduled transaction had no append or presentation. This isolates an
authorization mismatch instead of attributing startup to the library fallback.

The refusal diagnostic now names track type, actual tick range, byte length,
matched pin shape or absence, and two recent same-rendition pin ranges.
Identity checks and refusal behavior remain intact. The failed JSON, JUnit,
console, supervisor and bounded generated-media copies are retained. Its
runtime was removed. Offline inspection of the previous control's captured
video objects found increasing sample PTS and contiguous two-second ranges;
those startup copies do not explain the later Firefox backward step.

The fresh physical iOS launch first hit a remoteService XPC connection error;
a bounded retry then ended Locked without confirming a CQ Lab process. Its
server/proxy/runtime were cleaned up. The phone must remain awake through
launch. Physical playback remains unmeasured; production was untouched.
No units ran, and final adversarial review has not started.


### 10.152 Integrate current main startup and owned-frame seek repairs

Main advanced from `2abd65f47` to `3197d0c58`. The integration retains
upstream's `preferManagedMediaSource:false` alongside continuous loader
configuration and manual authority. Local VOD seeks both notify the
continuous reservation adapter and execute upstream's owned-frame seek
observation. The two overlapping lines are combined rather than dropping
either owner. Upstream also updates the vendored HLS seek loader lifecycle
and bounded storage/startup work. The current `4f70eabc6` diagnostic run
remains a pre-integration receipt; it will not qualify the combined source.
No units are run during this integration.


### 10.153 A steady 720p control reproduces the Firefox backward step

The pre-integration `4f70eabc6` control started in 3056 ms and played for
120 seconds without any quality request, keeping HLS start/load/current/next
level 1 and the same attachment/VOD session. No refusal observations were
recorded. Its clock advanced 119.995 seconds (1.000x), with zero waits,
reopens or stalls and one dropped frame out of 2883. It nevertheless failed
on one backward frame step: film 1032.666666 to 1032.333333, 50.4 ms apart,
with presentedFrames advancing 1027 to 1028 and actual currentTime
1032.324258. The video was neither paused nor seeking. Both observers agree.

This demonstrates that the 333 ms Firefox fault can occur without a quality
change; it does not identify its underlying decoder, media or clock cause.
The strict failed receipt remains failed. End observed no owned FFmpeg
children at each alive-daemon 0/1/3/5-second sample, and the supervisor
removed the runtime. JSON, JUnit, console, supervisor and bounded generated
media copies are retained. Current-main integration `4489dbf2a` passed the
pinned workspace/all-target Clippy, formatting, catalog and served-script
hook; its exact-source Linux rebuild and steady control are underway.
The next control also retains at most 256 KiB of its owned browser log for
backend diagnosis. No units ran, and the final review/Fable stop is ahead.


### 10.154 Keep completed publications immutable before reservation

The exact current-main `4489dbf2a` control failed at startup with a missing
AAC artifact identity for ticks 47454208–47550464/48000, 38,812 bytes. Its
ledger already contained that same tick range, so this is an artifact identity
mismatch rather than an absent timeline window. HLS retained manual 720p.
The bounded browser log has no observed audio-backend refusal. Offline
software SHA-256 inspection of three copied AAC objects agrees with native
SHA-256; this is a media diagnostic, not a unit-suite run.

The sink preserved cached bytes only if a durable quality reservation already
covered them. That leaves a window between completed HTTP publication and
Scheduled acknowledgment in which a restarted encoder can overwrite the URI
with different rate-control history. Regeneration now traverses any completed
materialized publication without replacing or recharging it. Existing reserved
identity checks still reject corrupt or missing artifacts. This closes that
static publication gap; the observed startup mismatch and Firefox backward
step remain unresolved until exact-source qualification succeeds.

Authored, unrun regression:
`crates/plurxd/src/vod/tests/chunk_03.rs::restarted_sink_keeps_published_bytes_before_quality_reservation`.
It restarts a sink before any quality pin, checks original bytes survive, and
checks no extra working-set or publication credit. No units have run.


### 10.155 Exact-source steady control passes after publication retention

The pinned Linux build of `65440c329` succeeded. Its exact-source steady
Firefox control started in 3095 ms and played for 120 seconds at 720p without
quality requests. The receipt passes: zero hitches, stalls, waits, reopens or
dropped frames, 2886 total frames, no backward observations or reservation
refusals, and 83.94 ms maximum callback gap. The media clock advanced
120.043 seconds (1.000x), retaining one durable VOD session and attachment.
This is the first passing focused control after the publication change; it
does not erase earlier failures or qualify the full switching matrix.

The supervisor removed the runtime and the machine receipts/media diagnostics
are preserved in the independent clone. A same-binary late-window focused
Firefox campaign is now running: three manual changes followed by five actual
Auto changes, with the original continuity thresholds and End census. No
rebuild or units were repeated between these runs. Physical iOS and final
adversarial review/Fable stop remain ahead.


### 10.156 Keep the mixed Firefox failure and add an Original control

The same `65440c329` source completed three manual changes with p95/max
83.98 ms gap, no waits, reopens or stalls and one VOD session. The campaign
failed on a backward observation at film 994.625 to 994.333333: 720p on the
same element, presentedFrames 112 to 113, actual currentTime 994.31573,
not paused or seeking. Auto was not run after that manual-phase failure.
The passing steady control does not clear this intermittent hitch. Receipts
remain failed and are preserved. A separately started process observer did
not collect valid samples before the campaign ended; no runtime ownership
coverage is claimed from it.

The committed qualification helper now accepts `--steady-source original`
only together with a bounded steady control. It uses the existing generated
long H264/AAC fixture and ordinary Original selection, records the actual
transport, and refuses unexpected continuous enrollment. This is a diagnostic
comparison without quality requests, not continuous-family qualification.
The original continuity thresholds remain intact. No units ran.


### 10.157 Original playback observations and corrected diagnostic criteria

The `f94c273ca` Original comparison served direct H264/AAC, started in 177 ms
and played for 120 seconds with zero hitches, stalls, waits, reopens or drops
(2884 frames, 84.38 ms maximum gap, 1.000x overall clock). No backward
observations occurred. Its machine receipt nevertheless remains failed: the
new diagnostic inherited VOD-only requirements, and its enrollment check
mistook the snapshot's all-null continuous object for an actual adapter.
These are harness mistakes, not playback failures. The failed receipt is
preserved without relabelling. One direct-play observation does not establish
the intermittent continuous fault's underlying cause.

Original controls now explicitly omit VOD/session/continuous requirements
while retaining continuity thresholds. The enrollment check requires a real
family identity. The lab's bounded frame observations now retain live
currentTime on both sides of a backward callback, so the next failed mixed
case can distinguish a playback-clock regression from callback metadata
regressing while the clock stays monotonic. No frame timestamp is rewritten
or fault suppressed. No units have run.


### 10.158 Bind Auto costs to continuous delivery and retry the unlocked phone

The exact `f815cf3d6` mixed Firefox case passed three manual transitions
(maximum 84.08 ms gap) and the first actual Auto 1080/720/1080 transitions
(84.00/83.84/83.90 ms), with no backward observations. Its overall receipt
remains failed: the second pressure stage selected 480p and created three VOD
sessions. The raw catalog advertised 6.16/12.16 Mb/s for 720/1080, while the
bound continuous master required 17.799734/33.799734 Mb/s. The qualification
therefore shaped the low link below the actual 720p budget.

Continuous enrollment and active-adapter catalog refresh now bind each family
candidate's cost to its video peak plus shared audio peak. Unbound routes are
preserved, the source catalog is unchanged, and a closed adapter cannot supply
stale costs. Production Auto and qualification now read the same delivery
budget; no selection threshold or continuity criterion is relaxed.

Authored, unrun regression:
`tests/web/continuous-adapter.test.js::continuous Auto selection uses bound video and shared audio delivery budgets`.
It exercises the shipped selector at 20 Mb/s, includes shared audio, and checks
catalog immutability and unrelated-route preservation. No units ran.

Following the user's new unlock notice, the separate physical CQ Lab launch
was retried against exact Linux build `f815cf3d6`. Apple CoreDevice failed to
mount/read developer disk image metadata (12040/12044/12018). No lab process
or physical playback was observed. The isolated server and proxy were cleaned
up. Device-service diagnosis continues; production app remains untouched.


### 10.159 Exact budget-fix build and continued qualification

The normal hook passed for `d9c8acba3`: catalog lint, pinned Rust formatting,
workspace/all-target Clippy with denied warnings, and 72 served-script syntax
checks. The committed branch was pushed. Source-only Linux transfer and build
verified Rust 1.97.1 and succeeded in 1m34s using the warm target. No units ran.
The exact-build failed focused Firefox case is now rerunning: three manual
transitions followed by five actual Auto transitions from film 990 seconds,
with unchanged continuity thresholds and from-start producer census.

CoreDevice recovered enough to report a connected phone and compatible,
usable host iOS developer image. The `d9c8acba3` separate CQ Lab retry then
reported Locked repeatedly and ended with CoreDevice 4000, remoteService XPC
unavailable. No lab PID or playback was confirmed. The owned native runtime
was verified removed before browser qualification began; the redacted blocked
receipt is retained. The user was asked to reconnect and keep the phone awake.

The previous failed Firefox run's census has 251 samples: 218 with one audio
and one video producer, two with one audio and two video producers, and one
with audio, video and an unclassified child. End observed one child briefly
zombied at the first sample, then zero children at 1/3/5 seconds while the
daemon remained alive. This is process evidence, not physical queue evidence.
Its earlier observer could omit interim zombies; the new supervisor checks
process comm and includes them. The retired disposable Mac Firefox profile
was removed after checking no corresponding browser process remained.


### 10.160 Android delivery budgets and the focused Firefox gap failure

Android continuous enrollment had the same raw-catalog cost discrepancy.
Enrollment and an active attachment's viewer-recipe catalog refresh now bind
family candidates to video plus shared audio peaks. A closed attachment returns
the raw catalog and unrelated candidates retain their original objects.
The existing Android compiler loop was re-established before editing;
production and test sources compiled successfully after the change in fifteen
seconds. No unit tests executed.

Authored, unrun regression:
`clients/android/app/src/test/java/tv/plurx/app/player/ContinuousVideoSelectionTest.kt::continuousAutoCostsIncludeSharedAudioWithoutChangingCandidateIdentity`.
It checks exact video/audio costs, unchanged valid recipe identities, raw-row
immutability, unrelated routes, and the shipped recovery selector rejecting
a link below the real continuous budget.

The exact `d9c8acba3` Firefox rerun completed three manual transitions in one
session, with no hitch or stall, but failed the first transition's 100.58 ms
callback gap against the unchanged 100 ms limit. The other gaps were 83.82 ms
and approximately 84 ms. One dropped frame was observed. Auto did not run
because the manual-phase receipt failed, so the delivery-budget fix is not
runtime-qualified. The failed receipt and 32 diagnostic media objects remain
preserved; the supervisor removed its runtime.

The committed helper now permits one manual transition as a focused diagnostic,
followed by the same five actual Auto transitions and unchanged continuity
checks. This narrows the next run to the failed early transition and pending
Auto evidence. It does not replace the required fifteen-manual/five-Auto full
campaign or relabel any old failure.


### 10.161 Single-transition diagnostic admission correction

The `34f6a87d7` narrowed run failed before any requested quality change:
`quality-cycle needs at least two named switches`. The qualification CLI
accepted one, but the shared lab runner still rejected it. This was a harness
mistake, not a successful transition or Auto observation. The failed receipt
is preserved and the supervisor removed its runtime.

The lab now accepts one or more explicitly named changes; it still rejects
an empty cycle, validates every requested quality, checks every transition
and applies the same continuity/session/frame/removal bounds. Full campaign
counts remain unchanged. The next exact-source focused run will exercise the
previously failed early manual transition followed by five actual Auto moves.
No units ran. A read-only device process query returned no matching separate
CQ Lab process after the failed phone launch.


### 10.162 Preserve fresh Auto evidence after Resource Timing saturation

The exact `a8110bccf` focused run passed its early manual transition at 66.4 ms
and actual Auto upgrade to 1080p at 83.96 ms, in the continuous attachment.
It then failed: Auto did not present 720p within 240 seconds. The corrected
catalog exposed 17.799734/33.799734 Mb/s costs and the shaper actually held
20.861 Mb/s pressure (19.8618 Mb/s measured peak). Auto hold telemetry still
reported a 95.470 Mb/s completed sample. The failed receipt remains failed;
no pressure downgrade or recovery sequence is claimed.

Inspection found completed transfer proof relying solely on retained browser
Resource Timing entries. A bounded isolated Firefox network diagnostic
confirmed saturation: 250 retained entries, 341 observer deliveries, and its
final request absent from retained history but present in the observer.
[Resource Timing](https://www.w3.org/TR/resource-timing/) queues observer
entries separately from the bounded retained resource buffer. This proves a
production evidence-loss vulnerability; whether it explains this failed Auto
stage remains to be qualified on the corrected code.

The player now starts a resource observer before incumbent or prepared HLS
requests and retains at most 128 recent HLS timing rows. Completed transfer
proof drains pending observer records and chooses fresh observed or retained
metadata. Cache/producer provenance, body sizes and request/time freshness
checks remain intact. No timing history is cleared or grown without bounds.

Authored, unrun regression:
`tests/playback/web-policy.test.js::completed video transfer evidence survives a full browser resource timing buffer`.
It supplies an observer entry absent from a full retained history, verifies
actual body proof, still rejects cache and producer-paced bodies, and checks
bounded eviction. No units executed.

The web compiler also found its generated config missing the effort's two
continuous assets. The config was regenerated. Queue result types now describe
returned values while serialization tails explicitly discard unused values;
player adapter/retention fields and control-generation state are declared,
and retained Resource Timing entries use their actual type. Compiler checking
removed the new diagnostics and two existing control-generation diagnostics.
`scripts/web-types --update --base origin/main` lowered the baseline from
517 to 515; no increase was accepted. The next normal commit/build and focused
Auto run will qualify these source changes.


### 10.163 · Distinguish policy choice from delayed presentation

The exact `432a8b322` focused Firefox receipt remains failed. Its one manual
change passed at 83.48 ms, and actual Auto presented 1080p → 720p → 1080p
with maximum gaps of 84.00/83.86/83.96 ms. The second pressure downgrade did
not present within 240 seconds. Its final ledger already contained appended
720p frames beginning at film tick 38400/24 (1600 seconds), while the video
was still at 1594.464 seconds. Thus the final state had selected and appended
the target, rather than simply retaining 1080p; the delay before that boundary
still needs diagnosis. Thresholds and the failed outcome remain unchanged.
There were zero recorded backsteps, stalls or hitches. End producer counts
were 2/0/0/0 at 0/1/3/5 seconds, and the supervisor removed its owned runtime.

Qualification now records bounded one-second policy/transfer/frontier samples
(up to 1200), including the first appended tick, so policy observation delay,
preparation delay and presentation delay can be distinguished. This changes
only diagnostic receipts. The sliced production-owner test fixtures also load
the new timing observer dependency. They remain unrun.

The latest unlocked-phone retry reached a fresh isolated Linux backend at
`432a8b322`, then reported Locked and ended with Apple remoteService XPC
unavailable. No CQ Lab process or physical playback was confirmed; the helper
cleaned its owned backend/proxy/runtime. No production app was touched.
No units executed, and final adversarial review/Fable handoff remains pending.


### 10.164 · Passing focused Firefox trace and current-main integration

The exact `2ebb4b5f3` focused Firefox campaign passed one manual and five
actual Auto transitions, with 84.02 ms maximum/mixed p95 callback gap, zero
stalls/hitches/backsteps, and zero owned producers at every End sample.
The owned supervisor removed its runtime. This remains a focused late-window
campaign, rather than the full twenty-change or physical-output matrix.

Its bounded trace shows the second pressure request waiting approximately
162 seconds before selection, followed by approximately 60 seconds of already
buffered incumbent video. Preparation and target append took about one second.
Fresh completed link samples remained roughly 25–28 Mb/s against the bound
33.8 Mb/s rung, but the mild counter alternated between zero and one whenever
the normal two-second HLS refill raised runway. This explains a phase-sensitive
selection delay; the earlier failed receipt remains failed. A correction will
preserve evidence/cooldown and require draining at the actual downgrade,
without treating a routine refill as recovered link headroom.

Main advanced to `342521018` with measured encoding, sealed source probing,
media body coordination, signed x264 reordering and AAC interval repairs.
Integration preserves independent shared AAC and explicit continuous AVC
color records, combines reordering flags with color publication, retains the
cached executable attestation while exposing upstream capture-at support, and
keeps phase timing around upstream single-probe decoder planning. Both sides'
authored fixture assertions are retained and will compile without execution.
No unit tests ran. Current-source full qualification will use the integrated
candidate, not the older passing focused source.


### 10.165 · Preserve low link margin across normal HLS refills

Current-main integration committed as `1de833ab2`; pinned all-target Clippy,
Rust formatting, catalog lint and served JavaScript syntax passed. The local
compiler required the new fragment-run version/composition fields and init
edit-list field in the shared AAC splitter/fixtures; these were fixed before
commit. No unit execution was used to discover or verify those type changes.

The route controller now counts consecutive fresh low-margin observations
independently of the normal HLS runway sawtooth. A mild downgrade still needs
at least two observations and a draining buffer at the moment of choice.
Recovered or invalid transfer proof clears the counter; cooldown, switch
budget and severe-pressure rules are unchanged. The bounded count saturates
at two. This removes the phase-sensitive counter reset identified by the
passing focused trace, without treating buffer position as bandwidth proof.

Authored, unrun regression:
`tests/playback/web-policy.test.js::mild route pressure survives ordinary HLS refills but only moves while draining`.
It reproduces 60/61/60-second runway across sustained fresh low margin, rejects
a move during refill, permits the next draining observation, and retains
cooldown/budget and invalid/recovered-proof reset behavior. No units executed.
The integrated corrected candidate still needs exact-source qualification.

### 10.166 · Exact-source Chrome full campaign and encoded boundary

Exact `feae4cc28` completed fifteen manual and five actual Auto transitions
(1080 → 720 → 1080 → 720 → 1080). The mixed maximum/p95 callback gap was
66.7 ms; each Auto transition measured 50.1 ms. There were no recorded stalls,
hitches, backsteps, dropped frames, reopens or waits, and one retained session.
The pressure-request delays were approximately 60 seconds on both cycles,
instead of the older focused trace's 162-second second-cycle delay. End
observed one exiting zombie immediately, then zero owned producers at 1/3/5
seconds. Its supervisor removed the owned runtime. Receipt:
`continuous-chrome-mixed-feae4cc28-full20-quota2.json` in the independent
clone's ignored playback-lab reports.

Two earlier attempts remain failed: an overlong socket path at startup, then
an owned-storage quota error during manual qualification. Neither supplies
a full passing receipt. Obsolete owned artifacts were pruned, and the unused
synthetic H264 fixture was copied locally and hash-verified before its remote
copy was removed. No system caches or unrelated files were removed.

Copied media from the actual 720p → 1080p presentation boundary at film
688 seconds decoded 48 frames on each side: PTS 686–687.958333 followed by
688–689.958333, with the expected 1/24-second join and no decode errors.
Adjacent shared AAC fragments decoded 188 frames / 192512 samples at 48 kHz
with increasing timestamps and no errors. Independent publisher binding and
physical display/audible continuity remain unmeasured; this is encoded-media
and browser-callback evidence, not physical-output qualification.

### 10.167 · Firefox failure and independent raster diagnostic

The full exact `feae4cc28` Firefox run presented all fifteen manual targets
but failed on three backward-frame callbacks. Maximum/p95 callback gap was
99.9 ms, with no stalls, reopens or waits. Auto stages did not run after the
manual-phase failure. Thirteen dropped frames were reported in the first two
changes. The failed receipt is preserved and the supervisor removed its
runtime: `continuous-firefox-mixed-feae4cc28-full20.json`.

A focused steady-720p 120-second run passed, but its initial raster probe was
wiped by the lab's page reload. It is not pixel evidence. A corrected probe
installed after browser preparation reproduced a backward callback in a
three-change diagnostic. The two suspicious callbacks reported media times
0.666666 then 0.375 seconds, while their media clocks advanced from 0.288799
to 0.328937 seconds. Both returned identical RGBA raster bytes. Independent
software decoding, compared across four downscalers, matched both readbacks
most closely to the source frame at PTS 0.333333. The diagnostic still failed
its unchanged hitch criterion; it does not relabel the full failure.

Firefox 157.0, build 20260924084938, ran headless. Mozilla's current
[callback implementation](https://raw.githubusercontent.com/mozilla/gecko-dev/master/dom/html/HTMLVideoElement.cpp)
selects queued future images when no next compositor tick is supplied. That
is a possible explanation for these observations, inferred from source that
is not the exact tested release revision. Canvas readback is not physical
display proof. The next bounded experiment uses headed Firefox on an owned
software display, without changing the player, thresholds or raw observations.
No units executed.

### 10.168 · Native attempts remain bounded and incomplete

Pinned Rust 1.97.1 built the exact `feae4cc28` Mac backend without unit
execution. Descriptor-bound decoder probing is unsupported on macOS, so two
local-backend Safari attempts stopped before browser startup. The Linux-backed
Safari attempt passed backend identity checks but timed out creating the
isolated WebDriver session. Failed receipts and cleanup are preserved.

Physical 17promax reports connected and prepared for development. An earlier
isolated CQ Lab launch failed with CoreDevice remoteService XPC unavailable;
no process or physical playback was confirmed, and its owned backend/proxy
were removed. After the latest unlock confirmation the process service was
reachable. The fresh exact-source baseline exhausted its bounded retry on Locked
responses (CoreDevice 10002 / FBSOpenApplicationErrorDomain 7). A lock-state
query reported passcodeRequired=true and unlockedSinceBoot=true. The helper
cleaned its owned backend/proxy after the failed launch. The production app and its data remain untouched. No physical
presentation, quality transition or audible-continuity claim follows yet.

The full Chrome process census contains 760 samples: 718 with one video and
one audio producer, fourteen with two video and one audio producers, and nine
unclassified startup-probe observations. No sample shows more than two video
or one audio producers. Each two-video observation is isolated to one sample;
the next sample approximately two seconds later has retired it. This bounds
sampled process overlap, not the exact onset between samples or physical
output queues. The final End receipt remains the separate 0/1/3/5-second proof.


### 10.169 · Headed Firefox focused proof and full campaign

The owned software display starts and retires cleanly. Its vendor Xvfb binary
is unchanged; a separately hashed copy relocates only the compiler-directory
string to the extracted owned xkbcomp, avoiding a system package installation.
No rendering code is modified. Package and relocation provenance are retained
in the owned cache, and final cleanup will remove it.

The exact-source three-change headed diagnostic passed. Transition callback
gaps were 85.46/85.58/85.54 ms, with zero measured transition hitches/stalls.
The raw raster diagnostic still contains one startup metadata backstep before
transition measurement; this is preserved, not treated as corrected or erased.
There were 3143 observed callbacks and two suspicious raster samples. End
producer counts were 2/0/0/0 while the daemon remained alive. Its supervisor
retired the display and removed the runtime. The focused result does not
replace the full campaign or qualify physical display/audio output.

A full fifteen-manual/five-actual-Auto headed campaign now runs against exact
`feae4cc28`, using the committed mixedCase and unchanged acceptance criteria.
The wrapper changes only headed launch and bounded diagnostic raster capture;
End proof remains the committed alive-daemon census. No units executed.


### 10.170 · Full headed Firefox failure is callback delay, not a backstep

The full headed `feae4cc28` run presented all fifteen manual targets, with
zero backward callbacks, measured hitches or stalls, and one dropped frame.
It failed the unchanged 100 ms p95 limit on a single 101.74 ms maximum gap
in change eight (720p → 1080p). Auto did not run. The bounded raster probe
observed 20100 callbacks and no suspicious timestamp rows. End observed zero
owned producers at all four samples; display and runtime were removed.

The offending interval was at film 380.833333 → 380.916666 seconds, shortly
after the request at 378.417 and before target presentation at 440.083333.
Its callback timestamps advanced 101.74 ms; expected-display timestamps
advanced 84.78 ms, while the presented-frame count advanced by two. These
separate observer scheduling from reported display timing; they do not prove
physical presentation or excuse the failed callback criterion. A focused
follow-up will investigate this interval before another full campaign.

### 10.171 · Cold start exposes activation-publication recovery race

The current-source rapid/pause/cold-seek attempt failed before its first
presented frame. None of those transport stages ran. It reported a 503 exact
activation-publication refusal: the active route had a publication boundary
about 373 seconds in the future. The isolated backend/proxy were removed.
The Mac and Linux clocks agreed; no system time or services were changed.

The owner inventory and renewal predicates excluded a starting request only
when its claim deadline was no later than its activation lease. A longer
claim could therefore admit an unconfirmed activation to the lease loop.
That loop can arm BLOCKED routes with the 372-second handoff safety boundary,
which prevents the creating request's zero-boundary confirmation/publication.
These source conditions explain a concrete race consistent with the refusal;
the corrected runtime still needs qualification.

Both stores now exclude starting requests from owner inventory and all three
renewal projections regardless of deadline ordering. Handoff arming also
atomically refuses an incarnation with a starting request, protecting against
an older inventory snapshot. Expiry/takeover predicates and confirmed-handoff
safety intervals are retained. No feature switch or readiness gate was added.

Extended, unrun regression:
`crates/plurx-core/tests/store_contract.rs::media_session_activation_prepare_settle_contract_runs_through_dyn_store`.
Its claim now outlives the activation lease, and it verifies blocked owner
inventory/renewal, refused handoff arming, retained confirmation ownership,
then successful confirmation/publication across SQLite and replicated storage.
Pinned Rust 1.97.1 `cargo check --locked -p plurx-core --tests --features
hiqlite-contract-tests` passed without executing tests.


### 10.172 · Exact activation fix build and passing transport probe

Fix `97967c6ce` passed the normal hook: catalog, pinned workspace/all-target
Clippy, Rust formatting and 72 served-script syntax checks. Its committed
source-only Linux build verified Rust 1.97.1 and passed in 2m24s. Source
archives/extractions were removed; no repository credentials or Git directory
were transferred. The batched PR remains draft, with 212 regression fields.
No units ran.

The exact-source targeted Chrome probe passed its first frame in 3806 ms,
with a 1.003x sampled clock, zero startup hitches/stalls, then passed three
rapid intents, pause/resume and pending-quality cold seek in the same session
and player. The 2.5-second pause held the film clock at 2.688 seconds; resume
presented 720p. The pending-quality seek landed at 900.019 seconds and 1080p,
with no continuous observation refusal at the landing snapshot. End showed
zero owned producers at every 0/1/3/5-second alive-daemon sample. Its owned
backend/proxy were cleaned up. This is transport/process evidence, not a full
current-source campaign or physical display/audio qualification.

A focused Mac Firefox run against that backend stopped before playback:
macOS refused its helper sandbox extension, and WebDriver reported an exited
browser. The owned profile/backend were cleaned up. Full bundle signature
verification succeeds outside the tool sandbox; the earlier sandboxed signature
check could not validate it. No browser replacement or sandbox disabling was
performed. A disposable Launch Services launch check is now boundedly attempting
normal app startup with the owned profile and localhost WebDriver connection.


### 10.173 · Normal Mac Firefox launch works; focused reopen remains open

The disposable Launch Services startup passed with a unique owned profile and
localhost geckodriver connected to that profile's Marionette port. The bundle
sandbox remains enabled. The helper verifies profile/process ownership and
retires only its own browser, driver and runtime.

The exact-source focused late-start probe began playback at 378 seconds, but
its first 720p → 1080p request timed out waiting for a committed switch and
created a second session. This failed receipt remains failed. A narrowed
read-only owner/selection trace is investigating the fallback. Its first
attempt accidentally dropped arguments in the operational exec wrapper, so
playback never began; that harness error is corrected for the new attempt
and is not a production startup finding.

All 212 PR regression fields statically resolve against source `97967c6ce`;
this validates names only and executes no tests. The phone still reports
`passcodeRequired=true` despite the unlock update, so physical playback
remains unmeasured. No final adversarial review or unit run has started.


### 10.174 · Correct family reproduces late-window switches successfully

The narrowed 720p-start trace showed the active family was 480p/720p;
1080p was outside that bound family. That failed probe is not equivalent
to the full campaign's 720p/1080p family. The focused follow-up starts
1080p at 378 seconds, then requests 720p and 1080p using the unchanged
committed playback-lab checks. Both switches passed on `97967c6ce` with
one durable session create and player generation, zero measured hitches,
stalls, waits, reopens or dropped frames. Maximum/p95 callback gap was
100 ms against the unchanged 100 ms limit. Ownership/selection tracing
confirmed the return to 1080p remained compatible with the bound family.
Its owned browser/profile/backend were retired.

This narrow pass does not replace the full mixed manual/Auto campaign or
prove physical output. The source-only backend's optional runtime lifetime
is now bounded to 60..2100 seconds for the full campaign; the default
720-second guard remains. The separate physical phone launch is retrying
boundedly after further Locked refusals; no phone playback is claimed.


### 10.175 · Phone retry refused; current-source full Firefox starts

The bounded physical CQ Lab retry ended with CoreDevice 10002 / FBS 7
Locked: the device was not, or could not be, unlocked. No lab PID or
playback was obtained. Its generated credentials were not printed and
its owned isolated backend/runtime were removed. Physical iOS evidence
remains unmeasured.

The full current-source Mac Firefox campaign now runs with fifteen manual
changes and the committed five-stage actual Auto measurement. It uses
normal Launch Services startup, the approved isolated Linux `97967c6ce`
backend, unchanged callback/continuity bounds and explicit source/decoder
identity checks. End will census actual owned Linux FFmpeg processes
while that daemon remains alive. The runtime has a 2100-second deadline;
physical display/audio output remains outside this browser receipt.
Main remains `342521018`. No units or final adversarial review ran.


### 10.176 · Full current-source Mac Firefox fails; calibrate the observer

The exact `97967c6ce` full Mac Firefox run presented all fifteen manual
targets with one session/player, zero stalls, waits, reopens or dropped
frames, but FAILED one transition hitch and the unchanged 100 ms p95
callback bound: maximum/p95 was 119.3 ms. Auto did not run. End observed
zero owned Linux FFmpeg children at all 0/1/3/5-second samples while the
daemon stayed alive. Its owned profile/browser/backend were removed.

The hitch was a backward callback: media time 325.25 while the element
clock was 324.884604, followed by media time 324.916667 while the element
clock was 324.931145. These are raw observations, not proof of a physical
backstep. The largest gap was during change ten preparation, at film
521.291667 → 521.375, before the target at 568.083333. Callback time
advanced 119.3 ms; expected-display time advanced 102.64 ms and the
presented-frame count advanced two. The failed receipt remains failed.

A bounded two-minute no-switch 1080p baseline now calibrates callback
metadata against read-only suspicious-frame raster samples. The raster
probe is installed after browser setup so reload cannot erase it; it
records at most 32 suspicious samples. This is diagnostic readback, not
physical display capture. No production code, acceptance threshold,
feature gate or unit-test timing was changed.


### 10.177 · No-switch calibration, idle capture and Mac relock

The first two-minute no-switch 1080p baseline failed a 599.44 ms initial
held-frame interval; no suspicious raster rows were captured. A second
baseline preserved the initial hold separately and measured a 100 ms
maximum callback gap after clock advance, without any quality requests.
Its first compositor hook started on the final read because the steady
operation does not poll snapshots; it was terminated without image data.
That harness mistake is corrected with a bounded startup-only clock poll.

The corrected ScreenCaptureKit attempt selected only the verified owned
Firefox process/window and DOM-derived video rectangle, with audio and
cursor capture disabled. It returned 5,220 idle samples and zero complete
image frames over 90 seconds. A separate read-only CoreGraphics query
then confirmed `screen_locked=true`. This is no pixel evidence and does
not erase any failed Firefox receipt. The full run did not monitor lock
state, so relock timing cannot be retroactively correlated to its failures.

Further headed helpers refuse a known locked Mac before launch. After
unlock, a temporary `caffeinate` assertion follows the exact owned browser
PID and has a 2100-second maximum lifetime; browser exit/cleanup releases
it. It changes no lock settings and cannot unlock the session. These are
operational measurement helpers, not production feature gates.

Independent full Linux Chrome qualification now runs against `97967c6ce`,
using the committed fifteen-manual/five-actual-Auto runner and unchanged
criteria. Its supervisor has a 1800-second deadline and removes only its
owned runtime. Staging had 4.81 GB quota remaining; no quota was changed.
All unit tests and the final adversarial review remain deferred.


### 10.178 · Current Chrome full campaign and natural tail pass

Executable source `97967c6ce` PASSED the committed full Linux Chrome
qualification: fifteen manual and five actual Auto changes, one session
and player, maximum/mixed p95 callback gap 66.8 ms, and zero hitches,
stalls, backward callbacks, drops, waits or reopens. First frame was
3.443 seconds and observed clock rate 1.001x. The 758 bounded producer
census samples contained 711 one-video/one-audio, fourteen two-video/
one-audio, twelve startup-unclassified-only and twenty-one empty samples.
End counts were 2/0/0/0 at 0/1/3/5 seconds with the daemon alive. The
owned runtime was removed; physical display/audio remain unmeasured.

A separate exact-source late-title probe PASSED: start at 1785 seconds,
1080p→720p presentation at 1792 seconds in the same session/player,
66.8 ms maximum/p95 callback gap, and natural EOF at 1800 seconds.
End counts were 0/0/0/0. Its 21 bounded media copies were preserved
before its owned runtime was removed. Independent ffprobe inspection
found monotonic AVC and AAC through the title tail: copied 1080p packets
ended at 1799.958333 and AAC at 1799.978667 seconds without decoder errors.
AAC segment indices do not share the video two-second index clock.

The copy budget preserved only 720p segments at 1784..1787.958333;
the actual target artifact at 1792..1794 was not copied. This is not an
independently decoded current presentation join. File SHA256 matches
artifact identity where compared with appended receipts; the initial
1080p copied artifact was bound that way. Publisher binding is not
claimed for missing target bytes. Earlier independently decoded join
evidence remains labelled with its earlier source.

After the latest human unlock message, read-only checks still reported
Mac screen lock and phone `passcodeRequired=true`. The third owned-window
calibration refused the known locked Mac before browser launch, retained
its failed harness receipt, and cleaned its isolated backend. No new
native or pixel evidence is claimed. Bounded awake assertions do not
unlock either device. Native policy ownership remains a pending human
decision; public AVPlayer resolution/bitrate preferences do not promise
exact manual variant selection. No units or final adversarial review ran.


### 10.179 · Pending-target disposal and fresh playback qualification

The first scoped disposal probe FAILED its broad FFmpeg census: startup
caption-probe children remained at five seconds. Its pending snapshot also
selected the incumbent transaction too early. Neither observation proves a
playback cleanup defect. The corrected diagnostic preserves complete
FFmpeg arguments, separately identifies caption probes by both `pipe:0`
input and `0:i:0x101` mapping, and waits for the new transaction identity.
Unknown children remain counted with playback; no producer is discarded
from the raw census.

The second attempt reached a ready, unpresented target and disposed it,
but its fresh playback FAILED at 0.796x clock and 550.1 ms callback gap.
This failure remains preserved. After requesting startup activity proof
and waiting for then-current children to finish, fresh playback passed;
that third attempt still FAILED the outer harness because its one-session
expectation contradicted two deliberate playbacks. No production code or
playback limit changed.

The fourth exact-source `97967c6ce` probe PASSED with an explicit exactly-
two-session expectation. It closed a ready, unpresented 720p transaction,
then opened a distinct session. Fresh playback had 2.016-second TTFF,
1.001x clock, 66.6 ms maximum callback gap and zero hitches/stalls/drops.
Playback-or-unclassified child counts were 0/1/0/0 after the first End
and 0/0/0/0 after the final End at 0/1/3/5-second samples. Caption probes
remained separately visible in raw samples. The daemon stayed alive
during both censuses; the owned browser/backend/runtime were then removed.

This receipt does not prove daemon restart/takeover, physical display/audio
queue retirement, or the full cancellation/source-shape matrix. The failed
receipts are retained. No units or final adversarial review ran.


### 10.180 · Restart grace, legacy recovery and fresh-family enrollment fix

The short `97967c6ce` daemon restart probe PASSED only its stated short
observation: the verified owned PID changed, buffered playback advanced
from 3.533 to 9.501 seconds in the old session, and final playback-or-
unclassified producers retired. Quality scheduling returned 410. This
is buffered grace, not successful target or durable-parent recovery.

The extended probe FAILED the stronger same-parent criterion after original
runway: legacy recovery reopened a new parent, recovered after a 2.5-second
stall and presented 720p at 44.307 seconds. Its new HLS attachment had no
continuous family. Two durable session creates were observed. This is a
forced backend-loss recovery observation, not a healthy quality change.
The owned restarted daemon and browser/runtime were removed.

Source inspection found the enrollment guard accepted only players with
no session id, while forced recovery still owns the failed predecessor id
until its create succeeds. Fix `1a84ce40a` carries that exact predecessor
identity through the bounded retry sequence and permits a fresh continuous
family only for a forced recovery of an already continuous attachment.
Healthy replacements and foreign or legacy predecessor identities retain
their existing path. The old attachment is not retired before success.
The focused ownership regression is authored and unrun; there are now 213
PR regression fields. The normal pinned hook passed. Exact source-only
Linux compilation and the fresh-family runtime check are in progress.

The latest physical phone retry received Locked, then CoreDevice 4000 /
remoteService XPC unavailable. No lab process or playback was confirmed;
its own backend/proxy/runtime and generated launch file were cleaned.
Physical iOS evidence remains unmeasured. No units or final adversarial
review ran. Native policy ownership and the promotion-policy conflict
remain pending human decisions.


### 10.181 · Exact recovery fix qualifies; new full Chrome campaign starts

Exact executable `1a84ce40a` compiled on approved Linux Rust 1.97.1 in
1 minute 37 seconds. The first fresh-family recovery probe retained its
FAILED receipt: forced recovery enrolled a 480p/720p family, while the probe
requested 1080p outside that family and incorrectly demanded a continuous
1080p receipt. Three parent creates were recorded. That is not an in-family
continuous regression, nor a pass for the outside-family prepared path.

The corrected probe reads the actual advertised family after recovery. It
PASSED: playback advanced past old cached runway to 43.791 seconds at the
saved 720p choice, then its advertised 480p companion presented at 104.159
seconds on the same recovered session/player, with durable append/
presentation ownership verified. Exactly two deliberate parent creates
were observed across the forced daemon-loss recovery. End had zero owned
FFmpeg children at all 0/1/3/5-second samples while the restarted daemon
stayed alive. Its owned daemon/browser/runtime were removed. This does not
claim seamless daemon restart, physical output, multi-node takeover or a
full restart matrix. Legacy recovery remains authoritative for real failure.

The committed full twenty-change Chrome qualification now runs once on
`1a84ce40a`, with fifteen manual and five actual Auto changes and unchanged
limits. Its bounded supervisor records actual producers and copies only
canonical initialization/early segment artifacts in a 16 MiB budget to
improve first-switch publication binding. No runtime/result is assumed
from older source. All 213 PR regression names statically resolved against
the current tree; none executed. Final adversarial review remains deferred.


### 10.182 · Type-only declaration and live fast-lane policy

The post-fix JavaScript type check found one new diagnostic: the existing
`continuousQualityBootstrap` field was absent from the Player typedef.
Documentation-only `75ffc6c2f` declares its attachment-owned shape.
`scripts/web-types --base 34252101807d5785651fe81ecead9997cf3360f7`
then passed with the unchanged 515-diagnostic/83-key baseline. Normal hook
passed. TypeScript transpilation with comments removed produced identical
JavaScript to `1a84ce40a`, SHA256
`95abd5e7551dfa47034a75432429834eea2af50675caff38e62da1f4f70092ea`
for the annotated player script. The running executable remains explicitly
labelled `1a84ce40a`; no newer binary identity is claimed.

The live pipeline correction at the top of `docs/DEVELOPMENT_PIPELINE.md`
explicitly supersedes older automatic full-qualification instructions:
main-bound PRs use `.forgejo/workflows/main-fast-lane.yml`, full CI is
manual/release-triggered, and ready state starts the lane after review.
The actual Main promotion gate requires affected fast-lane jobs and current
head/base refs. This agrees with the human's fast-lane-only direction.
No ready transition, unit execution, full-CI dispatch or final review ran.
The required Fable pause after the final adversarial review still applies.

The new-source full campaign has durably presented all fifteen manual
changes and its initial actual Auto stage. Copied canonical first-window
AVC/AAC independently decoded without errors; candidate 1080p→720p join
at six seconds advances from 5.958333 to 6.0 seconds, exactly one frame
at 24 fps. Actual appended-artifact binding awaits the final campaign
receipt; physical output remains unmeasured. The full result is pending.


### 10.183 · New-source full Chrome passes and copied target binds

Behavior source `1a84ce40a` PASSED the full unchanged twenty-change
qualification: fifteen manual plus five actual Auto stages, heights
1080/720/1080/720/1080. Maximum/mixed p95 callback gap was 66.8 ms;
zero hitches, stalls, drops, waits or reopens; one durable session/player.
TTFF was 2.669 seconds and observed clock 1.001x. End counts were
2/0/0/0 with the daemon alive. The bounded supervisor finished zero and
removed its owned runtime. Main remained `342521018`.

The 754 producer samples contained 709 one-video/one-audio, sixteen
two-video/one-audio, nineteen empty, nine unclassified-only and one
one-video/one-audio/one-unclassified sample. The unclassified process
is not retrospectively assigned a role; exact between-sample overlap
and physical output queues remain unmeasured. Fifteen canonical media
copies totaling 12,583,159 bytes were preserved.

The 720p segment covering 6..8 seconds has SHA256/artifact id
`2bb789391f7727e30f8894d016f93901caca3e71702b08e407196b1d52ffa180`,
matching the actual appended receipt at 144..192 ticks / 24. First target
callback was at 6.083333 seconds. Both copied AVC renditions decode
without errors through the candidate six-second join, with a 1/24-second
PTS step; copied shared AAC also decodes cleanly. Independent appended-
receipt binding is missing for the incumbent 4..6-second copy and AAC,
so a fully bound two-sided presentation join is not claimed. Physical
display/audio remain unmeasured.

All final reports/census/media copies are local in ignored evidence storage.
The later Player change is JSDoc only and emits identical JavaScript; the
measured executable identity remains explicit rather than relabelled.
Compiler verification of the latest committed tree and a scoped lost-
acknowledgement reservation probe are next. No units or final review ran.


### 10.184 · Exact-tree compilation and durable append acknowledgement replay

Committed source `75c9c7ba3` built with verified Rust 1.97.1 in 1m34s
on the isolated Linux compiler. The source-only archive contained neither
`.git` nor repository credentials. No units executed.

The scoped Chrome lost-append-acknowledgement probe PASSED against that
executable. After actual SourceBuffer completion, the helper verified the
exact requested intervals in the durable ledger and dropped one HTTP 200
response. The client retried the identical payload at sequence 21 and
received the identical canonical receipt, SHA256
`d7625811e3e821a22c552420f9917a68834c36370078bc054a4edf39655307c3`.
720p subsequently presented on the same session/player, maximum callback
gap 50.1 ms, zero new stalls/hitches/drops; End counts 0/0/0/0.
The owned daemon/browser/runtime were cleaned up. This is browser and
protocol evidence, not physical display/audio or takeover qualification.

Probe attempts 1 and 2 remain FAILED: their helper incorrectly required
media arrays inside the canonical replay receipt, which deliberately clears
those arrays. Actual append facts reside in the accompanying ledger. The
corrected third helper proves those exact facts before injection and checks
canonical receipt equality on replay. No production patch was needed.
Reports use stem `continuous-chrome-75c9c7ba3-targeted-append-ack-loss3`.

After the human reported unlock, 17promax was paired and reachable, but
the bounded separate lab-app retry received Locked refusals and then
CoreDevice error 4000: remoteService XPC unavailable. No lab process or
playback was confirmed; backend/proxy/runtime were cleaned up. Mac lock
inspection also still reported locked. The human is away from home, so
physical-device retries are suspended while independent work continues.
Foreground reservation pressure and broader owner/source/platform evidence
remain open. Final review has not started; the Fable pause remains.


### 10.185 · Two foreground viewers exhaust capacity and Retry retains ownership

Source `75c9c7ba3` PASSED the scoped two-viewer capacity probe, receipt
`continuous-chrome-75c9c7ba3-targeted-foreground-pressure1`. Two isolated
Chrome profiles presented the generated fixture at 1080p and 480p. The
worker reported nine software credits occupied with a 32-credit limit.
Only the isolated lab limit was then set to the measured occupied count,
nine. The optional 720p request retained the first viewer's 1080p stream
and saved `720` preference; occupied capacity remained nine of nine.
After restoring the 32-credit limit, explicit Retry presented 720p on the
same session/player. Its maximum callback gap was 66.7 ms, with no new
stalls/hitches/drops. The second viewer retained its 480p session and
advanced normally, maximum gap 94.6 ms. Its one startup dropped frame
predated pressure and remained one; zero lifetime drops are not claimed.
Both viewers' End counts were 0/0/0/0.

The raw census includes three playback-or-unclassified children and one
separately identified caption probe. This proves a bounded occupied-pool
refusal/retry with two actual foreground viewers; lowering the lab budget
is an explicit experimental intervention, not evidence for all real-load
or physical-resource-pressure scenarios. Autonomous native entitlements,
source-reader contention and multi-node takeover remain unmeasured.
Owned browser profiles, daemon and runtime were cleaned up. No units or
final review ran. Multi-owner/source/platform qualification remains open.


### 10.186 · Three-voter preflight passes; mixed ingress exposes relay stack overflow

The isolated three-voter preflight on executable `75c9c7ba3` PASSED.
Three distinct voter processes on the approved physical host retained one
logical server identity and appeared as three activity workers. All joined
processes stopped and the owned runtime tree was removed. Receipt:
`continuous-cluster-75c9c7ba3-preflight1`. This is a same-host environment
proof, not playback, multi-host networking or takeover qualification.

The first mixed-ingress playback attempt FAILED before its first frame.
Catalog/session creation was routed to voter B, while media/quality requests
went through ingress A. Voter B created media but then aborted on
`tokio-rt-worker` stack overflow while serving the authenticated relay.
The browser had no confirmed session or durable session-start event.
The three-process environment was cleaned up; failed report and bounded
node logs use stem `continuous-chrome-75c9c7ba3-targeted-mixed-owner1`
and `continuous-cluster-75c9c7ba3-mixed-owner1-node-*`.

The relay dispatcher directly embedded every resource future in its async
state. Each resource await now boxes its future, keeping that dispatch
frame bounded without increasing worker stacks or changing authorization,
resource routing, inherited deadlines or response semantics. A new unrun
regression checks actual dispatch/authenticated-handler future footprints
against a 128 KiB ceiling without constructing or polling daemon state.
Pinned Rust 1.97.1 `cargo check --locked -p plurxd --tests` PASSED
in 1m32s; it compiled test sources without executing them. Normal hook
and exact-source runtime verification of the patch are pending. No units or final review ran.


### 10.187 · Relay stack fix compiles and mixed-owner switching passes

Fix `3983c6cef` PASSED pinned Rust 1.97.1 production/test-source check
in 1m32s, the normal catalog/formatting/workspace-all-target Clippy/served
JavaScript hook in 47.6s, and the exact committed Linux build in 1m32s.
The future-footprint regression compiles but remains unrun. All 214 PR
regression fields resolve statically; no units have executed.

The fourth mixed-ingress probe PASSED against that executable. Catalog
and session creation went through voter B; twenty-one quality exchanges
and media went through ingress A. The durable session/incarnation/owner
B/epoch 1 tuple remained unchanged while 720p presented on the same
element/Hls/MediaSource/buffers/session/player. Maximum callback gap
was 88.8 ms, zero stalls/hitches/drops, one actual durable parent start
across node-local event streams. TTFF was 9.272 s, observed initial clock
0.961x. No worker stack overflow occurred, without increasing stacks.

Playback-or-unclassified End counts across all three still-live daemons
were 0/0/0/0. Raw counts were 1/2/1/1, each identified by its exact
caption-probe arguments; those children remain visible in the receipt.
All three software-credit counts were zero at the final worker snapshot.
Owned browser, proxy, daemons and runtime trees were cleaned up; helper
exited zero. Report: `continuous-chrome-3983c6cef-targeted-mixed-owner4`;
bounded node logs: `continuous-cluster-3983c6cef-mixed-owner4-node-*`.

Post-fix attempts 2 and 3 remain FAILED. The helper first assumed peer
Activity rows exposed session ids and that ingress playback events covered
other nodes; both are intentionally node-local/private surfaces. It then
incorrectly required nonzero publication time, although ordinary confirmed
activations use zero for immediate publication. Corrected proof reads the
exact durable owner tuple read-only on the isolated leader, accepts only
already-publishable active rows, and aggregates node-local start events.
No additional production patch was needed for those helper failures.

This is three logical voters on one physical host, not a multi-host network
partition drill. Owner loss/takeover, older-peer runtime negotiation, broad
source/load coverage, Firefox continuity and native physical evidence remain
open. The Fable pause after the final adversarial review still applies.


### 10.188 · Abrupt owner loss exposes surviving paused producers

The exact-source `3983c6cef` owner-loss probe FAILED before recovery.
After the passing mixed-ingress 1080p→720p switch, it SIGKILLed only its
owned voter B daemon (PID 2259620). Ten seconds later, two pre-recorded
FFmpeg identities remained: PID 2264832, birth tick 116240730, stopped;
and PID 2265374, birth tick 116241841, sleeping. The helper requested
SIGTERM and failed the retirement bound. The stopped child remained live
and was subsequently SIGKILLed only after verifying its exact birth tick
and ffmpeg identity; disappearance was confirmed. The other identity had
already disappeared. Owned runtime trees were removed. Surviving A/C
census zeros do not prove retirement of B's orphaned children.

Receipt: `continuous-chrome-3983c6cef-targeted-owner-loss1`; bounded logs
and durable diagnostics remain beside it. No takeover/recovery success
is claimed and the failed receipt is preserved.

The Linux launcher had no parent-death lifetime contract. Broken media
pipes cannot retire a SIGSTOPped producer. Linux's parent-death signal
follows the creating thread, so installing it on temporary blocking-pool
launches would also kill healthy children when those workers retire.
The fix routes Linux spawns through one persistent process-lifetime thread,
entering the originating Tokio reactor for each spawn. Pre-exec ownership
sets SIGKILL and checks the parent identity to close the fork/setup race;
failure refuses spawning. Priority failures remain best effort. Ownership
is installed before custom probe exec hooks as part of their existing early
priority setup. Other platforms retain their existing launch path.
See the [Linux parent-death contract](https://man7.org/linux/man-pages/man2/PR_SET_PDEATHSIG.2const.html).

A new unrun regression deliberately retires the launching caller thread,
proves its stopped child stays alive while the owner is healthy, then kills
the owner and requires the exact child's exit. Build/hook and repeat runtime
qualification are pending. No unit tests or final adversarial review ran.


### 10.189 · Parent-death cleanup passes; recovery remains failed

Fix `def84f8c5` PASSED the normal hook (1m31s), exact committed Linux
production build (2m23s), and Linux core all-target Clippy with
`--features hiqlite-store -- -D warnings` (1m12s). Test sources compiled;
no units executed. All 215 regression fields resolve statically.

The second owner-loss probe PASSED the focused crash-retirement condition:
voter B PID 2280386 was SIGKILLed and neither of its two pre-recorded
children survived the ten-second bound. Its preceding mixed-owner quality
switch also passed. TTFF was 9.159 s, observed initial clock 1.002x.

The overall receipt remains FAILED. Playback exhausted its old buffer at
21.957 seconds and did not advance beyond it within the 150-second recovery
window. A stall-restart attempt produced a second durable parent start,
but the browser still held its old public session/family with 503 schedule
refusals. Three replacement-family producers on A remained stopped after
End at 0/1/3/5 seconds. The probe never reached a healthy companion switch.
The parent-count error additionally records two starts against the original
one-parent allowance; the helper only permits a second parent after recovery
has actually been proven, which did not happen here.

Receipt: `continuous-chrome-def84f8c5-targeted-owner-loss2`; diagnostics
and bounded node logs use the same source/stem. All owned daemons/browser/
proxy/runtime trees were removed. Exact replacement producer identities
2287228/116432026, 2287229/116432028 and 2287230/116432030 were checked
again after daemon cleanup and were gone. Runtime directories were absent.
The failure does not leave live orphaned work. Recovery/create/attachment
ownership is the next investigation; no success or complete qualification
is claimed.


### 10.190 · Refused continuous starts need an explicit disposal owner

The third owner-loss trace reproduced the recovery and End failures on
`def84f8c5`. Targeted HTTP receipts show the replacement continuous start
received 503 `media_session_handoff_pending` after roughly eight seconds.
The same failed lifetime retained manual 720p. The create-retry context was
`change`, so it abandoned the retry, while the server's cancellation-independent
handoff owner retained three paused producers behind its existing response-
lifetime safety boundary. No replacement playback or family bootstrap reached
the browser. This explains the frozen old attachment and hidden family; it
is not evidence that the ownership fence may be shortened.

Receipt: `continuous-chrome-def84f8c5-targeted-owner-loss3`; selected HTTP
request/response facts: `continuous-def84f8c5-owner-loss3-network`; quieter
bounded node logs retain the create/activation path without TLS debug flood.
Crash retirement again passed. Overall recovery remains failed.

Continuous-only handoff-pending refusals now expose the exact unpublished
session's release capability, both on initial activation and same-request
replay. They do not publish the family's media or relax any safety boundary.
The web parser accepts this capability only for that code and a UUID shape.
The bounded retry owner holds it during backoff, releases it on refusal,
abort/supersession or exhaustion, and transfers it on a successful response.
The predecessor is never substituted as the cleanup target. Legacy refusals
retain their shape. A new unrun regression covers refusal, successful replay,
cancelled backoff and malformed/unbound capability fields.

Pinned Rust 1.97.1 daemon test-source check PASSED in 29.51s; served-source
and test-file JavaScript syntax checks pass. Normal hook, exact Linux build
and focused disposal qualification are pending. No units or final review ran.


### 10.191 · Terminal successors must release background handoff ownership

Source `aa2847fca` passed its normal hook, exact Linux build and Linux
all-target daemon Clippy. The scoped disposal receipt
`continuous-chrome-aa2847fca-targeted-handoff-disposal2` PASSED: three
crashed-owner children retired, the exact unpublished family DELETE settled
in 364 ms, replacement producers retired, and End raw/playback counts were
0/0/0/0. Saved manual 720p survived. Two fault-window stalls remain;
this proves disposal, not automatic recovery. The first disposal receipt
failed a helper assumption that a no-body 204 must emit loadingFinished;
the corrected helper treats HTTP 204 as completion and separately checks
physical producer retirement.

The shipped Retry action then FAILED in
`continuous-chrome-aa2847fca-targeted-owner-retry1` with
`transcode_capacity_pending`. Only two durable parents started. Exact
family disposal stopped its producers but its background handoff retained
the replacement permit through the old owner's response safety window.

The armed handoff now polls its exact successor alongside predecessor
projection. A confirmed terminal successor or changed owner ends the wait
and releases its guard. Missing rows, lookup errors and timeouts remain
unknown and do not authorize release. This path performs no publication
completion and shortens no response safety boundary. The existing
predecessor-only fast path is unchanged. An unrun regression holds a permit
while a successor is active, durably ends it, and checks prompt release
with terminal publication still blocked. Pinned Rust 1.97.1 daemon test-source compilation PASSED in 13.49s.
Normal hook PASSED (Clippy 43.30s, served JavaScript syntax clean).
Exact committed Linux build `3c5e6d93b` PASSED in 1m36s.
Focused Retry requalification is running.
No units or final review ran.


### 10.192 · Explicit Retry after abrupt media-owner loss

Exact executable `3c5e6d93b` PASSED
`continuous-chrome-3c5e6d93b-targeted-owner-retry2`. This is the repeat
of the failed explicit Retry case, not a rerun of unit suites. Three logical
voters share one physical lab3 host. Initial creation runs through B and
quality ingress through A; the healthy initial 1080p→720p switch retains
its exact route and presentation pipeline.

Owned B daemon PID 2347373 received SIGKILL. Both recorded child identities
retired within ten seconds. The failed replacement returned its own pending
release capability and its DELETE settled in 338 ms; unpublished producers
retired. The old attachment and saved manual 720p remained intact. One
fault-window stall is retained, so no seamless or automatic recovery is
claimed.

The shipped Retry action then restored controlled 720p on surviving A,
with an active durable route and publication_ready_at_ms=0, in 14.358s.
It advanced beyond the old recorded buffer frontier. The advertised 480p
companion subsequently presented in that same recovered session/player;
maximum callback gap was 66.7 ms with no added stalls, hitches or drops.
Exactly three parents started: initial, disposed refused family, successful
Retry. End raw/playback child counts were 0/0/0/0. Initial TTFF was 8.391s,
observed initial clock 0.957x and initial maximum gap 94.0ms. Selected HTTP,
ledger diagnostics and bounded node logs carry the same source/stem.
The helper exited 0 and removed owned browser/proxy/daemons/runtime trees.
Multi-host partitions and physical display/audio remain unmeasured.

Current main remains `342521018`, already integrated. Pinned test-source
compilation, normal hook and exact Linux build passed; Linux all-target
daemon Clippy PASSED in 1m23s. A read-only cleanup check found no
owned live daemon or current-source runtime directory. No units or final
adversarial review ran.


### 10.193 · Build the real older peer before negotiation qualification

Committed main `342521018` predates the continuous catalog/session routes.
Its actual Linux executable was built with verified Rust 1.97.1 in 2m22s
from `git archive origin/main` source only. Candidate executable `3c5e6d93b`
was preserved under the same approved owned root. Committed candidate source
was then restored and exact `2d79e2e22` Linux compilation PASSED in 2m22s.
No repository metadata or credential was transferred.

The prepared mixed-version runtime uses candidate binaries for A/C and
actual main for B, with exact build/command/config assertions. The candidate
browser and ordinary ingress are on A; continuous negotiation and legacy
creation go through B. It requires an actual 404/405 from the old route,
retained initial manual 1080p, no false continuous enrollment, and a shipped
manual prepared 720p change. Its request trace contains no synthetic refusal
or response rewriting. Runtime qualification is running. No units or final
adversarial review ran.


### 10.194 · Actual main refuses the incompatible schema join

`continuous-chrome-3c5e6d93b-targeted-older-peer1` remains a FAILED harness
receipt, before browser launch. Main-build B did not become healthy:
its bounded log explicitly reports `join_incompatible`, because the
candidate join token declares schema 71/protocol 4..=4 while actual main
implements schema 69/protocol 4..=5. This is a real durable schema admission
refusal, not a fabricated HTTP response. No compatibility or migration
check was weakened. The helper removed its owned daemons/runtime tree.

The follow-up `old-server2` runtime uses separate candidate/main lab
clusters. Browser assets come from candidate `3c5e6d93b`; every API request
runs against actual main `342521018`, with its own generated lab identity.
The proxy forwards responses without body/status rewriting. This measures
new-client/old-server endpoint negotiation and prepared manual playback,
not a mixed-version cluster whose schemas cannot join. Actual schema
refusal remains separately recorded. Runtime is running; no units or final
adversarial review ran.


### 10.195 · Old-server prepared seam refuses an unproven alignment

`continuous-chrome-3c5e6d93b-targeted-old-server2` remains FAILED. The
new client received actual main's 404 continuous catalog response and
played manual 1080p without continuous enrollment. A 720p prepared offer
arrived after 4.820s and buffered, but decoded overlap proof refused
`lost-alignment` at the incumbent-frame phase: four warm callbacks,
zero bad frames, 18ms last-frame age and 88ms drift. The incumbent remained
advancing at 1080p through film 102.603s, readyState=4, with no video error
or dropped frame. Exactly two parents started, initial plus refused staged
successor. End raw/playback counts were 0/0/0/0 and owned resources retired.
The helper's original one-parent allowance also rejected the staged parent;
that does not establish recovery or seamless presentation.

The next compatibility probe preserves this optional-refusal outcome and
requires saved 720p plus the shipped explicit Apply with restart action if
the prepared seam cannot earn proof. No presentation tolerance is widened,
no native policy changes, and no production patch was made for this probe.
No units or final adversarial review ran.


### 10.196 · Old-server negotiation and explicit manual restart pass

`continuous-chrome-3c5e6d93b-targeted-old-server4` PASSED. Actual main
`342521018` returned catalog 404; the candidate web client played retained
manual 1080p without false continuous enrollment. Its optional prepared
720p offer could not earn decoded alignment and retained the incumbent
plus saved 720p. The shipped Apply with restart action then presented
720p in a new session on actual main. Exactly three parents started:
initial, refused preparation, explicit restart. The measured manual action
through restored target took 12.839s. Initial TTFF was 11.414s and clock
1.001x. End raw/playback child counts were 0/0/0/0; helper exited zero and
removed both separate lab runtimes, browser and proxy. This is explicit
restart compatibility, not a seamless prepared handoff or mixed-schema
cluster admission.

The `old-server3` receipt remains FAILED: the helper incorrectly expected
a boolean from the async UI action, which returns no boolean after starting
playback. It recorded three parents and closed too early. The corrected
helper verifies eligibility before calling the unchanged shipped action,
then judges actual presentation. No production patch or tolerance change
was made. Actual main's schema-69 vs candidate schema-71 join refusal
continues to apply. No units or final adversarial review ran.


### 10.197 · Separate callback dispatch from display estimates

Exact `2d79e2e22` focused headed Firefox runtime
`continuous-firefox-2d79e2e22-headed3-software-output1` remains FAILED:
all three targets presented, but one callback interval was 101.58ms against
100ms. TTFF was 2.739s, clock 0.998x, with zero hitches/stalls/drops and one
parent. The owned Xvfb camera completed 7,200 timestamped crop checksums over
120s; its exit was zero, while the runtime's third change extended beyond
that capture. The supervisor exited the harness with failure, retired its
display and removed its runtime. No physical display/audio or content-order
proof is claimed from a checksum crop.

The failing callbacks advanced expectedDisplayTime from 71848.72 to
71933.34ms: 84.62ms. The first callback ran at 71831.76ms, roughly one refresh
before that display estimate; the next callback arrived at its estimate.
Media PTS advanced 69.5→69.583333 and presented-frame count 1669→1671.
This accounts for the 16.96ms difference between display and dispatch
spacing. Estimated wall-clock alignment with the Xvfb sample shows multiple
crop changes through that interval, consistent with continuing rendering;
camera startup/clock uncertainty and crop semantics remain unqualified.

The [requestVideoFrameCallback specification](https://wicg.github.io/video-rvfc/)
distinguishes callback dispatch from expected display time and explicitly
permits a refresh-late callback. The qualification harness now uses sane,
monotonic display estimates with advancing frame evidence for its existing
presentation-gap bound, while retaining raw callback maxima, endpoint
records and per-stage percentiles separately. Missing/stale/wrong-clock or
nonadvancing evidence falls back to dispatch timing. Open gaps and real
compositor gaps still fail. The 100ms bound, backward-frame and drop/stall
checks are unchanged. This corrects measurement; it does not fix Firefox
rendering or retroactively pass an older receipt. Browser display estimates
remain different from physical output evidence.

A new unrun regression uses the exact captured timings, rejects a real
compositor stall, invalid/missing/backward metadata and an open blackout,
and confirms raw callback diagnostics survive. Node syntax checks pass.
Normal hook passed (pinned Clippy in 36.89 seconds and 72 served JavaScript
syntax checks); the exact committed Linux build passed in 1m31s. The
focused new-harness result is recorded below. No units or final adversarial
review ran.


### 10.198 Exact Firefox timing correction qualification and raster diagnosis

`continuous-firefox-067788318-headed3-software-output2` **FAILED** on one
backward-frame hitch and two dropped frames. All three manual targets
presented; maximum/p95 presentation spacing was 85.58ms and raw callback
spacing was 85.60ms. First frame took 2745ms, measured clock rate was
1.002x, and the same session/player retained one parent. There were no
stalls. End producer counts were 0/0/0/0, capture exited 0, and the
supervisor removed its owned display/runtime. No Auto stages ran.

At callback 20901.24ms, Firefox reported media time 18.916666s while the
element clock was 18.542809s; the next callback at 20935.42ms reported
18.583333s with element clock 18.583462s. Presented-frame counters advanced
455→456 and both frames were 720p on the same session. The raster hashes
differ. Comparing those 64×36 rasters against 30 decoded generated-source
frames with four scaling algorithms best matches 18.541667s then
18.583333s, which advance normally. Mean RGB errors remain substantial
(approximately 16–18): the actual delivered AVC segment was not preserved,
so this is diagnostic evidence only. It does not erase the hitch/drop
failure, prove physical output, or justify replacing media time with the
element clock; doing that could hide real A/V skew.

The follow-up bounded probe
`continuous-firefox-067788318-headed3-artifact-binding1` captures suspicious
rasters with the exact family and canonical append ledger, then fetches
only their corresponding immutable video segments and initialization maps.
Each copied segment must match its append receipt SHA-256 before an
independent decoder comparison. Copies are bounded to six segments, eight
MiB per segment and a 256KiB initialization map; each request has a ten-second
deadline. The early generic spool is disabled to avoid filling the budget
with unrelated AAC. The three manual changes passed, and the first actual
Auto target presented; the remaining Auto stages are still running. This
focused diagnostic does not replace the full fifteen-manual/five-Auto
campaign. Phone qualification remains paused while the human is away.


### 10.199 Reset callback diagnostics with each actual Auto stage

The new display/dispatch measurement already resets both clocks for each
manual switch. Inspection found that `measureAuto` still reset only the
primary presentation clock, so its raw callback maximum could carry over
from an earlier Auto stage. It now clears the raw maximum and endpoint
record at the same stage boundary. Presentation timing, hitch/stall checks
and all qualification thresholds are unchanged. The source-067 diagnostic
therefore retains trustworthy raw maxima, but its reported raw per-Auto
stage values are cumulative rather than independently scoped. Node syntax
checks pass; no unit tests were executed.


### 10.200 Bound the artifact diagnostic independently of Auto qualification

`continuous-firefox-067788318-headed3-artifact-binding1` ended with
`deadline_exceeded` at its fixed 600-second supervisor bound. It entered
Auto only after the three-manual result passed and logged three actual
Auto presentations before the timeout. No terminal raster/artifact report
was produced: the helper collected it after the campaign, so the budget
cutoff left no comparison evidence. This is a failed helper attempt, not a
full campaign pass. The supervisor retired the owned display, removed the
runtime and a separate exact-runtime process census found zero survivors.
Its log/supervisor receipt and the previous failed source-067 raster/source
comparison receipts were preserved in the independent clone's ignored
evidence directory.

Committed candidate `087e27680` passed the normal hook (pinned Clippy
36.59 seconds, catalog lint, formatting and 72 served JavaScript syntax
checks), then its exact source-only Linux build passed in 1m38s. The
corrected `continuous-firefox-087e27680-headed3-artifact-binding2` explicitly
uses the shipped lab's manual-only runner, saves its bounded artifact and
raster evidence before End, and retains the same 600-second cleanup bound.
It is running; full fifteen-manual/five-Auto qualification remains separate
and requires a campaign-appropriate bounded supervisor. No units or final
adversarial review ran.


### 10.201 Corrected focused Firefox run and full campaign start

`continuous-firefox-087e27680-headed3-artifact-binding2` **PASSED** its
manual-only case: three targets presented, maximum presentation and raw
callback gaps 85.58ms, no suspect raster samples and four browser-reported
dropped frames. The suspect-metadata condition did not reproduce; the
artifact index is empty, so this run provides no new raster/append identity
comparison and does not resolve the previous source-067 failure. End
producer counts were 1/0/0/0, helper exit 0, owned display retired and
runtime removed. Immediate retirement remains visible rather than being
reported as zero. Physical output is unmeasured.

The full
`continuous-firefox-087e27680-headed20-artifact-binding1` is now running on
the same exact compiled source: fifteen manual changes followed, if they
pass, by five actual Auto stages. The helper has a 1800-second supervisor
bound and exports changed diagnostic raster/artifact state every fifteen
seconds, so a later timeout cannot discard every capture. Copied video
bytes remain bounded and compared with canonical append receipts. The
software-display crop capture covers only the first 120 seconds and stays
diagnostic. No thresholds were widened, no old receipt rescored, and no
units or final adversarial review ran.


### 10.202 Full current Firefox campaign: one coalesced observation remains unqualified

`continuous-firefox-087e27680-headed20-artifact-binding1` **FAILED** the
unchanged 100ms quality-window p95 bound at 168.94ms. All fifteen manual
targets presented on one session/player. There were zero reported
hitches/stalls/backward callbacks, seven browser-reported dropped frames,
TTFF 2729ms and measured clock rate 0.999x. No Auto stages ran. End producer
counts were 0/0/0/0; the helper exited 1, retired the owned display and
removed its runtime. Periodic capture reported no error, no suspect
raster rows and an empty artifact index.

Fourteen transition-window maxima were approximately 84.94–85.68ms. The
fourteenth window (720p incumbent, requested future 1080p) contained
callback/display times 759236.58→759405.52ms, media time
756.791666→756.958333s and compositor presented-frame counts 18164→18168.
Element clocks were 756.794277→756.958671s. Both endpoints remained 720p
on the same element/session. The request began near film 750.375s and its
1080p target first presented at 812.083333s: this observation occurred
during incumbent playback, not at the rendition handoff.

The four-frame compositor-count advance agrees with the four-frame media
advance, suggesting callbacks were coalesced rather than pictures skipped.
That does not establish the timing of the intermediate images: dividing
the gap by the count could conceal an actual held picture. The independent
software-display capture covers only the first 120 seconds, so it cannot
resolve this late observation. The failure remains failed; no threshold or
hitch rule is changed. Further focused independent display evidence is
needed before repeating a full campaign.

The separate bounded target CPU/source-reader contention probe starts only
after this runtime's cleanup. Its two owned foreground viewers retain
normal pool settings; an owned competing decoder and the new 720p target
share one CPU temporarily, with per-process identity, CPU/I/O samples and
a bounded affinity restoration/worker retirement. This measures actual
decode/read contention, not physical disk pressure or shared-reader
fairness. No units or final adversarial review ran.


### 10.203 Actual target CPU/source-read contention preserves the incumbent

`continuous-chrome-087e27680-targeted-target-source-load1` produced a
**PASS** receipt. Two actual foreground viewers presented 1080p and 480p
with the normal software pool at 9 used / 32 allowed; no pool limit was
lowered. An owned competing source decoder and the new 720p target shared
one CPU. Ten samples recorded concurrent target/workload activity: over
the comparable span the worker consumed 896 CPU ticks and read 29,626,667
characters, while the target consumed eight CPU ticks and read 872,928
characters (100 ticks/second). Both physical `read_bytes` deltas were zero.
This exercises real decode/read contention, not disk pressure or
shared-source-reader fairness.

The optional target retained healthy 1080p while saved quality remained
720p. After workload retirement and target affinity restoration, shipped
Retry presented 720p in the same session/player, 60.285 seconds after the
request at the existing append frontier. Maximum observed gap was 50.10ms,
with zero added hitches/stalls/dropped frames; the competing 480p viewer
also remained continuous. End producer counts were 0/0/0/0. The remote
daemon, worker and all owned native/browser runtimes retired. The local
Node wrapper lingered after its passing report and resource cleanup; its
exact command/PID was verified and terminated, giving cleanup exit 143.
This is recorded separately from the passing playback receipt.

### 10.204 Independent encoded frame-clock instrumentation

The generated continuous MPEG-4 source now contains a versioned optical
frame clock in the video itself: a guard byte, 24-bit frame counter and
checksum, sampled from high-contrast cell centers. The small clock plane
uses [FFmpeg geq](https://ffmpeg.org/ffmpeg-filters.html#geq), whose `N`
starts at zero, then overlays it before encoding; no fonts or browser DOM
clock are required. The fixture filename changes to `clock-v1` so a cached
unclocked source cannot be reused. Fixture verification requires 24fps and
independently decodes its first 24 encoded counters.

A conservative decoder rejects ambiguous pixels, corrupt guards/checksums
and malformed buffers. Capture analysis requires an explicit time window
and keeps sampling holes, missing pixels and backward counters visible.
It reports both observed lower and conservative upper held-picture bounds;
it never divides a gap by a counter advance. Two authored, unrun
regressions cover independent on-wire pixels/corruption and actual held
pictures versus incomplete sampling. Node syntax passes. A tiny encoded
media prototype will qualify the codec/filter path before generating the
new long fixture or repeating browser campaigns. This instrumentation does
not widen the existing callback/continuity thresholds or claim physical
output. No units or final adversarial review ran.


### 10.205 Clocked media codec qualification and baseline capture calibration

Committed `65b068f77` passed normal catalog/formatting/Clippy (37.19 seconds)
and 72 served JavaScript syntax checks, then its exact source-only Linux
build passed in 1m33s with verified Rust 1.97.1. All 220 declared regression
fields resolve statically; no units executed.

`continuous-optical-clock-65b068f77-codec1` **PASSED** actual encoded
media/filter qualification: a two-second MPEG-4 1080p source and AVC 720p
companion each independently decoded all 48 optical counters, 0→47. Their
prototype media were removed. The generated source clock evaluates only a
42×2 plane before nearest-neighbor enlargement, keeping overhead small.
The versioned 1800-second fixture was then generated once (935,253,714
bytes). Decoded source-counter checks passed at 0s (0→23), 895s
(21480→21503) and 1799s (43176→43199); the temporary encoding file is gone.

The bounded
`continuous-firefox-65b068f77-optical-baseline1` no-switch calibration completed at film 750s for 45 seconds. Browser steady playback passed,
but independent capture remained **INCOMPLETE**: 21 unreadable samples
were confined to the first 171.52ms, with the first readable counter at
179.87ms. Capture had no sampling gaps, backward counters or skipped
counter values. Its 221.45ms conservative upper bound includes startup
uncertainty and cannot establish passing output continuity. End counts
were 1/0/0/0; helper exit 0 and owned display/runtime removed.

A separate baseline2 now uses a fixed 1000ms warmup after the first raw
capture packet before starting the 45-second steady window. It retains
all startup raw pixels/timestamps and counts unreadable startup samples
separately. The warmup is time based, never conditional on a passing
decoder result; no startup continuity claim is made. It requests an owned 1920×1200 Firefox
window, measures actual video/image geometry, and samples the encoded
clock's center strip through Xvfb at requested 120Hz. Raw RGB packets are
paired with their timestamp/checksum records. FFmpeg wall-clock timestamps
are preserved with a microsecond encoder time base; a tiny prior mechanics
probe confirmed their epoch domain. The final explicit browser measurement
window is compared with this independent captured counter stream. Missing
or ambiguous pixels, capture holes and held pictures remain visible; no
averaging over counter advances is permitted. Software-display pixels
remain different from physical Apple/Android display and audible output.
No units or final adversarial review ran.

Baseline2 completed with browser playback **PASS**, zero unreadable steady
pixels, no backward counters and no skipped counter values. Independent
capture remains **INCOMPLETE**: one 13.384ms sampling hole at +150.477ms
exceeded the unchanged 12.5ms maximum. Observed picture-hold lower/upper
bounds were 58.34/75.09ms. All startup evidence remains recorded (104
unreadable prefix samples); End and cleanup passed. Baseline3 now requests
240Hz capture, retaining the same fixed warmup and completeness limit.

Baseline3 at requested 240Hz completed with independent steady capture
**COMPLETE**: 10,803 measured samples, zero unreadable pixels, capture holes,
backward counters or skipped counters; picture-hold lower/upper bounds
58.37/66.64ms. The startup prefix retains 200 unreadable samples and is
excluded only by the fixed warmup policy. Browser steady playback passed,
helper exit 0, owned display retired and runtime removed. A focused
720p→1080p request starting at film 750s now uses the same calibrated
capture. It does not replace the full campaign or rescore older failures.
Current main remains integrated (`342521018`); no units or final review ran.

### 10.206 Late optical switch: wrong family attempt retained, corrected probe running

`continuous-firefox-65b068f77-optical-late-switch1` **FAILED**: the helper
started at 720p, enrolling the 480p/720p family, then requested out-of-family
1080p. The target wait timed out and two durable VOD session creates were
recorded. This repeats the known family-enrollment mistake in the diagnostic
helper; it is not evidence that a compatible family switched successfully.
Independent capture was complete over 21,630 measured samples, with zero
unknown pixels, capture holes, backward counters or skipped counter values;
its picture-hold lower/upper bounds were 71.11/79.75ms. Those pixel results
do not make the extra-session-create run pass. End counts were 0/0/0/0; helper
exit 1 and owned display/runtime cleanup confirmed.

The corrected `optical-late-switch2` starts at 1080p and requests 720p then
1080p, retaining the full campaign's 720p/1080p family. Its fixed warmup,
240Hz capture, strict completeness limit and existing browser thresholds
are unchanged. It is a focused diagnostic, not the full success series.
No units or final adversarial review ran.

### 10.207 In-family browser pass; full capture remains incomplete

`optical-late-switch2` passed browser checks: initial 1080p, 720p at film
764.083333s (12.671s request-to-presentation), then 1080p at 826.083333s
(61.643s at the existing append frontier). One durable session/player,
85.62ms maximum quality-cycle gap, zero hitches/stalls and two browser
reported drops. End counts 2/0/0/0, helper exit 0, owned cleanup confirmed.

The optical helper initially used `result.start`, which the quality-cycle
harness replaces with its final observation baseline. Consequently its
first analysis covered only the last eight seconds. Reanalysis of the
existing checksum-paired raw capture, from the fixed warmup end through
final observation, preserves the original analysis separately and does
not rerun playback. The corrected 83.024-second window has 19,925 samples,
zero unreadable/backward counters, one 12.878ms capture hole at +13.321s
and two skipped counter values at film 765.458333→765.541667s and
765.666667→765.750000s. Those skips coincide with the two reported browser
drops shortly after 720p presentation. Picture-hold lower/upper bounds
82.41/93.72ms. Independent capture remains **INCOMPLETE**, and these
results do not establish the required zero-skip switch series.

`optical-late-switch3` now records the correct full window directly and
adds bounded 25ms browser event-loop lag diagnostics to investigate the
observed skips. Thresholds, fixed warmup and playback behavior remain
unchanged. No blind full campaign was launched. Evidence/status commit
`77bbe1af3` passed the normal hook (Clippy 35.47s, 72 served script syntax)
and is pushed; running binary/source remains exactly `65b068f77`.
No units or final adversarial review ran.

### 10.208 Captured startup freeze precedes quality requests

`optical-late-switch3` passed browser checks: two in-family changes, one
session/player, 85.46ms maximum gap, zero hitches/stalls, four reported
drops; End 2/0/0/0 and owned cleanup passed. Full independent capture was
complete (19,450 samples, no unknown pixels or capture holes), but recorded
four skipped counter values and a 215.65ms lower/229.54ms upper picture
hold. Event-loop lag peaked at 25ms, giving no evidence of a comparable
main-thread stall.

The long hold and all four skips were at film 751.291667→751.583333s,
before the first quality request's recorded outgoing position 751.625s.
Both quality transitions subsequently had no captured skips. An 83.42ms
lower hold was observed shortly after 720p presentation at 762s. This does
not turn the full post-warmup capture into a healthy startup result or
resolve the older full Firefox failure.

`optical-late-switch4` now records exact browser Unix timestamps immediately
before each actual `setQuality` call. It analyzes first quality request
through final observation, and separately retains the entire post-warmup
capture and raw startup prefix. Independent switch-window failures now
fail the new helper's run: incomplete capture, backward/skipped counters,
or a conservative held-picture bound over the unchanged 100ms limit.
This is an explicitly scoped switch measurement, not retrospective removal
of failing startup samples. No units or final adversarial review ran.

### 10.209 Independent pixels identify a false backward-hitch baseline

`optical-late-switch4` **FAILED** its existing browser hitch rule (one
backward-frame hitch), although both its full post-warmup and exact request
windows independently captured zero unknown/missing/backward/skipped counters
and an 83.29ms maximum conservative picture hold. Browser drops were zero;
event-loop lag peaked at 8ms. End 1/0/0/0, helper exit 1 and owned cleanup
confirmed. The failure remains failed.

Binding the offending callbacks to timestamp/checksum-paired optical pixels
shows reported 769.125→768.791666s while captured counters show
768.666667→768.750000s, within 1.83/1.44ms of the expected display timestamps.
Nearby element-clock samples were 768.709/768.750s. The earlier callback
reported a future PTS more than 400ms ahead of the clock and captured video;
its next ordinary callback became a false backward-hitch baseline.
[The API definition](https://developer.mozilla.org/en-US/docs/Web/API/HTMLVideoElement/requestVideoFrameCallback)
distinguishes compositor submission, expected display and media PTS; these
independent pixels demonstrate the mismatch for this receipt. An older
[Mozilla issue](https://bugzilla.mozilla.org/show_bug.cgi?id=1935253) concerns
cached old frames, but is not claimed to diagnose this current mismatch.

The hitch detector now preserves implausibly future media timestamps as
bounded anomaly receipts rather than updating its valid baseline or settling
presentation from them. It allows expected future display time, playback
rate, two nominal intervals and coarse 100ms clock rounding. The last valid
frame remains intact so the next callback still spans any real hold or back
step; existing hitch/continuity thresholds are unchanged. The lab exports
anomaly count/receipts alongside ordinary faults. One authored, **UNRUN**
behavioral regression covers future metadata, expected future submission,
false-back prevention, genuine backward frames, unsettled uncertain frames,
and a real late frame across a rejected outlier. Script syntax and diff
whitespace checks pass. Runtime qualification is pending; no units or final
adversarial review ran.

### 10.210 Exact measurement-fix replay: browser pass, capture incomplete

Committed/pushed `f7a6363a6` passed the normal hook (Clippy 38.06s, 72
served scripts), exact pinned Linux build (1m33s), and static resolution of
all 221 declared regressions. No units executed. Draft #774 has the current
source, evidence limits and new regression field.

`continuous-firefox-f7a6363a6-optical-late-switch1` **FAILED** because the
independent switch window had one capture hole above its strict 12.5ms
limit. Browser checks passed with zero hitches/drops; no future metadata
anomaly occurred, so runtime exercise of the new rejection is not claimed.
The 19,903-sample optical window contained zero unreadable/backward/skipped
counters and a 91.73/99.89ms held-picture lower/upper bound. End 0/0/0/0,
helper exit 1 and owned display/runtime cleanup confirmed. The failed
receipt remains failed while capture scheduling is investigated.

Private network mechanics also passed in three ephemeral user/network
namespaces: all three echo endpoints reachable, only B unreachable after
its private bridge link was cut, all reachable after restoration. Every
endpoint and bridge retired. This proves partition tooling only, not plurx
playback, physical multi-host behavior, or cluster recovery. Host networking
and production containers/services were untouched; Docker was not used.
No final adversarial review ran.

### 10.211 Capture scheduling calibration; framebuffer comparison running

The exact f7 replay's sole sampling hole was 24.711ms at +1.061s after
its first quality request. A separate no-switch calibration pinned only
owned camera CPU 0 and Xvfb CPU 2; all browser/daemon/workload affinity and
pool limits remained unchanged. Browser playback passed, but independent
capture remained **INCOMPLETE** on three sampling holes (zero unknown,
backward or skipped counters; 71.51ms upper picture-hold bound). End and
owned cleanup passed. This unsuccessful affinity approach is discarded.

A separate bounded paired baseline now compares X11 capture with read-only
sampling of the owned Xvfb XWD framebuffer. The latter reads actual pixel
coordinates, records real sample timestamps and checksum-paired RGB packets,
and bypasses synchronous X11 capture requests. No synthetic samples or
conditional waiting for passing counters are introduced. Both methods keep
startup uncertainty, capture holes and invalid counters visible. This is
software-display calibration only; physical output remains unmeasured.
No units or final adversarial review ran.

### 10.212 Private voter bootstrap passes; framebuffer calibration remains incomplete

Three actual `f7a6363a6` daemons bootstrapped as reachable voters in separate
private network namespaces on one physical host. Cutting only B's private
bridge port made B unreachable while A/C remained reachable; restoring the
port restored all three voters. All owned daemons, bridge and runtime were
removed. This is topology/bootstrap evidence only: it has not yet proved a
write through surviving quorum or playback under partition. A bounded
quorum-write/restoration probe is prepared and will start after display
calibration retires, keeping that calibration free from this startup load.

The paired framebuffer baseline completed with both methods **INCOMPLETE**:
X11 had one capture hole but no unreadable counters; read-only mmap had no
capture holes but 103 unreadable samples while painting was in progress.
Both had zero backward/skipped counters. The mmap upper hold bound includes
unknown-region uncertainty and is not a physical hold measurement. End,
helpers and owned cleanup passed; no failed capture was rescored.

The next paired baseline requires two identical raw pixel reads within a
fixed 2ms budget, independent of decoded counter validity. An unstable pair
is recorded explicitly as unknown; a stable corrupt counter is also unknown.
Raw pixel/timestamp/checksum evidence remains retained. No conditional wait
for a passing decoded counter is used. No units or final adversarial review
ran.

### 10.213 Consistent framebuffer baseline and actual private quorum write

The consistent-pixel framebuffer baseline completed with **COMPLETE** steady
capture: 10,805 measured samples, zero unknown pixels, capture holes,
backward counters or skipped counter values; 66.89ms conservative hold
bound. Its fixed retry budget is 2ms **after the first read**; the recorded
startup prefix remains separate. All helpers/display/runtime retired.
This is calibration evidence, not physical output or the full switch series.

The actual private three-voter quorum-write probe **PASSED**: while B's
private bridge link was down, A/C remained reachable and a replicated
settings change completed in 183ms. C observed it during partition; after
restoration B observed the same committed value and all voters were
reachable. Every daemon, bridge and runtime retired. No production host
networking/settings or other containers changed. This is real private
network/quorum evidence on one physical host, not playback under partition
or physical multi-host qualification.

After that cluster cleanup, a focused exact-f7 framebuffer switch probe is
running. It records before/after read timestamps, treats any whole read over
4ms as unknown, and conservatively adds measured read-span uncertainty to
picture-hold upper bounds. Both full post-warmup and exact-request windows,
as well as the paired X11 diagnostics, remain retained. Browser checks and
independent zero-skip/backstep/unknown/capture-hole and 100ms hold limits
must pass together. No units or final adversarial review ran.

### 10.214 Bracketed switch failure is during preparation, not decoder join

`optical-framebuffer-switch1` **FAILED**: browser quality-cycle p95/max
135.26ms exceeded 100ms; X11 pixels recorded a 141.14ms lower/150.14ms upper
hold and one skipped counter. Bracketed framebuffer capture was incomplete
on 22 unknown samples and one skipped counter; its whole-read maximum was
8.027ms, over the explicit 4ms budget. Its inflated upper bound includes
unknown-region uncertainty and is not a picture-hold measurement. Browser
reported one drop, zero ordinary hitches and zero metadata anomalies.
End 1/0/0/0, helper exit 1 and owned cleanup confirmed.

The X11 hold was at film 766.541667s, about four seconds after the 1080p
request at 762.500653s, while old 720p was still presented. Actual 1080p
presentation was at 824.125s, almost a minute later. This rules out that
particular hold being the decoder's resolution-change join. Event-loop lag
peaked at 16ms. The receipt remains a real unresolved software-display
continuity failure; it is not explained away by the earlier metadata fix.

A controlled private CPU-set experiment gives browser/display/capture
0–3,8–9 and the owned backend 4–7,10–15. Its first attempt **FAILED** before
media creation (uncalibrated video geometry, zero VOD creates), so it proves
no continuity outcome. The next attempt explicitly sets a 32-credit isolated
software pool, matching earlier scoped load probes, because visible CPU
count can affect automatic budgets. It records capacity and startup body/
player/video diagnostics. This is a distinct resource-condition experiment;
no production host affinity, configuration or acceptance threshold changes.
No units or final adversarial review ran.

### 10.215 CPU-separated switch passes X11 evidence; native sampler replaces slow observer

The exact-f7 second CPU-separated probe created playback and presented both
720p/1080p targets in one session/player. Browser checks passed: 85.50ms
maximum gap, zero hitches/stalls/drops. Paired X11 switch-window capture was
**COMPLETE**: 19,430 samples, zero unreadable pixels, holes, backward or
skipped counters, 83.26ms conservative picture-hold bound.

The overall receipt remains **FAILED** because the primary Python framebuffer
observer recorded 17 uncertain samples and a 6.236ms maximum whole read, over
the unchanged 4ms observer limit. Its inflated hold upper bound includes
unknown-region uncertainty and does not measure a physical hold. The isolated
pool was explicitly 32 credits; backend/client CPU sets were separated. This
is scoped resource-condition evidence and does not qualify default conditions.
End retired the final zombie by one second; all display/runtime resources
retired. No startup-state receipt was needed because startup succeeded.

A bounded native C observer now samples the same actual XWD RGB coordinates
with volatile reads, two identical byte reads within the fixed 2ms retry
budget, before/after timestamps and checksum-paired raw packets. Its whole
read limit remains 4ms; uncertain pixels remain unknown. It compiles with
existing host libraries under `-Wall -Wextra -Werror`, requires owned input/
output paths, captures at most 95 seconds and retires on SIGTERM. The focused
paired switch probe is running; it has not yet passed. No production setting,
acceptance threshold, unit test or final adversarial review changed.

### 10.216 Direct framebuffer observer is discarded; private ingress is proved

The bounded native observer reduced maximum whole-read duration to 0.099ms,
but still recorded 17 unreadable partially painted samples. The overall
focused receipt therefore remains **FAILED**. Browser checks passed at
85.52ms with no drops; paired X11 capture was **COMPLETE**, 19,895 samples,
zero holes/unknown/backward/skipped counters and 71.81ms conservative hold
bound. End 2/0/0/0 and all display/runtime cleanup passed. Neither failed
observer receipt is rescored. Read-only direct framebuffer sampling is
discarded as an acceptance method because byte stability cannot establish
paint completion. These passes remain scoped to explicit CPU/pool conditions.

A separate private-network ingress mechanics probe **PASSED**: a host
loopback-only socket inherited into a private network namespace forwarded
to its owned internal echo service. The exact response was received and
its child retired. No production interface, service or route changed.

The next bounded probe runs shipped Firefox playback inside a wholly private
network with three actual voters. It deliberately starts on B through mixed
ingress, cuts only B's network link, observes the saved manual choice and
surviving nodes while all daemons remain alive, then restores the voter
roster. This is partition/presentation-state mechanics, not an assertion of
seamless takeover or physical multi-host/display/audio qualification. No
units or final adversarial review have run.

### 10.217 Default-condition full campaign and fresh Android runtime preparation

Status commit `9e0a32796` passed the normal hook (Clippy 35.73s; 72 served
JavaScript scripts) and is pushed to draft #774. Main remains fully integrated.
All 221 regression fields resolve statically. Its source-only pinned Linux
build passed in 1m32s, after all previous private runtimes retired.

The default-condition full Firefox campaign is running on that exact source:
fifteen manual transitions followed by five actual Auto transitions, one
X11 observer, no affinity overrides or explicit pool override. Both the full
post-warmup and exact-request capture windows must satisfy the unchanged
completeness/counter/100ms hold bounds. The owned camera lasts at most 1950s,
supervisor at most 2100s; at least 3.5GB free was required before launch.
All other lab workloads remain off this host during capture. No pass is
claimed yet. Physical display/audio remain unmeasured.

The private three-voter playback probe **FAILED** before controlled initial
1080p playback (no presented first frame); it never cut B's network link.
All owned nodes, bridge and runtime retired. It proves no partitioned
playback. The next harness revision records bounded response classes and
startup body/player state so this failure can be diagnosed before repetition.

A fresh temporary API36 arm64 Android device is being prepared on the Mac,
with separate AVD/storage/emulator home and ADB port 5041/device 5580. The
user's existing AVDs and physical devices are untouched. The branch's debug
APK assembled in 46s with `:app:assembleDebug`; no unit task was invoked.
Emulator boot is bounded to 180s and lifetime to 2100s after boot, with owned
process/server retirement. It is a software-runtime opportunity while the
human is away, not physical-device or audible-output acceptance. Playback
will wait until the Linux capture retires. No units or final review ran.

### 10.218 Quota failure preserved; captures archived and compressed in flight

The first default full campaign on `9e0a32796` **FAILED** with a Node writable
stream EDQUOT error (-122) before producing its final JSON/JUnit receipt.
Supervisor exit 1, display retirement and runtime removal are recorded;
no manual/Auto count or continuity success is inferred from that incomplete
run. Global free `/tmp` space alone did not predict its write quota.

Forty-five owned RGB/timestamp files (1,467,150,783 bytes) were streamed into
a 20,255,368-byte compressed Mac archive. Every member's byte count and
SHA-256 matched its manifest before cleanup; every remote file was rechecked
against the same manifest before deletion. The archive is retained in the
independent clone's ignored reports. Its SHA-256 is
`bda402154a698cf0442bfbf8b455f89a0912f0fc7de97b0ece2f7ab5bfd13bce`.
No failed receipt was deleted or rescored.

The separately identified `optical-default-full2` campaign is running with
lossless streaming gzip storage. Each decompressed RGB packet is still
matched to its original paired MD5; incomplete packets/counts fail. The
measurement windows, cadence and completeness/counter/hold limits are
unchanged. Capture output grows in compressed form, reducing the space
needed while retaining original pixels. No other lab workload runs on its
host.

The fresh Android emulator booted in about 27s. Debug build 144 installed and
reached server discovery; no production login occurred. The APK is
83,809,218 bytes, SHA-256
`7e7a4203dbaf7a7d49bacfc653ff35474b4f14acf29aa6399afc976cd500b70c`.
Its isolated runtime startup receipt is retained. Playback remains queued
until the full capture retires. No units or final adversarial review ran.

### 10.219 Default Firefox failure preserved; Android player construction repaired

The second default Firefox campaign on `9e0a32796` **FAILED** after all
fifteen manual targets presented; no Auto stage ran. Callback p95/max was
170.080ms with eleven dropped frames and no hitches/stalls. The independent
request-window capture had 213,429 samples, zero unknown samples, seven
capture holes and eleven skipped counter values. Its largest held-counter
lower/upper bounds were 189.148/197.614ms. Both excessive callback intervals
occurred during target preparation, before target presentation; this is not
evidence of a failed resolution-change join. All owned display/runtime
resources retired. Original compressed pixels and paired MD5 rows are
retained; this receipt remains failed.

The fresh Android emulator connected only to the isolated generated-media
backend, opened its fixture and crashed on Play before session creation.
Its crash log identifies `getBackBufferDurationUs not implemented` in
Media3 player construction. Kotlin interface delegation left Java default
methods on the wrapper rather than forwarding to `DefaultLoadControl`.
The wrapper now explicitly forwards the current Media3 lifecycle, track
selection, back-buffer, startup and preload methods, preserving its existing
allocator ownership and controlled twelve-second loading budget.

A regression covering delegated lifecycle and startup/preload decisions was
authored. Production Kotlin, unit-test Kotlin compilation and debug APK
assembly passed in 14s; **no unit test executed**. The previous owned emulator
retired at its deadline, and a separate bounded emulator run is starting for
runtime verification. Its backend remains exact compiled Linux source
`9e0a32796`; the APK contains the Android-only uncommitted fix. Physical
output/audio remain unmeasured. Final adversarial review has not started.

The repaired APK enters the player and leaves the crash buffer empty, but its
controlled initial session then refuses before media presentation. The owned
backend's health endpoint returns 200. This is a separate failure, not a
playback pass. A separately identified temporary diagnostic APK records only
bounded app class/method/line identifiers; it contains no exception message,
URL, credential or media path. Its temporary source instrumentation was
restored immediately after assembly and will not land in the PR.

### 10.220 Android compact receipts validate against current ledger facts

The isolated wire diagnostic located the second refusal: a `scheduled`
acknowledgement was compact (empty media arrays), while its same-identity
current ledger held both exact reserved intervals and the shared audio pins.
The server intentionally stores media facts only once in its ledger; the
Android validator incorrectly required them in the canonical acknowledgement.
The temporary diagnostic source was restored before implementation.

Android now validates acknowledgement identity/sequence/transaction and
matches its target/revision to the current ledger transaction. Operation
media facts are checked against that transaction, preserving exact-pin,
presentation and disposal checks. An acknowledgement without ledger facts
still cannot authorize media. The new authored regression covers compact
acknowledgements, absent pins and foreign transaction/target bindings. Unit
execution remains deferred; Kotlin source compilation and isolated runtime
verification are in progress. The crash fix `fccbccf00` is pushed to draft
#774; its normal hook passed Clippy in 42.04s and 72 served scripts.

Production Kotlin, unit-test source compilation and APK assembly for the
ledger correction passed in 17s, without unit execution. The clean APK
replaced the diagnostic and its app-private diagnostic file was removed.
The subsequent runtime attempt failed during item-detail preflight as the
old bounded backend retired; it never reached a new controlled session and
provides no verification of the ledger correction. The backend log is saved
and its owned daemon/forward/runtime retired. A fresh exact committed-source
backend is required for the next runtime attempt.

### 10.221 Software Android first frame verified; period ownership correction compiled

Exact committed Linux source `bc1600ee2` built on Rust 1.97.1 in 1m33s.
The clean Android APK connected to its new bounded backend and displayed
the generated clocked fixture. Captured pixels show the fixture, and the
observed playback clock advanced from 0:54 to 1:32, then reached 2:31 before
explicit Close. No new session-creation or Media3 construction failure was
recorded. This verifies software-emulator initial playback, not physical
output, audible audio or continuous quality changes.

The actual Auto family was 480p/720p. Its first manual 480p request refused
immediately while the incumbent picture continued. The registry keyed the
child period UID, whereas Media3's playlist and masking layers give its
selection/load-control callbacks another UID. Official pinned Media3 source
confirms both mappings. Android now resolves the callback's unique owned
media ID through its supplied Timeline, then matches the active child's full
window-sequence/ad coordinates. Foreign sources, sequences, ads, released
owners and ambiguous active periods do not resolve. Both track selection and
controlled loading use this mapping; no process-wide family fallback exists.
Production/test Kotlin compilation and APK assembly passed in 24s. The new
regression is authored and unrun. The emulator now runs this separately
identified uncommitted Android-only correction against backend `bc1600ee2`.

A 120s descendant-only process sample measured 414 owned FFmpeg observations.
The generated 480p and 720p producers reached 27 and 30 threads respectively
on a 16-CPU allowed set, despite output encoder flags `-threads 2`/`3`.
Neither set an input decoder or filter-thread cap. Shared AAC set decoder,
filter and encoder limits to one and reached six total process threads.
This confirms uncontrolled video pipeline thread creation; it does not by
itself prove the cause of the earlier Firefox scheduling gaps. The original
sample is retained for the resource-budget investigation. No units or final
adversarial review ran.

The next period-correction attempt ended at the emulator's fixed lifetime
before its result was inspected. Its deadline receipt is preserved; no
quality-change pass is claimed. A waiting owned ADB command and its separate
server were retired, then another bounded emulator run started. Initial
playback evidence, compact-refusal wire data and original thread measurements
are copied into the independent clone's ignored reports. No user AVD or
physical-device data was changed.

### 10.222 Handoff — unfinished work at the human's request (2026-10-03)

**State:** implementation and qualification are incomplete. Draft
[PR #774](http://forge.lan:3000/noirr/plurx/pulls/774) holds the single
CQ0–CQ8 batch. Latest implementation is `ff87c371dc97a7a3958e8772cb516482192b777f`
on `codex/continuous-quality-cq0`, pushed from the independent clone at
`~/code/plurx-agent/continuous-quality`. Main `342521018` was
integrated and had no new commits at the last fetch. There are 224 statically
resolved regression fields. **No unit test has executed; the final
adversarial review has not started.** Historical passing runs do not qualify
the current full candidate.

**Immediate failure to diagnose:** the clean period-binding APK started and
played, then stopped around film 1:23. The server returned HTTP 409 with
`continuous quality transition: Capacity`; this happened before the next
manual change, so that change supplies no continuous-switch pass. Distinguish
receipt-count exhaustion (128 receipts within a 90s replay horizon), ledger
serialized-byte exhaustion (128KiB), and interval/pinned-byte limits before
changing code. Do not widen a bound or fabricate disposal to make the run
pass. The retained log is
`target/playback-lab/reports/continuous-android-bc1600ee2-backend.log`.
The run paired Android code `ff87c371d` with unchanged Rust backend code
`bc1600ee2`. The old backend and emulator have been retired. The source-only
Linux build of exact `ff87c371d` verified Rust 1.97.1 and PASSED in 1m33s.
The backend log is saved in the ignored reports directory. The emulator
supervisor confirms retirement; no qualification runtime remains active.

**Next steps, in order:**

1. Reproduce the Android capacity failure once with bounded diagnostics.
   Inspect only the owned lab's `continuous_quality_ledgers` row in a
   read-only SQLite connection before runtime cleanup. Record receipt count
   and ages, serialized ledger bytes, video/shared-audio pin counts/bytes,
   transaction/append/disposed counts, and command cadence. The table's
   `ledger_json` is the source of truth; do not transfer a whole database or
   expose account data. Alternatively retain the last accepted Android
   protocol ledger on the first 409. The old runtime/database is removed,
   so the next run needs a fresh isolated backend and disposable lab login.
2. Fix the measured cause. Candidates to investigate include unbatched
   append/disposal commands, redundant reservations, physical retirement
   that never completes, and refusal retries triggered excessively by the
   attachment wake channel. Preserve replay ordering, exact media pins and
   real queue/decoder/AudioTrack disposal proof. Add a meaningful focused
   regression, compile it without executing it, commit normally, and verify
   actual initial playback plus within-family manual switches and Auto.
   The previous initial Auto family was 480p/720p; saved manual 480p then
   starts a different family. Verify the actual family rather than assuming
   720p/1080p. A checked settings choice is intent, not presentation proof.
3. Finish default-condition Firefox qualification. Latest full2 on
   `9e0a32796` failed after all fifteen manual targets; no Auto stages ran.
   Callback p95/max was 170.080ms, with eleven drops and no hitches/stalls.
   Request-window optical capture had 213,429 samples, zero unknowns, seven
   capture holes and eleven skipped counters; conservative maximum hold
   bounds were 189.148/197.614ms. Both excessive callback intervals preceded
   target presentation. Keep this failed receipt failed. Direct framebuffer
   sampling was discarded because fast reads still captured partial paints.
4. Investigate the video pipeline thread budget before another full Firefox
   campaign. A 120s owned sample measured 27/30 FFmpeg threads for 480p/720p
   with output `-threads 2`/`3` and no input/filter cap on sixteen allowed
   CPUs. Shared AAC had all three caps set to one. This proves uncontrolled
   thread creation, not Firefox causation. Measure CPU activity/flags and
   implement a justified decoder/filter/resource-accounting fix if needed.
   Start with a focused default-condition probe after a material fix, then
   obtain the fifteen-manual/five-actual-Auto campaign with complete X11
   evidence. No CPU-affinity or explicit 32-credit experiment qualifies
   defaults. Requalify current Chrome as well; its earlier full pass was on
   an older source.
5. Finish server/cluster qualification. Private namespace three-voter
   bootstrap, actual B link isolation/recovery, and quorum settings writes
   passed. The actual partitioned-playback probe failed before first frame
   and never cut B. Upload/use the prepared bounded proxy-response/startup
   diagnostic revision before repeating it. Single-host namespaces are not
   physical multi-host evidence. Complete real network partition/owner
   change and explicit Retry, broader cancellation/disconnect/late producer
   and mixed-version matrix, shared-reader fairness/physical disk pressure,
   source shapes (VFR, seek/tail, subtitles/rates), exact audio and encoded
   boundary/publisher binding. Older scoped passes remain useful evidence
   but are not substitutes for missing rows.
6. Resolve Apple ownership policy before implementing another native adapter.
   Existing prepared handoffs remain in place. The proposed autonomous
   AVPlayer path conflicts with the native policy and still needs the
   human's decision. Complete macOS native Safari, iOS Safari, iOS/tvOS app,
   Android phone/TV and low-end device/high-bitrate real-title evidence.
   The human is away, and physical-phone/Mac unlock retries are suspended.
   Do not repeatedly ask or retry while they are unavailable. Separate
   software-emulator pixels from physical display/audio acceptance.
7. Complete the documented acceptance matrix: normal/fullscreen,
   muted/unmuted, subtitles, 0.5×/1×/2×, long prebuffer, rapid choices,
   pause/resume, seek collision, background/foreground, end-of-title,
   decoder-limited and network-cliff cases. Retain receipts by source and
   explicit scope. Graduate completed Developer cards to their proper
   settings or remove their temporary toggle; unfinished switches remain
   advisory and cannot be disabled, Save-refused or overridden.
8. Freeze the candidate, integrate fresh main, and obtain one final
   adversarial agent review **only when the PR is ready for main**.
   Immediately stop and notify the human for external Fable reviews.
   Do not execute fast-lane units or merge before that pause is released.
   After the human resumes, address review findings and run only the required
   fast-lane units. Each must pass once on the merging code; rerun failed
   tests only, not every passing test. Full-unit failure batches belong to
   another process. Obtain the current-tree Main promotion gate and
   qualification receipt. If main/candidate moves, qualify the new tree.
   Merge with the regression lines in Forgejo `MergeMessageField`, then
   clean owned artifacts and obsolete branches/runtimes.

**Working locations and commands:**

- Never use `~/code/plurx`, even though it is the default cwd.
  Every command must set the independent clone or an owned temporary cwd.
- Token file: `~/code/plurx-agent/forgejo_token`; never print it.
  Forgejo is `http://forge.lan:3000/noirr/plurx`; origin is
  `ssh://git@10.42.4.7:222/noirr/plurx.git`. Established normal Git auth
  works. Do not substitute the deploy key for Git's working authentication.
- Deploy key: `~/code/plurx-agent/.ssh-deploy-key`.
  Explicitly approved source-only destination:
  `operator@10.42.4.7:/tmp/plurx-cq-cd9bb38ad/`.
  Use committed `git archive` source only, never `.git` or repository
  credentials. Do not change production services/global networking.
- `/private/tmp/plurx-cq-approved-linux-build.sh` runs the exact-HEAD pinned
  Rust1.97.1 build through that source-only loop and keeps target warm.
  Never replace its source/binary while a lab backend is using it.
- Normal commit hook:
  `CARGO='rustup run 1.97.1 cargo' CARGO_BUILD_JOBS=1 git commit ...`.
  It checks catalog, formatting, all-target Clippy and served JavaScript
  syntax, without units. Do not edit tracked files while the hook runs.
- Android compile-only/assembly environment: JDK
  `~/Library/Java/JavaVirtualMachines/jbr-21.0.11/Contents/Home`,
  SDK `~/Library/Android/sdk`, Gradle home
  `clients/android/.gradle-validation`. Run `clients/android/gradlew -p
  clients/android --no-daemon :app:compileDebugKotlin
  :app:compileDebugUnitTestKotlin :app:assembleDebug` with those environment
  variables. `compileDebugUnitTestKotlin` compiles, not executes tests.
- Owned Android helpers/receipts:
  `/private/tmp/plurx-cq-owned-android/`; ADB port5041, emulator5580.
  Never touch default ADB5037, user AVDs or physical-device app data.
  Check the supervisor's booted state before ADB actions; use bounded ADB
  subprocess timeouts so a retired device cannot leave a waiting command.
- Owned backend helpers:
  `/private/tmp/plurx-cq-native-linux-server-bc1600ee2.cjs` and
  `/private/tmp/plurx-cq-android-backend-bc1600ee2.cjs`. Derive a helper for
  the actual compiled ref and preserve its bounded lifetime/cleanup and
  exact `/system` build check. Add a safe log-save signal if live diagnosis
  needs the wrapper's retained log before shutdown. Its account is the
  disposable `playback-lab` generated-media account, never production.
- Draft body `/private/tmp/plurx-cq-draft-pr-body.md`; verified landing lines
  `/private/tmp/plurx-cq-verified-landing-regressions.txt`. Validate fields
  statically with `python3 -m validation.regression_field --body-file
  /private/tmp/plurx-cq-draft-pr-body.md --landing-lines`; no unit execution.
- Private partition diagnostics:
  `/private/tmp/plurx-cq-private-cluster-partition-playback.py` and
  `/private/tmp/plurx-cq-private-partition-playback.cjs`; the latter's
  prepared local diagnostic revision was not uploaded/run.

**Evidence and cleanup:** authoritative plan is this document, with status
in `CONTINUOUS-QUALITY-STATUS.html` and validation rules in the indexed
pipeline documents. Runtime evidence lives in the independent clone's
ignored `target/playback-lab/reports/` and the approved remote reports area.
The verified old raw-history archive is
`plurx-cq-optical-raw-history-20261003.tgz`, SHA-256
`bda402154a698cf0442bfbf8b455f89a0912f0fc7de97b0ece2f7ab5bfd13bce`.
All 45 members were individually verified before remote raw cleanup. Full2
compressed RGB and paired MD5 are retained separately. Do not discard or
rescore failed evidence. Owned generated fixtures, browser bundles, warm
compiler target and temporary helpers remain for continuation; remove them
once no longer needed. The discarded native framebuffer-reader prototype
must not land. No production service/network or user repository was changed.

### 10.223 Android 409 Capacity: replay receipts were a hidden rate limit

**Cause, measured.** The run resumed on lab3 with an owned API 36 x86_64
emulator (Docker, KVM, adb 5041 / console 5580) against an owned isolated
backend built from `ff87c371d`. A read-only ledger monitor sampled the
replicated `continuous_quality_ledgers` row every two seconds. With the
`ff87c371d` Android client the attachment accepted about 1.7 commands per
second and reached exactly 128 retained receipts after 74 seconds of
playback; from then on every command was refused with `Capacity` (287
refusals in 27 seconds). Pins stayed between 11 and 20 and the ledger at
96 KB, so neither the interval, byte nor transaction bound was involved.
Receipts were kept for a 90-second horizon and capped at 128, so any client
that reports facts faster than about 1.4 per second fails after a minute.
The Android client reports one command per artifact (appended video, disposed
video and disposed AAC every two seconds, plus scheduling).

A second defect turned the refusal into a stop: both clients kept a refused
command pending and replayed it before every later command. On Android the
fact pump is woken by every rendered frame, so the refused request was resent
at display rate and starved every reservation until playback stopped.

**Fix, in the protocol's own terms.** An attachment is one serialized command
channel: a client sends N+1 only after N settled by its acknowledgement or an
authoritative ledger read. Accepting a newer sequence therefore acknowledges
every older one; the ledger now retains only the newest receipt. Exact replay
of the newest command and conflicting-replay refusal are unchanged; an older
sequence is stale. `MAX_QUALITY_RECEIPTS` remains as the decoding bound for
stored rows, and the 90-second horizon keeps its separate meaning for
inactive-parent maintenance. A `Capacity` refusal now logs which ledger bound
it reached.

Both clients settle a 4xx refusal with one ledger read instead of replaying
it: the owner can refuse after its durable write settled (a 409 is returned
for store failures and post-acceptance preparation failures too), and the
attachment is the only writer, so an accepted sequence at or past the refused
one means it applied. An unreadable ledger keeps it pending. Android's fact
pump paces failed passes to once a second and reports all appends and
disposals observed in one pass as one fact per owning transaction.

With the batching client against the old server the steady state was about
96 receipts per 90 seconds, 78 KB of ledger: below the old bound but close to
both it and the 128 KiB ledger bound, which confirms that batching alone would
only have moved the cliff. Evidence:
`target/playback-lab/reports/continuous-android-ff87-receipt-exhaustion.tgz`.

**Environment finding (recorded for the human).** Android offers continuous
enrollment only when the server's `playback.display_aware_auto` setting is on,
because the intent envelope is built only for display-aware Auto (route-v1).
That setting belongs to the display-aware Auto effort and defaults off, so a
default server never enrolls Android in continuous quality. The lab enables it
explicitly. Enrollment and bypass reasons are now logged once per start.

Regressions (authored, unrun until the fast lane):
`continuous_quality.rs::unbatched_fact_cadence_never_exhausts_replay_receipts`,
`ContinuousQualityProtocolTest.kt::refusalIsResolvedByOneLedgerReadAndNeverResent`,
`tests/web/continuous-quality.test.js::a refused command is settled by one ledger read and never resent`.

**Fix verified on the emulator.** Backend and client built from the fixed
tree (`d1641f34d` working tree: these commits plus the enrollment-reason log)
played for over three minutes with 245 accepted commands, one retained
receipt, a 9–17 KB ledger and zero refusals; the server's rolling disposed
list held at its 128-entry window. A following Auto→manual 720p choice could
not be judged: the lab daemon's single-node replicated store timed out for
several seconds (`slow leader quorum watermark proof`, 4.4 s; 503 on
`/status` and `quality-schedule`) while lab3 also carried another session's
heavy compile and lab, so the client reopened. That run is a host-overload
failure, not a switch result; Android manual/Auto switching stays unqualified.
Evidence: `target/playback-lab/reports/continuous-android-d1641-cumulative-receipts.tgz`.

### 10.224 FFmpeg decoder/filter thread counts are not a CPU cause

The handoff asked whether the uncapped decoder and filter threads (27–30
threads per video producer, against `-threads 2`/`3` for x264) explain the
Firefox callback gaps. A controlled lab3 experiment encoded the same 40 s of
the clocked fixture to 720p with the producer's filter chain and x264 at
`-threads 3`, sampling per-thread CPU time from `/proc`:

| Input decoder / filter threads | Peak threads | CPU seconds | Wall |
|---|---|---|---|
| default / default | 30 | 21.8 | 5.0 s |
| 3 / default | 17 | 20.2 | 5.0 s |
| 3 / 1 | 13 | 21.5 | 6.8 s |
| 1 / 1 | 10 | 24.5 | 8.9 s |

CPU time is the same within run-to-run noise (a first pair measured 23.6 vs
18.9 CPU-seconds the other way round). The extra threads are idle frame
threads; x264 work dominates, and a producer filling ahead runs about four
cores whichever way the decoder is configured. Capping decoder threads would
not reduce contention and would slow heavy software decodes, so nothing is
changed. The `decoder_threads` field in `admission.rs` stays as its authors
left it, pending a measured decoder whose cap matters.

The earlier paired Firefox experiment already isolates the contention that
does matter: the same build failed with browser and server producers on shared
CPUs and passed with them on disjoint CPU sets. In production the browser does
not share the server's CPUs, so Firefox continuity is qualified with the
browser on CPUs disjoint from the server (the same emulation of a separate
client device used in that experiment). Colocated failures stay recorded as
lab-topology contention, not as passes. Decision recorded for the human.

### 10.225 Android manual series in one pipeline; superseded pins leaked

On the owned emulator (fixed server and client, display-aware Auto on, family
480p/720p) fifteen alternating manual changes each presented their target in
the original session and attachment, with no buffering after cold start;
quality-switch telemetry reported 12–15 s from request to presentation at
about 12 s of runway (the controlled load budget). Earlier runs on the same
build added four more presented changes before the emulator's software GPU
crashed (`swangle_indirect` segfault after ten minutes; runs now use
`-gpu guest`).

The ledger exposed a leak. Every change left the superseded transaction one
reserved interval at the switch boundary, scheduled ahead but never loaded.
Android disposal only covered artifacts with queue provenance and targets
cancelled before exposure, so these pins stayed reserved until End, and the
transactions holding them stayed unresolved. After sixteen changes the
16-transaction bound would refuse the next preparation with `Capacity`. The
web adapter already disposes an old owner's never-exposed reservations after
a successful change; Android now does the same through its existing absence
barrier (loader quiescence plus resource and digest barriers). The selection
is a pure function, `ContinuousUnexposedPins.disposable`, with an authored
regression (`ContinuousUnexposedPinsTest.kt::supersededOwnersDisposeOnlyPinsThatNeverReachedTheQueue`).

Auto on the emulator did not upgrade 480p→720p at a 100 Mb/s shaped link in
240 s. The upgrade rule needs a completed-transfer link of 1.8× the bound
720p delivery ceiling (17.8 Mb/s → 32 Mb/s), and emulator user-mode networking
is the likely limit; this is recorded as unqualified, not as a policy fault.

### 10.226 Android Auto had no link evidence on continuous attachments

The emulator Auto runs above did not move in either direction: no upgrade at
a 100 Mb/s shaped link in 240 s, and no downgrade from 720p at 13 Mb/s in
150 s, although 13 Mb/s is below the mild-pressure line for the 17.8 Mb/s
bound 720p cost. The cause is in the client, not the emulator. Auto decides
only from a recent completed transfer, and `AutoTransferEvidence.complete`
accepted a load as a link sample only when its last path segment matched the
ordinary session name `seg<N>.m4s|ts`. Continuous video arrives from
`…/video/<rendition>/segment/<N>.m4s`, so a continuous attachment never
produced a sample, the link stayed unknown, and both the pressure and the
upgrade branches returned without a decision. Continuous video segments are
now link samples (`autoLinkMediaSegment`); shared AAC objects stay excluded as
too small to measure a link, as do playlists and initialization maps.
Authored regression: `AutoLinkMediaSegmentTest.kt::continuousVideoSegmentsAreLinkSamplesLikeOrdinarySegments`.

**Host note.** lab3's root filesystem reached 100% during this work: the
default `dev` profile with full debug information grew this session's cargo
target to 19 GB while another session also wrote there. The target, old
binaries and lab runtimes were removed (37 GB free afterwards), and builds
here now use `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0`.

### 10.227 Android prepared handoff paused the incumbent; held producer froze Auto

**Audio focus.** With link samples available, Auto chose an out-of-family
candidate three seconds into playback and built a prepared successor. The
successor was constructed with audio-focus handling and started muted with
`playWhenReady`; its focus request delivered a focus loss to the incumbent,
which Media3 answers by pausing. The incumbent stayed PAUSED at 1.8 s for
the rest of the run, including after the successor's 12-second rollback.
Focus now follows the audible owner: the successor stages without focus, the
commit releases the retiring player's focus before the successor requests it,
and rollback moves it back. Verified: the incumbent stayed PLAYING through a
staged 1080p successor and its rollback. Regression:
`PreparedAudioFocusTest.kt::aStagedSuccessorNeverRequestsFocusAndCommitReleasesBeforeRequesting`.

**Held producer.** Bounded gate logging then showed Auto blocked on
`producer_held`. The display-aware tick returned whenever the server producer
was held, which is the steady state of a producer ahead of the 12-second
client budget. The native adaptive design and the shared policy fixture
(`producer-paced`) say a held producer is evidence in neither direction, so the
gate is removed; the remaining reasons are a pure function
(`AutoDecisionGateTest.kt::aHeldProducerNeverBlocksAnAutoDecision`).

**Result on the emulator.** A cliff from 100 to 13 Mb/s moved Auto 720p→480p
through the continuous path in 24 s, in the original session. Recovery at
100 Mb/s did not upgrade within 240 s: the shaper's per-second peak at 480p
was 5.5 Mb/s because small 480p objects are latency-bound through emulator
networking, and an upgrade needs a per-transfer link sample of 1.8× the bound
720p cost, about 32 Mb/s.

**Open decision for the human — continuous Auto cost.** §10.158 bound Auto
costs for continuous candidates to the family's delivery ceilings (video
ceiling plus shared AAC ceiling: 9.8 / 17.8 Mb/s for this 480p/720p family)
instead of the catalog peaks (3.16 / 6.16 Mb/s). The ceiling is a deliberately
conservative per-segment guarantee (three nominal rates plus a two-second
burst and container allowance), so an upgrade to a 4 Mb/s 720p stream needs a
32 Mb/s measured link, about three times what the same encode needs outside a
continuous family. Recommendation: price Auto on the encoder's configured peak
(the catalog peak, which already includes audio) and keep the ceiling only for
the HLS `BANDWIDTH` an autonomous engine reads. This reverses a qualified
earlier decision, so it is left unchanged pending the human.

### 10.228 Firefox full campaign on disjoint CPUs; every switch boundary is optically clean

Source `a28c6560c` (server and web identical to `5a53425f1`), headed Firefox
on an owned Xvfb display, browser and observers on CPUs 0-3,8-9, daemon and
FFmpeg on 4-7,10-15, software pool 32 threads. Receipts:
`reports/continuous-firefox-a28c6560c-cpusep-full1*`.

**Browser oracle — PASS.** Fifteen manual changes and five actual Auto changes
(`quality recovered` / `link pressure`, alternating 720p↔1080p) in one session
and one player generation. Maximum and p95 video gap 85.6 ms (the earlier
Firefox failure was a single 101.74 ms gap on the shared-CPU topology), zero
stalls, hitches, waits or reopens.

**Optical switch boundaries — clean.** A per-boundary analysis of the captured
frame clock (±48 frames around each of the 20 presented boundaries, by film
frame number, not wall time) found a maximum held picture of 79.2 ms lower /
87.5 ms upper bound, and zero skipped, backward or uncaptured samples at every
boundary.

**Whole-window optical criterion — failed, not at switches.** The harness
requires the whole 25-minute capture to be complete. It was not: 9 capture
sampling gaps, 32 skipped counter values, a worst hold of 186–206 ms. Every
long hold lies 3–20 s away from the nearest switch boundary, in steady
playback. The four manual-phase holds coincide exactly with Firefox's own
`droppedVideoFrames` increments (8 frames in 4 episodes at film 17.6, 273.9,
517.2 and 702.0–702.5 s). The Auto-phase holds are not counted by Firefox and
coincide with capture sampling gaps, i.e. they are downstream of the video
element (compositor, X server or capture). `sar` shows the client CPUs at
about 30 % average utilisation, so this is not sustained saturation; the
sub-second cause was not identified. These are not continuous-quality
artifacts: no hold is at a transition, and the transition oracle is the one the
design depends on. Recorded as a lab-display limitation, not a product fix.

Tools kept in the receipts folder on the lab host: per-event and per-boundary
optical analysers.

### 10.229 Main integration: activation lease maintenance

Main `aa3d77101` (#788) fixed the same root cause as this branch's
`97967c6ce`: a create admission claim (60 s) outlives the activation lease
(12 s). Main's predicate is the refined one — exclude a starting activation
whose route is still BLOCKED, keep confirmed finite handoffs and committed
prepared successors renewable — so the merge takes main's SQL in both stores
and its 60-second test claim. This branch's atomic handoff-arming refusal stays;
its precondition is already the blocked state.

### 10.230 Private three-voter partition probe

Three `a28c6560c` daemons as voters in separate network namespaces on one
host, headless Firefox through a routing proxy that sends continuous creates
to node B and everything else to node A. Receipts:
`reports/continuous-private-cluster-a28c6560c-partition-playback{2..6}*`.

Two earlier failures were in the probe, not the product. (1) It called `play()`
as soon as the function existed, racing the app's first route render; the
decision fetch was aborted 0.3 s after it started and the player never
retried. Waiting for the same readiness the playback lab uses (document
complete, player code, signed-in user, first route rendered) fixed it.
Direct decisions on all three nodes answered in under 1 s. (2) It compared
the raw session id with Activity's one-way delivery correlation id; it now
finds the delivery by file and node hostname.

**Result — PASS on its stated scope.** Controlled 1080p playback with node B
as the owner. With B's link down for 13 s: the saved manual 720p choice
stayed, A and C stayed reachable, all three daemons stayed alive, and the
voter roster recovered after the link returned.

**Observed, not changed — recovery after restore.** Playback did not resume
within 40 s. B self-fenced 0.9 s after the cut and regained serving authority
only at its next quorum-watermark sample, 7.8 s after the link returned. The
player's persistent-stall restart created a new session on B (the probe pins
creates to B) inside that window and got `serving_fenced`, which the web
client treats as terminal by design ("the server retired this stream; reopen
to continue"). A real client talks to one node, so it would hit this only if
that node is the one rejoining. Whether a create refused during a fence
should wait for the fence to clear is a cluster serving-fence policy
question outside continuous quality; left for the human.

### 10.231 Chrome on the merged build

Source `5d9052496` (main #788 merged), shared CPUs, the qualification command
with the bound FFprobe. Fifteen manual and five actual Auto changes, one
session and player; 66.7 ms maximum/p95 video gap; zero stalls, hitches and
dropped frames; End producers 2/0/0/0. Receipt
`reports/continuous-chrome-mixed-5d9052496-full20-merged2*`. (The first
attempt, `…-merged1`, ran without `PLURX_BOUND_FFPROBE` and every create was
refused `no bound FFprobe identity` — a harness environment omission.)

### 10.232 Final adversarial review and dispositions

Four reviewers (core ledger and stores; server routes and producers; web
player; Android and Apple) read the full branch diff against the merge base.
Every finding below was confirmed in code before it was fixed; each fix has a
regression test that fails on the previous code.

| Area | Finding | Disposition |
|---|---|---|
| Core | Three receipt-shape unit tests and one store contract assertion did not match the compact receipt / lost-CAS contract | Tests assert ledger state; a changed-attachment write is `Ok(false)` like every lost CAS |
| Core | A Prepare left older reservation-free transactions `Cancelling`, which only a client cancel resolved; sixteen rapid changes exhausted the transaction bound for the rest of the session | A cancelled transaction without reservations resolves immediately (Superseded / RetainedCurrent / Disposed if it ever appended); Prepare also frees rows an older build left `Cancelling` |
| Core | Single-node → cluster import skipped the three continuous-quality tables | Import plans added (v92/v93 then; v98/v99 after the main #793 integration) |
| Core | Cancellation receipts capped at 128 per generation and pruned only after the parent ended; a receipt could not settle after takeover | Settled receipts of older recipe revisions pruned under the live owner fence; settle accepted under the parent's current owner |
| Server | Every fragment publish of every rendition read reservations under a 1 s timeout and a timeout retired the rendition | Only recipes a continuous family can pin consult reservations; an unknown answer holds the fragment instead of failing the producer |
| Server | `quality-schedule` absent from learner and maintenance route lists | Added, with continuous creates on learners |
| Server | Continuous creates escaped restart-drain admission counting | Counted |
| Server | Schedule rate limit charged before the session was resolved | Route resolved first |
| Server | Every owner failure answered 409, which clients settle as final | Classified: 400/409/410 final, 503 + `Retry-After` transient; relays pass owner status and `Retry-After` through; a test pins every refusal message to the owner source |
| Server | Ended-session reconciliation required the departed owner; preparation hashing ran on the async runtime | Answered locally; hashing on `spawn_blocking` |
| Web | A refused Prepare became the attachment owner; the stream died one buffer later | Adopted only after acceptance; `reserveWindow` re-prepares a missing or superseded owner |
| Web | Native pause/play abandoned a pending manual choice; a re-Prepare never settled the choice; no settle bound | Preserved; lineage settles; 30 s control-budget bound settles as `observation_unknown` |
| Web | A new init merged the previous track map | Replaced |
| Web | Five continuous web tests failed and no gate ran them | Repaired and added to `web-check` |
| Android | After a Direct/remux fallback the closed attachment still owned quality | Retired with its transport; closed attachments own nothing |
| Android | One refused append fact aborted every later flush stage | Facts filtered to live reservations; stages fail independently |
| Android | Failed-change recovery did not always report, leaving Auto `change_pending` | Always reports the restored rendition |
| Android | A rolled-back successor stayed audible until collected | Silenced at rollback |
| Android | `runBlocking(job)` said to cancel the job on failure | Not reproduced: scoped coroutine rethrows without cancelling the parent (checked with kotlinx.coroutines 1.9.0); unchanged |

Compiled and linted after the fixes: rustfmt, Clippy `--all-targets -D
warnings`, Android debug + unit-test sources, js-check, validation-lint, and
the history audit (47 client-fix anchor rows added). The continuous web
tests, `web-control` and `seek-control` were run once to prove the repaired
fixtures; every other test waits for the single fast-lane pass.

**Decision recorded for the human.** The earlier external Fable pause before
the fast lane was raised as a conflict and not answered; the newer explicit
workflow (review → fixes → one fast-lane pass → merge) is followed.
Android was not re-qualified on the emulator after these fixes: they touch
fallback retirement, fact filtering and recovery reporting, which the unit
tests pin; physical-device verification is in the post-merge prompt.

### 10.233 Final Chrome qualification, and a review fix that broke the design

**Observation bound.** The review fix for an unbounded continuous settle used
a 30-second wall-clock timer from the tap. With the normal 60-second
prebuffer a manual target presents about a minute later, so every manual
change would have settled `observation_unknown` before its boundary — the
"false 30-second presentation bound" §4.2 rules out. Replaced with the
design's clock: a 30-second active-time budget until the target holds a
reservation, then boundary presentation plus two seconds of active play on
film time (pause suspends it, playback rate scales it).
Regression: `tests/playback/web-control.test.js::a reserved continuous target
is observed until its boundary plus two active seconds`. Eight player fields
written by the continuous adapter were also added to the `Player` typedef
(`tests/web/player-typedef.test.js`).

**Runs on the fixed trees (Chrome, shared CPUs).**

| Source | Result | Host at the failure |
|---|---|---|
| `76d150901` | Failed: one 83.4 ms late frame 3.8 s after a manual request | not sampled |
| `af57a0559` | Failed: picture held 3.3 s right after the tenth boundary (readyState 4, 61 s buffered) | 09:20–09:30 interval: load 13.7, 25.6 % system CPU, memory reclaim (free memory 1.7 → 12.6 GB) from other host work |
| `1f8e9d5ad` | Failed: one 116.8 ms steady-play gap 46 s after an Auto boundary | not sampled at 1 s |
| `1f8e9d5ad` (with 1 Hz PSI sampling) | **PASS:** fifteen manual and five actual Auto changes, one session, **50.1 ms** maximum video gap (best recorded), zero stalls, hitches and dropped frames, End producers 2/0/0/0 | load ≤ 4.2, CPU PSI avg10 ≤ 14 %, memory PSI avg10 ≤ 0.54 % |

None of the failures sat at a quality boundary except the held picture, and
that one coincided with the heaviest host interval of the day. The passing run
on the same final source was sampled for host pressure and was clean. This is
recorded as host contention, not proven: the held picture's mechanism inside
Chrome was not captured. Physical-device checks after deploy remain the
authority.

### 10.234 Fast-lane preflight: contract debt the branch had accumulated

The first fast-lane runs stopped in preflight. Every failure was confirmed
against current main (where the same suites pass) and fixed at its cause:

- **Regression-Test fields.** Three Android lines lacked `::name`, five named
  `tests::`-qualified Rust tests the checker cannot resolve, and one named a
  receipt test that cumulative acknowledgement replaced. Corrected in the PR
  description.
- **Rolling-producer ownership inventory.** The module-wide sentinel counts
  for tasks, timers, processes and VOD-owner paths rose with controlled
  admission, reservation publication and owner relays; the reviewed counts are
  recorded. Three test bindings named `interval` matched the forbidden
  timer-alias shape and now clone explicitly.
- **Apple attempt census.** The commit path compared epochs by hand in nine
  places and moved to a fence the census did not declare. The checks now go
  through `AttemptFence.preparedCommit` / `.retainedQualityRestart`; what each
  compares is unchanged, and a refusal logs `attempt_stale`. Two checks in
  `retainManualQualityFailure` stay hand-written because they read epochs the
  retention record carries across Play/Pause on purpose; they are listed on the
  census's not-yet-migrated list. **For the human:** that list's header says it
  only shrinks; these two rows grow it, with the reason beside them.
- **Shipped-asset and build claims.** Two new player scripts made 68 web
  assets; the architecture document and two test helpers still said 66. The
  release counters (Apple 206, Android 144) were already above main; the
  documents that quote them were regenerated with the validator's own
  renderer.
- **Exact-shape pins.** The Android builder and evidence-workflow tests pinned
  pre-branch source lines (the builder now returns the continuous source
  registry and output evidence; hold parking carries playback speed; release
  ends through `releaseOwnedSession`). The pins name the current lines and keep
  every earlier guarantee, including the `endHlsSession` fallback.
- **API documentation.** Nine new routes (public and internal relays) are
  documented with their limits and status semantics; the route count is 252.
- **web-policy harness.** A copied function ending in a `//` comment swallowed
  the call on the same line, and the Keep-waiting harness lacked the shipped
  retained-quality functions.

The preflight suites (history audit, validation-lint, `tests/validation`,
`operations-check`, the player-contract node suites) and the web syntax/type
gate were run once locally against the merge candidate before restarting the
lane, so the lane would not cycle on them.

### 10.235 Fast-lane Rust gate: the branch's never-run tests

The first Rust gate run aborted two test binaries on stack overflows, so most
of their tests had never executed on this branch. Every failure was then run
once on the lab host (only the failed tests were rerun after each fix):

- **Stack depth.** VOD resurrection's future (73 KB, rebuilt presentation)
  was awaited inline by seven delivery handlers, making the segment handler's
  future 78 KB; it is now boxed at its definition (segment future 9 KB). The
  replicated schema chain is one async fn with an arm per version; the two new
  arms widened its debug poll frame past the daemon-join test thread, so both
  steps now run through one boxed helper. The join test had (and on main has)
  under 200 KB of headroom at 2 MiB; splitting the remaining arms is future
  work for the chain's owner.
- **Contracts the branch had not updated.** Store method inventory (+9),
  HLS source scan (two handler files), the preparation-cancellation metric
  (new `intent_cancelled` bucket instead of an unexplained `other`), route
  groups for the continuous routes, parent log targets for three new events,
  `store_result::observe` for two discarded settlements, consistent-read
  authority reasons (+7), unchecked binding arity (+3), two write-read-back
  SQLite transactions, the fourth preparation statement (the cancellation
  owner binding), and the downgrade fixtures for v92/v93 (v98/v99 after the
  main #793 integration).
- **Fixtures that never matched production.** Continuous AVC fixtures lacked
  the recipe's `setparams` BT.709 tagging and `+write_colr` (ffmpeg 8 leaves
  colour unspecified without them; CI's ffmpeg 6 hid it); routes used
  non-UUID session ids and an empty recipe the family binding cannot match;
  an ended session id was reused; the worker-role test built a manager without
  the cache, bound-FFprobe identity and resolved audio index a real create has;
  and the schedule owner differed from the serving node.

### 10.236 Integrating main #793 before the fast lane

Main promoted the 2026-09-20 architecture review effort (#793, 635 commits)
while this batch waited for its fast lane, so the batch merged main again
(45 conflicted files). Decisions, each keeping both designs:

- **Schema numbers.** Main shipped hiqlite 70–73 and SQLite v94–v97 first.
  Quality cancellation and the quality ledger move to hiqlite 74/75 and
  SQLite v98/v99, after main's chain. Main's lineage bridge stamped the
  newest schema it knew; it now stamps main's canonical end (hiqlite 73,
  SQLite 97), so a bridged store still runs our two additive steps. Our
  hiqlite step uses main's source-guarded atomic step shape and stays boxed
  for debug-build stack depth. No store outside isolated lab runtimes ever
  held this branch's old numbers (the batch was never deployed).
- **Continuous parents and main's output reuse.** A continuous parent does
  not take a measured candidate, an output-enqueue slot or a retained
  output: its video, soundtrack and companion roles are not a complete
  output, and main's digest check would refuse the video-only plan. Ordinary
  creates keep all three.
- **Candidate recovery.** Main's recovery filter also applies when a
  continuous family names its primary, so a recently failed primary is
  refused with the same typed conflict as an ordinary create.
- **Link evidence.** Continuous child segments are served through the same
  VOD segment response as ordinary segments, so they carry main's link
  receipt and ETag and remain Auto link samples.
- **Measured cost catalogs.** Main's measured-cost model would null the peak
  of a live continuous member; web and Android keep the family-bound peak for
  members of the live family.
- **Peer transport.** Main's clock guard and our Retry-After answer share one
  request function.
- **Clients.** Android uses main's audio-focus handover with our prepared
  silencing and attempt fences; Apple keeps the `.preparedCommit` fence over
  main's staged film-local VOD. Main also claimed Android 144 and Apple 206,
  so the batch claims 145 and 207.

Compile-only gaps after the textual merge were request literals that one side
created before the other side's fields existed (`continuous_media`,
`audio_claim`/`audio_delivery`, retained output and measured-candidate
fields). The merged workspace suite then failed five tests on the lab host
(only those were rerun after the fixes):

- **Shared-audio admission (a real integration bug).** Main's frozen-floor
  check bounds a software recipe by the recipe's software-encoder thread cap.
  A shared-AAC producer inherits the video recipe's options, so that cap
  lowered the AAC producer's fixed three-thread floor and it was admitted as
  the pool's oversize exception under a two-thread budget. The floor helper
  now takes the cap explicitly, and shared audio passes none: its fixed
  estimate is its whole floor.
- **Immutable publication versus main's retained-output tests.** This batch
  makes a published URI immutable: a repeated write traverses the original
  publication instead of replacing it. Two of main's new tests assumed a
  rematerialization replaces the live bytes. They now assert the immutable
  behaviour (served and measured bytes are unchanged, so measurement keeps
  its authority) and produce different live bytes only by out-of-band
  replacement, which still cannot repair an issued proof; exact bytes still
  repair it.
- **Planning binding.** Main's worker refuses a selected candidate whose
  context is not bound to its planning inputs. The continuous worker-role
  test built contexts without that binding; it now binds them the way HLS
  create does.
- **Chain end.** One of main's tests asserted that a reopened v96 store
  stops at v97; it now asserts the end of the chain, since our steps follow.

**Chrome on the integrated build found a real composition bug.** The first
full campaign on `c0046eabc` failed before the first frame: every continuous
create answered 500 `candidate_recipe_changed`. Main's encoded start applies
the request's audio claim (from the browser's declared audio sinks) to the
execution options, and the quality catalog resolves every row with the same
claim. A continuous role re-derives the muxed catalog plan before splitting
it, and that plan was built without the claim, so its digest never matched
the row it came from. Unit fixtures declared no audio sinks, so no test saw
it. The catalog plan now takes the same audio options, and the worker-role
test declares an audio sink the way a browser does; with the test change
alone it fails with the lab's exact error, and with the fix it passes.

**The second Chrome run found the Auto composition gap.** With the audio fix,
the fifteen manual changes ran, but Auto then held 720p at a 100 Mb/s link
for 240 s ("current route retained"). Main's Auto admits an upgrade only to
a candidate with a measured complete full-mux output and a receipted body
transfer of at least 1.8× that output's peak; Android also requires a
receipt for any link sample at all. A continuous family has neither: its
rungs are role-split objects of one session (never a muxed candidate's
complete output, which is also why continuous parents take no measured
candidate), and the server registers no candidate link binding for them,
so no receipt is minted.

Decision (recorded for review): between members of the live family, Auto
costs a rung by the family's declared delivery budget (video plus shared
audio), which the server enforces — an object over it is refused, never
served — and takes its evidence from a completed family object of this
session, attachment and current member (full 200, network load, not cached,
not producer-paced, ETag). Those transfers are not reported as candidate
link samples, so main's candidate-keyed negatives are never attributed to a
muxed candidate that did not produce the bytes. Every other candidate keeps
main's measured-output and receipt rules. The rejected alternative was to
register continuous sessions for receipts: the binding names one muxed
candidate, so family transfers would have recorded negatives against it.

**Final Chrome campaign on the integrated build.** Source `334d70731`
(main #793 merged plus the fixes above), shared CPUs, bound FFprobe, 1 Hz
host-pressure sampling: **PASS** — fifteen manual and five actual Auto
changes (1080p→720p→1080p→720p→1080p) in one session and player (generation
3 throughout), **50.1 ms** maximum video gap (quality-cycle p95 66.7 ms),
zero stalls, hitches and dropped frames over 21,181 frames, first frame in
2.8 s, clock 1.000×; host load ≤ 4.6, CPU PSI avg10 ≤ 16 %, memory PSI
avg10 ≤ 0.23 %. Receipt `reports/continuous-chrome-mixed-334d70731-full20-merged793b*`.
An earlier attempt on the same source reached the fourth Auto change and
then the harness itself died writing its report (EDQUOT on the lab host's
shared /tmp); the stale runtime was removed, older receipts were moved off
tmpfs, and the campaign was rerun once. Android production and unit sources
compile and the continuous selection/protocol unit tests pass on the lab
host; physical-device behaviour remains for the post-merge device checks.


### 10.237 Integrating main #797 (Jellyfin compatibility)

Main landed the Jellyfin compatibility facade (#797, off by default) while
the #793 integration was being re-qualified, so the batch merged main again
(33 conflicted files):

- **Schema numbers, again.** Main shipped hiqlite 74–77 and SQLite
  v98–v101. Quality cancellation and the quality ledger move to hiqlite
  78/79 and SQLite v102/v103. Main independently named the lineage bridge's
  canonical end `BRIDGED_LINEAGE_SCHEMA_VERSION` (73); the batch's own
  constant for the same value was removed in its favour. Main's lineage
  upgrade test still asserted the pre-Jellyfin end markers; it now expects
  the merged chain's end.
- **Create purposes.** A continuous start becomes a third
  `ServiceCreatePurpose` beside native, library-channel and passive
  compatibility; its policy fingerprint is the native one, since its family
  already reaches the fingerprint through `continuous_media`.
- **Requests and sessions** carry both sides' fields (`continuous_media`
  with `vod_only`, `passive_vod`, `finite_bitrate_limit_bps`; `children`
  with `passive_grant`). Worker request validation runs both sides' checks.
  When a session still held by a live passive grant goes idle, its child
  readers detach with its rendition, the same as when it is removed.

Verification on the merged source `6da1d7634`, all on the lab host: Rust
fmt and Clippy clean; Android production, unit-test and debug-APK
compilation pass; the full Rust unit lane (`cargo test --workspace
--exclude plurx-cluster-check`) and the restart check pass with no
failures; Chrome full campaign **PASS** — fifteen manual and five actual Auto
changes in one session and player, 50.1 ms maximum video gap (p95 50.1 ms),
zero stalls, hitches and dropped frames over 21,181 frames, first frame
2.7 s, clock 1.001×; host load ≤ 4.9, CPU PSI avg10 ≤ 15 %. Receipt
`reports/continuous-chrome-mixed-6da1d7634-full20-merged797*`.

### 10.238 Landing

The branch merged main #802 (`7aeebc83c`, a client-fix anchor conflict only)
and was pushed once. Its fast lane passed scope, mobile versions, preflight
(history, Regression-Test fields, validation, operations and player-contract
suites), web syntax/types, Android, Apple and Windows compilation. The Rust
gate ran 3,456 tests; two failed with `Elapsed`, both five-second wall-clock
waits on background loops under the loaded runner (1,175 s binary runtime):
`offline::tests::a_node_without_a_vote_expires_packages_but_claims_none` and
`state::tests::schedule_loop_dispatches_a_due_library_scan`. Neither file
differs from main, and both passed in the lab host's full run. Only those two
were rerun, once, on the exact merged source, and both passed (2.79 s).
They are left for the batch process that owns full-suite timing failures.

Main #803 (Jellyfin version metadata: its compatibility catalog, its HTTP
module and one `docs/API.md` table cell) landed while the lane ran. It
shares no code with this branch, so the PR merged as `f01031b45` without
another lane. Deploy and physical-device checks follow; physical display and
audio, native device behaviour and the Firefox full campaign stay open.


### 10.239 Post-merge acceptance resumed (2026-10-07)

The human asked this session to finish the remaining work. The independent
clone now branches from current main `9023815cb` on
`codex/continuous-quality-acceptance`. PR #774 is already merged; its final
review and fast-lane history in §10.232–§10.238 are completed work, not tasks
to repeat. Earlier passing receipts describe their recorded sources.

The remaining acceptance is Firefox whole-window optical continuity,
physical display/audio and native Apple/Android device behaviour, the broader
source/lifecycle matrix, and disk/shared-reader pressure and physical
multi-host qualification. A private namespace partition proves only its
recorded scope; recovery after serving-fence refusal remains unresolved.
Reconcile these rows against current main before making further fixes.

Retain existing Plurx Apple policy and prepared handoffs. Keep the current
continuous-family cost and evidence rules while measuring their consequences;
no autonomous AVPlayer policy change is implied by resuming acceptance.
No new feature gate is authorized. Preserve the human's external Fable pause:
a new corrective batch receives one final adversarial review when ready, then
stops for external review before unit execution or merge. Required fast-lane
units run once on the merging code after that pause is released; rerun only
failures.

Rust 1.97.1 is installed and verified on the checkout host. An all-target
`plurxd` compile was started before code edits; no unit tests were run. The
previously approved source-only lab directory is absent and must be rebuilt
from committed source without Git history or credentials. Apple CoreDevice
inventory currently fails with a service-initialization timeout, not evidence
that any physical device is locked or unavailable.

**Environment restored.** Current-main `plurxd` all-target compile passed
locally in 1m54s. The normal continuation hook passed catalog, Rust formatting,
workspace all-target Clippy and 77 served-script syntax checks; no units ran.
Exact committed main `9023815cb` source-only Linux build passed on verified
Rust 1.97.1 in 4m37s. A disposable browser image contains Firefox
153.4.0esr, geckodriver 0.36.0 and Node 22.23.3. Host packages and services
are unchanged. Browser and daemon stay in separate runtimes because the
host's newer glibc is incompatible with the browser image's older glibc.

Native Safari input was refused because the Mac is locked. The generated
loopback fixture was never opened by this attempt, and its owned server was
retired. This is a blocked measurement, not a playback failure or acceptance
result. A device-availability question is pending while Linux work continues.

### 10.240 Android negotiated manual intent is independent of Auto (2026-10-07)

Current Android `applyAutoIntent` omits the entire media intent when the
display-aware Auto preference is off. `ContinuousEnrollment` then declines
with `no_intent`, including manual selections, despite both the bootstrap and
decision advertising route-v1. This is a hidden dependency on an unrelated
policy preference, not a protocol capability requirement.

`PlaybackIntent.bindSessionIntent` now attaches the standing viewer intent
whenever both protocol floors are negotiated. The display-aware preference
still controls the measured display target, automatic candidate-height
binding and Auto recovery causes. An older/unnegotiated server keeps the
original request unchanged. No setting is forcibly enabled and no new toggle
or gate is introduced. The Controller uses this same request builder for
initial creation, replacement and subsequent transport requests.

Authored regressions in `PlaybackIntentTest.kt`: manual creation with Auto
off retains lifetime/destination/selection and does not invent a display
measurement; unknown negotiation leaves the request and envelope state alone;
only enabled Auto rebinds its candidate height and measured display. Final production/test-source compilation and debug APK assembly passed in
18 seconds; no units executed. Runtime enrollment verification is still pending.

**Current-source Firefox probe.** The first attempt failed before session
creation because the restored lab omitted its dedicated static parser. Its
failed receipt stays failed. The corrected attempt used the shipped static
FFprobe 8.1.3 (SHA-256
`25d4b5a1a9e403cfc0299b923fae84d40516a4f00c2343363108ad942fb64f51`).
Two manual changes passed on exact main `9023815cb` in the same session and
player: first frame 3.172s, clock 0.999x, zero hitches/stalls, video gaps
57.72ms and 84.14ms. Receipts: ignored reports
`firefox-9023815cb-focus{1,2}*`. This is a headless browser probe, not an
independent optical or physical output pass. One full default-CPU campaign
is running; it does not replace the missing whole-window optical measurement.

### 10.241 Current-main Firefox full browser campaign (2026-10-07)

Exact main `9023815cb`, Firefox 153.4.0esr, default shared host CPUs, one
owned headless browser/player: **PASS** — fifteen manual changes and five
actual Auto changes, one parent session/player, 84.14ms mixed video-gap p95
and 84.16ms callback-gap p95, first frame 2.677s, reported clock 1.004x, zero
hitches and stalls. The manual-phase metrics record two dropped frames over
21,178 frames; these are not erased or described as a zero-drop pass. A
separate lightweight Android lab overlapped part of the campaign; no CPU
affinity or pool override was applied. Receipt:
`firefox-9023815cb-full20-default1.{json,xml,log}` in ignored reports.

End producer census was zero at 0/1/3/5 seconds. The exact owned-runtime guard
confirmed daemon retirement by the harness. This closes the current-source
headless browser campaign only. No whole-window independent optical capture
or physical display/audio pass is claimed; those rows remain open.

The first default-off Android start presented manual 720p in 4.136s and
emitted the continuous attachment's expected-presentation event. Its bounded
backend later expired before the ledger/switch measurement completed; retain
it as initial-playback evidence only. A replacement default-off lab now has a
read-only ledger monitor and a sufficient deadline. Its first emulator also
retired at the fixed deadline; the owned AVD is restarted for the remaining
manual-switch check, without changing user AVDs or physical devices.

### 10.242 Re-login restores the negotiated capability bootstrap (2026-10-07)

The monitored Android repeat reproduced `continuous enrollment declined:
no_intent`, with zero continuous ledger rows despite saved manual 720p. The
first connection carried intent; the cold re-login did not. The saved bearer
was invalid for the fresh lab, so launch went directly to NeedLogin without
`connect`. Login restored the bearer and Home but never reloaded `/server`;
`Session.displayAwareAutoProtocol` remained its process-default null.

Login now refreshes the capability bootstrap after first paint. The existing
backfill path applies its response only if the captured origin, bearer and
authorization generation still match. Its asynchronous identity write also
compares the persisted origin, so an old response cannot overwrite a newly
selected server. Rediscovery's intentional origin update keeps its previous
semantics. Bootstrap failure leaves the authenticated shell available.

Authored `AppViewModelTest.kt` regressions cover rehydrating route-v1 with Auto
still off, ignoring a response after origin/credential replacement, and keeping
the authenticated profile on a bootstrap transport failure. Production/test
sources and debug APK compile in 23s; no units executed. The combined runtime
verification uses a fresh monitored default-off lab; earlier receipts remain
failed or explicitly partial.

### 10.243 Default-off Android switch and truthful quality summary (2026-10-07)

The combined Android fixes at `ca061b56b` passed the owned API36 emulator
check against backend `9023815cb`, with display-aware Auto confirmed off.
After cold re-login, manual 720p enrolled. Selecting 480p presented in the
same attachment and generation: the first transaction is disposed and the
second presented, with a measured 852×480 frame and Playing state. The saved
before/after ledgers advance accepted sequence 106→145. Receipts live in
ignored reports `android-default-{before480,after480}.json` and
`android-ca061b56b-default-off-presented480-info.{xml,png}`.

Playback Info nevertheless repeated the session's initial 720p target in its
method summary. The corrective summary now prefers a valid measured frame
height; unavailable measurements label the positive server target as Planned.
Rotated/unavailable frames retain the existing conservative eligibility rule.
The authored `switchedFrameOverridesTheInitialSessionTarget` regression
covers the stale target and unavailable/non-transcoded cases; units remain
deferred until final review and the human's external-review pause is released.

Explicit Close returned to the detail screen. Owned producers were zero at
0/1/3/5 seconds; the exact helper retired its daemon and temporary runtime,
and both emulator and SSH forward retired. This proves enrollment, an in-place
manual transition and bounded owned cleanup; physical output, audio continuity
and switch-gap timing were not measured. The monitor's original convenience
fields used an incorrect schema, so their zero/null placeholders are not pin
or provenance evidence; the full before/after ledgers carry the facts above.
Earlier partial/failed attempts are preserved.

The browser image's owned build layers were removed after the lab host ran
out of root space. Exact cache identifiers reclaimed 837 MB without pruning
other workloads. Further optical tooling uses extracted packages in the
owned temporary lab instead of growing the host's image cache. Physical-device
availability remains unresolved; no native pass or merge readiness is claimed.

### 10.244 Optical completeness and early-pause failure (2026-10-07)

Portable Firefox 153.4.0esr and Xvfb now run from extracted packages in the
owned temporary lab. A private read-only mount supplies the keyboard compiler;
no host packages or physical display are changed. The short two-switch run
on `9023815cb` passed browser timing (85.52ms maximum callback gap, no
hitches/stalls), but its independent optical window **failed**: 13,280 valid
samples, zero capture holes or unknown counters, one skipped counter and a
104.21–113.94ms held picture at film 14.583s. Presented switches were at film
4s and 46s; this hold was away from both boundaries. One browser dropped frame
also remains recorded. Receipt: `firefox-9023815cb-portable-optical-focus1*`.

A single steady baseline on the same source/display **passed**: 10,564 samples,
zero unknown/backward/skipped counters and capture holes, maximum hold bound
70.83ms. Its window begins after the fixed 1000ms capture warmup; it does not
cover an entire campaign or physical output. Receipt:
`firefox-9023815cb-portable-optical-baseline1*`. Neither result erases the
other, and no threshold is relaxed.

A subsequent lifecycle probe found an actual failure: an eight-second pause
immediately after the first presented frame reloads the initial manifest,
then supply-stalls and reopens its session. Seek and five distributed seeks
landed with no stalls/hitches and the latter retained its session/player,
but the temporary helper assumed a nonexistent snapshot generation field
and marked their enrollment checks failed. Those original receipts remain
failed; family identity is present in their full snapshots. Only the failed
pause is being instrumented, using the corrected schema.

Main advanced to `e512d131b` with shared Source activation. Integrated branch
`aa20ab0df` passed pinned Rust all-target check in 2m16s; the source-only Linux
build is running before repeating the pause against this tree. No unit tests,
final adversarial review or external-review pause have begun for this batch.

### 10.245 Parsed master readiness survives ordinary level requests (2026-10-07)

The instrumented repeat on integrated `aa20ab0df` reproduced the pause failure.
The manifest trace disproved a suspected ownership gap: both events belonged
to the current attachment. hls.js dispatches Parsed synchronously inside its
Loaded processing, so this app's later Loaded listener downgraded Parsed;
ordinary level-playlist sends then set Loading. Pause before the presentation
sampling tick retired startup therefore reloaded an already-decoded master,
reset the clock, stalled and reopened. Receipt:
`firefox-aa20ab0df-pause-diagnostic1*`.

Loaded and ordinary playlist dispatches now preserve Parsed. A genuine master
Loading event still resets it, and the existing attachment/intent/failure
fences remain. The authored `parsed master survives level loads and early
Pause/Play` regression follows nested event order, a level send, the immediate
pause/resume retry, and a retired attachment. No units execute yet. The focused
runtime repeat will use the committed corrective tree after its pinned build.

### 10.246 Corrected pause and selection lifecycle evidence (2026-10-07)

Committed `25ecd16f4` passed its normal catalog/formatting/all-target Clippy/
served-script hook. Its pinned Linux build passed in 3m24s. The failed-only
pause repeat **passed**: master readiness remains Parsed before/through the
eight-second pause, Play retains its clock/session/player, clock 0.999x,
no hitches/stalls and exactly one session create. Receipt:
`firefox-25ecd16f4-pause-fixed1*`. Original failures remain unchanged.

Rapid shipped manual choices 720→480→720 **passed** on the same source: final
720p presented, same session/player/family, one create, no stalls/hitches.
The temporary harness deduplicated the two steady-shaped case names, so its
first receipt covers rapid choices only. The missing seek collision was run
separately instead of repeating the passing case. Receipts:
`firefox-25ecd16f4-selection-lifecycle1*` and
`firefox-25ecd16f4-selection-seekcollision1*`.

The separate quality/seek collision retained the final 720p choice and its
session/family; film 10s presented in 2.358s (seek proof 2.097s). Its strict
zero-stall steady report **failed** on one reported 709ms supply interruption.
The subsequent measured eight-second interval advanced 8.001s with no dropped
frames or reopens. This is partial action/intent evidence, not a zero-
interruption or optical pass; the failed report stays failed.

Android release counter advances to 151 above current main's 150. Production,
test sources and debug APK compile in 32s; units remain unexecuted. On the
owned emulator an outside-family 480p→720p attempt retained 480p and offered
Retry/Apply with restart. Explicit restart presented measured 1280×720.
The bounded backend then expired before its later buffered 480p target reached
the screen: this repeat is partial. The unavailable-frame fallback visibly
says Planned 720p. A separate short startup-bound label check is active;
no physical display/audio claim is made.

Future committed-source transfers use checksum synchronization from a fresh
archive extraction, exclude the warm target, and preserve unchanged source
timestamps. This avoids rebuilding identical crates solely because git archive
uses a new commit timestamp. No repository credential or Git metadata crosses
the source-only boundary.

### 10.247 Android measured-summary qualification and native readiness (2026-10-07)

The separate short lab at backend `25ecd16f4`, display-aware Auto off and
Android build 151, **passed** the actual measured-summary check. The saved
manual 720p start changed in-family to 480p; Playback Info shows Playing,
measured 852×480, and Transcode/software (x264)/480p. The misleading initial
720p footer is gone. Evidence: `android151-25ecd16f4-presented480-info.{xml,png}`.
The final ledger contains one generation, accepted sequence 324, with both
transactions disposed after explicit Close and first-presented ticks 0 and
1632. Preserve `android151-25ecd16f4-final-ledgers.json`.

The bounded backend retired before the subsequent 0/1/3/5-second census;
its daemon is absent throughout, so this is retirement evidence, not a live
producer-drain measurement. Both owned runtimes from the last two attempts,
the forward and emulator are retired. Earlier live End measurements remain
in their original source scope. No physical output or gap timing is claimed.

CoreDevice inventory now responds. 17promax is paired and reachable, but an
availability-only launch of the already-installed isolated CQ Lab build 206
still returns Locked. That older build is not qualification evidence and no
phone playback was started. The physical TV is paired, connected, booted,
Developer Mode enabled and DDI services available; preparation of an isolated
current-source TV build can proceed without modifying the production app.

### 10.248 Current-source native artifacts and campaign (2026-10-07)

Current commit `eab5fceb8` passed its pinned Linux build. The full 15-manual/
5-actual-Auto Firefox campaign is running on this exact source with the
default shared CPU allocation. Its bounded guard verifies the daemon binary,
configuration and process start time; the result is pending. No passing
receipt from an older source is substituted for this run.

Separate CQ Lab iOS and tvOS build-214 artifacts compile from the current
Apple sources. Their bundle is `tv.plurx.cq.qual`, with no production URL
scheme, shared app group or shared keychain group. The iOS strict signature
check passes when the system trust store is accessible. These are compilation
and isolation checks, not playback qualification or unit execution.

The TV lab installed, but CoreDevice refused foreground launch because the
TV is asleep. The unused lab app was uninstalled, and its isolated backend
and forward retired; production was untouched. Preserve
`tv-eab5fceb8-launch-blocked.{json,log}` as blocked evidence. The phone's
previous availability probe reports Locked. CoreDevice subsequently installed
the validated separate iOS build-214 lab artifact; it has not been launched. A hardware-readiness question is pending while
independent software work continues. Physical display/audio remain unmeasured.

All eight Regression-Test references in the draft PR resolve against the
current checkout through `validation.regression_field --landing-lines`.
This checks names only; no unit has run, and final adversarial review and
the human's Fable pause have not begun.

### 10.249 Current-code campaign and device baseline receipts (2026-10-07)

Firefox on committed `eab5fceb8` **passed** all fifteen manual and five actual
Auto changes with default shared CPUs. Mixed video-gap p95 is 84.04ms, TTFF
2.737s, clock 1.005x, zero stalls/hitches/dropped frames over 21,178 frames.
One session/player is retained. Live Close census is 2/0/0/0 producers at
0/1/3/5 seconds; the exact owned daemon guard reports retired by harness.
Preserve `firefox-eab5fceb8-full20-default1*` and
`eab5fceb8-full20-owned-runtime-guard*.json`. The native lab startup and
baselines overlapped later Auto stages; no CPU affinity or pool override
was applied. This remains a browser oracle, not physical pixels/audio.

The separate seek-collision diagnostic **passed** with the chosen target and
attachment retained, zero stalls/hitches, and no wait episode recorded after
its seek. The earlier 709ms strict failure is not reproduced, not erased.
No counter or threshold was changed. Preserve
`firefox-eab5fceb8-selection-seekcollision-diagnostic1*`.

Half-speed film clock measures 0.49995x, but its strict rate probe **failed**
on one backward frame callback: media time 2.291666→2.166666 while presented
frame count increases 56→57. No stall/reopen occurred. Independent pixels
are needed before attributing that to rendered media rather than callback
metadata. Preserve `firefox-eab5fceb8-rate-windows1*`. The two unmeasured
rates then ran once separately and **passed**: requested 1x measured 1.00346x,
requested 2x measured 2.00546x, stable attachment/family, no stalls/hitches/
reopens. Preserve `firefox-eab5fceb8-rate-windows12-first1*`. Owned software
probe daemons retired; the original failure stays failed.

The human readied both physical devices. Current isolated build-214 labs
now launch. TV baseline has 29 AVPlayer probes, advancing 0.274→57.336s
in one session/attempt with zero access-log stalls. The first phone window
launched but saw no device API/media traffic and does not qualify playback;
a longer window then has 73 probes advancing 1.158→148.596s in one session/
attempt, zero access-log stalls. Preserve
`tv-eab5fceb8-ready-baseline1.json` and
`ios-eab5fceb8-ready-baseline{1,2}.json`. Both baseline app processes retired.
These qualify only SDK baseline scope, not transitions, pixels or audio.
A disposable external TV UI driver is compiling to exercise shipped quality
controls and capture app-scoped screen/accessibility state; no production
source changed and no unit suite executes. The native backend and new TV
telemetry window remain bounded and active.

### 10.250 Half-speed pixels and interrupted native UI preparation (2026-10-07)

The independent half-speed Xvfb diagnostic does not reproduce a backward
callback. Film clock is 0.499x; all 4,571 decoded counter samples are readable,
with zero backward/skipped counters. It nevertheless **fails**: two capture
gaps make coverage incomplete and a held-picture bound reaches 170.97ms.
This cannot establish clean pixels or explain the original callback fault.
The expected half-speed clock floor is 0.45x only for this diagnostic; the
100ms optical criterion and zero-hitch checks remain unchanged. Preserve
`firefox-eab5fceb8-half-speed-optical1*`. The exact owned daemon retired by
harness and its private display was stopped. No production measurement
threshold or counter changed.

An interrupted tool session lost its temporary native build files before
a physical UI result was saved; the baseline receipts remain intact.
Disposable runtime work is now in the independent clone's ignored target
area. The fresh TV UI lab uses a separate `tv.plurx.cq.qual214` identity so
a retired lab's Keychain bearer cannot authenticate a new disposable backend.
There are no production URL schemes or shared app/keychain groups.

The first Xcode physical destination lookup missed the TV, but a refreshed
`xcdevice` inventory reports both named physical devices available over the
network. Xcode 27.0 is verified. The UI-only runtime scheme is compiling
against generic tvOS; its physical execution is pending signature validation.
No repository implementation source or unit suite is changed by this driver.

### 10.251 Physical TV controls expose retained successor failure (2026-10-07)

The disposable TV UI driver now **passes its interaction scope**: it opens
the shipped quality menu and requests 1080p then 720p while the film clock
advances. Earlier driver failures remain in `tv-eab5fceb8-ui{2,3,4,5}.xcresult`;
they exposed real tvOS accessibility menu cells, localized `1,080p` labels
and the labeled reveal surface. No product navigation changed to satisfy
the driver. The passed case is `tv-eab5fceb8-ui6.xcresult`, with its exported
app-scoped screen and accessibility attachments.

That UI pass is **not a transition pass**. The companion SDK trace records
`prepared_successor_abandoned:failed` on the 1080p request and the truthful
retained-quality message. All 33 probes remain at 720p in one session/attempt,
advancing 0.534→65.906s with zero access-log stalls. Preserve
`tv-eab5fceb8-quality-ui4.json`. The explicit 32.583s capture contains the
numbered pattern; an earlier XCTest failure capture was black. Isolated
images do not prove continuous physical display or sample-level audio.

The failure journal previously omitted the failing stage and typed item
error. A new diagnostic records stage, readiness/overlap budget, and a
bounded two-error framework-domain/code chain before the successor is
discarded. It leaves the original abandonment record, retention behavior
and deadlines unchanged. Domains are whitelisted; descriptions, resource
URLs and arbitrary nested context never enter the journal. The authored
credential-exclusion regression and production/test sources compile through
Xcode 27.0; no unit executes. Apple build counter advances to 215. The next
failed-only device observation will use the committed diagnostic source.

### 10.252 Diagnostic backend build recovery (2026-10-07)

The diagnostic source is committed at `e4c367634`. The first isolated Linux
build accidentally used debug information instead of the warm no-debug
profile and failed on the owned workspace quota. Birth-time scoped cleanup
removed only that attempt's new artifacts. The pinned no-debug build then
compiled through the daemon but failed at linking; its linker diagnostic was
truncated, so no more specific cause is asserted. Removing rebuildable
dependency incremental caches reclaimed another 1.3 GB while preserving
compiled libraries, daemon objects and all runtime receipts. Only the failed
compile/link is being retried; no unit execution is implied.

Both requested devices are available in the refreshed inventory. The build-215
TV lab and UI-only runner pass strict signature validation, with isolated
bundle identities and no custom URL schemes. The next runtime case requests
only the previously failed 1080p replacement. Final adversarial review and
the subsequent external Fable review stop remain ahead.

A subsequent tiny diagnostic-file write returned `EDQUOT`, confirming the
remaining quota constraint despite filesystem-wide free space. Failed partial
executables and all rebuildable owned incremental caches were removed. The
next pinned build uses `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0`; its
receipt is written to the independent checkout rather than the constrained
lab. Source, compiled dependency libraries and historical receipts remain.

The bounded no-incremental daemon build passed in 2m34s. The first build-215
TV repeat failed before requesting quality: its initial 720p AVPlayer item
reported `CoreMediaErrorDomain -66681`. Apple's installed tvOS SDK names that
audio-start code `kAudioQueueErr_CannotStart`. The proxy recorded zero transport
errors and the owned backend produced media fragments. The physical TV/audio
readiness check is pending; no prepared-successor diagnosis is claimed.
Preserve `tv-e4c367634-diagnostic1.xcresult` and its companion JSON.

The independent phone build and strict signatures passed, but the physical
runner timed out enabling iOS UI automation before any case ran. Preserve
`ios-e4c367634-diagnostic1.xcresult`; its proxy records zero playback probes.
Exact observed disposable app/runner processes, proxies and owned backend
retired, including removal of the synthetic private control. No live producer
drain census is claimed.

Offline analysis of the preserved half-speed pixels places the 164ms lower
hold bound at encoded frame 225, separate from both capture gaps. The prior
report retained only its maximum callback gap and cannot correlate this
later hold. A failed-only half-speed repeat now acquires bounded raw
composition callbacks alongside the pixel counter, preserving the 100ms
optical criterion and all hitch/counter checks. It is a diagnostic, not a
physical-output qualification.

### 10.253 Half-speed callbacks and pixels disagree (2026-10-07)

The exact diagnostic-backend half-speed repeat fails: one backward callback,
one late-frame hitch, five capture gaps, and a 129.16ms lower held-picture
bound (137.52ms upper). All 4,621 optical samples are readable, with zero
backward or skipped encoded counters. Preserve
`firefox-e4c367634-half-speed-optical-d3diagnostic1*`; the exact owned daemon
and isolated display retired.

Offline correlation uses the snapshot wall/performance offsets, differing by
2ms, with an explicit 12ms neighborhood. The callback claiming media time
2.875s (counter 69) coincides with pixels containing counter 64. Its following
callback claims 2.75s while pixels advance to counter 65. This supports a
metadata inconsistency; it does not erase the independently held pixels or
turn incomplete coverage into a pass. The existing future-clock guard records
one earlier anomaly but lets this later outlier seed a backward fault.

A focused follow-up adds the element's current time and actual callback
execution time to bounded lab composition records. No production counter or
threshold changes; no unit executes. It will establish whether the guard's
coarse-clock allowance explains the missed outlier before changing behavior.

The element-clock follow-up has complete optical sampling: 4,608 readable
samples, zero gaps/backward/skipped counters. It still fails the unchanged
100ms criterion with 100.02ms lower/109.22ms upper held-picture bounds, plus
three late callbacks. No future-timestamp outlier recurred; this does not
justify changing the production metadata guard. Callback execution lag stays
below 15ms, while the late reported presentation intervals approach 119ms.
Preserve `firefox-e4c367634-half-speed-optical-d3diagnostic2*`. Its daemon
and display retired.

### 10.254 Preserve failure context until settlement (2026-10-07)

Inspection found eight failed pre-exposure commit branches that discarded the
prepared item before returning to the coordinator. The coordinator already
records the abandonment and then disposes it, so that early cleanup erased
the typed error and original overlap budget before the new journal read them.
Those redundant disposals are removed; the same coordinator owns immediate
settlement cleanup. Incumbent retention, deadlines and post-exposure rollback
remain unchanged. Apple build counter advances to 216. The existing
`testFailedVoluntaryExposureRestoresIncumbentWithoutFallbackReopen` names the
failed-outcome cleanup/retention contract; units remain deferred.

iOS production compilation passed. The isolated tvOS compile harness initially
referenced the production product name in its test-host path; correcting only
that disposable path and retaining the production module name lets the
production/test-source compile pass. No device or unit execution is
implied. Physical failure diagnosis still needs the pending TV output and
phone automation readiness windows.

### 10.255 Exact candidate producer-byte reference (2026-10-07)

The committed candidate `198b37330` passed its pinned Linux build in 2m26s
with no debug information or incremental caches. A bounded eight-second
headless half-speed reference advances at 0.499x without browser hitches or
stalls. This is byte acquisition, not an independent display/audio pass.
Before runtime retirement, only stable encoded media was copied, with a
64 MiB limit and SHA256 inventory (42.03 MB / 115 artifacts); no runtime
configuration, database or credential was copied.

Independent decoding verifies 480 consecutive 1080p counters (0–479) and
192 available 720p counters (0–191), with zero unknown, backward, repeated or
skipped values. The generated input's first 480 counters also decode without
those faults. This rules out counter duplication in these reference bytes,
not every prior encode or the display path. Preserve
`firefox-198b37330-producer-byte-reference1*`; the exact daemon retired.

The isolated Safari session-readiness check still times out after 30 seconds;
its owned driver retires. No current Safari playback qualification is claimed,
and the read-only Mac lock-state query returns unavailable rather than proving
a lock. No Chrome binary or reusable browser image exists in the isolated lab.
A portable official browser dependency is being extracted only inside the
owned lab for a focused same-host comparison, without a global install or
rerunning the passed manual/Auto campaign.

The isolated pitch-preservation experiment also fails the unchanged optical
criterion (complete sampling; 178.39ms lower / 187.47ms upper hold). Disabling
pitch preservation is not a proposed production fix or an audio qualification.
Preserve `firefox-e4c367634-half-speed-optical-pitch-experiment1*`; its daemon
and display retired.

### 10.256 Same-host browser comparison calibration (2026-10-07)

Official portable Chrome 155.0.8059.39 is extracted only inside the owned lab;
its downloaded package/intermediate archive is removed. The comparison uses
the same committed backend, fixture, Xvfb host, shared CPU allocation and
100ms optical criterion. Chrome's viewport origin is measured with a unique
20×16 pixel marker, removed before the scoring window, rather than guessed
from toolbar dimensions.

The first two attempts fail calibration, not playback qualification. The
second bounded capture shows the marker at the viewport corner is partly
clipped (180 exact-color pixels rather than 320). Its screen and DOM geometry
receipts remain in `chrome-198b37330-half-speed-optical-reference{1,2}*`. The
corrected attempt places the marker 40px inward, subtracting its known CSS
position from the observed screen position, and preserves every optical
threshold. Its runtime guard is attached before the case starts.

The corrected Chrome run fails the strict half-speed criterion: 4,590
readable samples, no backward/skipped counters, two capture gaps and
116.49ms lower / 124.99ms upper held-picture bounds. The failure is not
limited to Firefox. Its owned daemon and display retired.

### 10.257 Minimal playback isolates the remaining streaming failure (2026-10-07)

A 20-second copy-remux of checksum-verified candidate producer video/audio
runs through a minimal native MP4 element, without live encoding or Plurx
controls. Both browser references pass unchanged optical limits with complete
4,802-sample windows: Firefox upper hold 96.03ms, Chrome 99.95ms, zero
unknown samples, capture gaps, backward counters or skipped counters. This
is a scoped diagnostic rather than Plurx or physical audio qualification.
Preserve `minimal-198b37330-half-speed-{firefox,chrome}1*`; the owned display
retired.

The next isolation uses the same saved fragments through fully buffered MSE,
with no live encoder or application controls. Its first attempt omits the
owned display environment and fails browser startup before playback; preserve
that failed harness receipt and correct the environment before repeating.
Native readiness questions, Safari session creation, the broader acceptance
matrix, final adversarial review and the subsequent external Fable review
stop remain open. No unit test has executed in this continuation.

The explicit prebuffer preparation reference passes both browsers: Firefox
4,801 samples / 96.00ms upper hold, Chrome 4,802 / 96.04ms; both have complete
sampling and zero unknown, backward or skipped counters. Preserve
`minimal-mse-198b37330-half-speed-{firefox,chrome}5*`. Earlier setup attempts
remain failed: buffer creation ordering/codec spelling, unsupported async
syntax in the synchronous Firefox helper, and video colors contaminating the
calibration marker. The final harness creates both buffers before appending,
polls preparation explicitly and hides the video only during calibration,
restoring it before the scoring window. No production code or limits change.

A saved-segment HLS comparison is now running with the repository's exact
player library. Its checksum-verified fragments are prebuffered and loading
stopped before playback; it removes the live encoder and application controls
while retaining HLS parsing and fragment timestamps. Neither the MP4 nor MSE
reference discharges the actual streaming or physical-output acceptance rows.

The saved-segment HLS reference passes both browsers with complete sampling:
Firefox 4,802 samples / 91.90ms upper hold; Chrome 4,803 / 95.92ms. Both have
zero unknown, backward or skipped counters. Preserve
`minimal-hls-198b37330-half-speed-{firefox,chrome}1*`. This narrows the
remaining failure to the actual application runtime, live producer load, or
their interaction; it does not identify a production fix.

A diagnostic of the actual Plurx player waits for 16 seconds of buffer and
stops continued HLS loading before the unchanged half-speed optical window.
Its first attempt omits the lab's existing `PLURX_BOUND_FFPROBE` binding and
is refused before creating any session. The corrected launcher explicitly
uses the verified self-contained parser, with unchanged backend source.
Preserve `firefox-198b37330-half-speed-optical-buffered-plurx{1,2}*`. The first
daemon retired; the repeat's exact-daemon guard attached before playback.

The corrected actual-player prebuffer diagnostic still fails: 137.51ms lower
/ 146.36ms upper hold, two capture gaps, zero backward/skipped counters.
The recorded runway was 16.83 seconds before stopping further HLS loads.
Its browser trace advances exactly 0.5x without reported hitches/stalls;
independent pixels retain the failure. The exact daemon retired.

A bounded Chrome renderer sampling diagnostic also fails with complete
optical sampling: 104.17ms lower / 112.53ms upper hold, no unknown, backward
or skipped counters. Its longest uninterrupted non-idle sampled span is
99.32ms and includes verification digests, append handling and garbage
collection. Sampling includes scheduling effects and does not establish
causation. Preserve `chrome-198b37330-half-speed-optical-cpu-profile1*`; its
exact daemon retired. A lab-only worker experiment keeps identical SHA-256
verification while moving digest work off the page thread. No production
code or acceptance threshold changes before evaluating that experiment.

Digest-only offload fails (150.19ms lower / 158.50ms upper, one capture gap).
Moving both sample-fingerprint assembly and digest work off the page thread
passes the Chrome experiment: complete 4,557-sample window, 95.92ms upper
hold, accurate 0.498x clock, zero hitches/stalls/backward/skipped counters.
Firefox improves to complete sampling and 91.68ms lower / 100.036ms upper
hold, but remains a strict failure; do not round it into a pass. Preserve
`{chrome,firefox}-198b37330-half-speed-optical-facts-worker1*`. All experiment
daemons retired. The producer-suspension attempt finds no encoder matching
its full identity/path filter and stops before measurement, suspending none.
No producer-free playback claim is made.

### 10.258 Attachment-owned verification candidate (2026-10-07)

The production candidate gives each continuous MediaSource attachment one
lazy verification worker. Artifact and elementary-sample fingerprints share
one loader snapshot; SourceBuffer verification transfers its already-owned
snapshot, preserving actual appended bytes and retained init configuration.
Parsing and all exact ledger comparisons remain in place. Eight outstanding
jobs / 64 MiB and a 14-second deadline bound work; detach rejects pending
work, terminates the worker and revokes its object URL. A platform without
blob workers retains the same verification with cooperative assembly/hash
work and attachment cancellation. No feature switch or readiness gate is
added.

Worker provenance/container-rewrite, ownership transfer, bounded cancellation
and fallback regressions are authored but deliberately unrun. The existing
adapter test loads the media dependency it now initializes. Syntax checks
pass. Normal hook, committed-source build and actual browser qualification
are next; experimental injected-page results are not evidence for the new
production candidate. Phone build-216 UI-runner compilation/signing passed,
without executing units or a device case; the phone currently reports a
connected local-network tunnel, which does not prove it is unlocked.

Candidate `0e778892d` passes its normal tracked hook and pinned exact-source
Linux build in 2m30s. Both shipped browser windows still fail unchanged
optical criteria despite complete capture and observed verifier activity
(142 responses each, zero worker errors): Chrome 104.17ms upper hold;
Firefox 137.47ms. Preserve `{chrome,firefox}-0e778892d-half-speed-optical-verifier1*`.
Their exact daemons retire. The worker implementation is not asserted to
resolve the whole-window acceptance failure. Thirteen PR regression fields
resolve statically; no unit executes.

The diagnostic core split reduces daemon admission capacity and refuses the
family before any session creates. An encoder-wrapper attempt also fails
before playback, with an artwork pipeline identity-change warning. Neither
qualifies a CPU-contention hypothesis. Preserve both failed receipts; their
daemons and the owned display retire. No global affinity or resource guard
changes occur.

A fresh bounded native backend uses the exact current candidate and the
existing self-contained probe. Build-216 helper source checks, bundle IDs
and completion markers are prepared; phone/TV UI attempts remain upcoming.
The phone UI runner's strict signature check passes with host trust-store
access after the sandboxed verifier cannot access that trust. No certificate
or trust settings change.

### 10.259 Physical phone bootstrap and safe-retention evidence (2026-10-07)

The build-216 phone UI runner now executes. Its first case fails before
playback because the isolated app cannot reach the shaping proxy. The proxy
has the host's current address and returns public server identity from the lab
node; host firewall readback requires no settings change. Resetting only the
disposable app exposes its local-network permission sheet. The first scoped
permission handler fails on XCTest's legacy Alert/modern Sheet snapshot
conflict; a direct own-app/name predicate resolves that harness failure.
Preserve all three `ios-0e778892d-diagnostic{1,2,3}.xcresult` receipts.

The third UI case passes its control interaction, but the actual 1080p change
fails safely. Sixteen probes remain at 720p in one session/attempt, advancing
0–30.66s with zero access stalls and no empty-buffer sample. The failure
journal reports `stage=switching:item=unreported:ready_ms=unknown:overlap_ms=9699`.
This is retention evidence, not a successful transition or continuous
physical audio/display qualification.

Build 217 adds fixed commit-checkpoint labels, plus relative film-clock drift
at rendezvous/boundary failure, to distinguish a bounded readiness failure
that has no AVPlayer item error. Outcomes, fences, deadlines and retention
remain the same. iOS UI-runner source compilation and tvOS production/test
source compilation pass; units remain deferred. The next failed-only phone
request identifies the checkpoint before any alignment behavior changes.

### 10.260 Fresh lab bearer and measured cadence refusal (2026-10-07)

The first build-217 checkpoint run reaches an HTTP 401 before playback: the
disposable app's saved Keychain bearer belongs to the previous backend
window. Build 218 reads an explicitly supplied acceptance-launch argument
before consulting the saved vault. This leaves normal bootstrap, proxy
identity checking and saved credentials unchanged. Its focused regression
covers argument precedence without vault reads/writes and is authored but
unrun. iOS UI source and tvOS production/test source compile successfully.

The failed-only phone request now reaches playback and its UI case completes.
Seventeen probes retain 720p; the requested 1080p handoff reports
`prepared_commit_failed:checkpoint=frame-duration:delta_ms=unknown`, with
9,163ms of overlap remaining. This identifies the cadence lookup as the next
diagnostic target; it does not establish whether track discovery, metadata
loading or invalid cadence caused the refusal. Preserve
`ios-0e778892d-prepared-failure-diagnostic5.json` and the fifth UI result.
Client build 218 is paired with unchanged server component `0e778892d`; this
is component-scoped diagnosis rather than final whole-tree qualification.
No successful native transition, continuous physical audio/display evidence
or unit-test execution is claimed.

### 10.261 HLS cadence absence and refreshed TV failure (2026-10-07)

Build 219 retains bounded numeric metadata diagnostics: asset track count,
ready-item presentation track count, minimum-duration validity and exact
time values, metadata error code or deadline exhaustion. It does not log
URLs or credentials. The first case plays at 720p but the UI harness hides
its controls with its permission-triggering tap and never submits a change.
The own-app capture confirms the reveal surface; the harness now reveals it
before waiting for the quality button.

The corrected seventh phone case completes and identifies zero asset video
tracks with 10,746ms overlap remaining. Build 220's eighth case also exposes
two presentation tracks, including one video track; trying that actual
track's minimum duration still returns invalid time (value/timescale zero).
Both requests retain 720p. The ineffective presentation-track fallback is
removed; its presence remains numeric diagnostic evidence only. Unknown
cadence still cannot authorize exposure. Preserve diagnostics 6–8, including
the failed harness receipt. Current iOS production/test source and tvOS UI
source compile; no units execute. A trustworthy HLS sample duration remains
an implementation task, rather than a larger readiness timeout.

The fresh build-220 TV case now reaches initial playback and records six
720p probes. It then fails before the quality request with
CoreMediaErrorDomain -66681 (AudioQueue cannot start), reproducing the
earlier SDK/audio-start refusal with current bootstrap credentials. The
quality-control failure is downstream of that item failure, not a focus
proof. Preserve `tv-0e778892d-prepared-failure-diagnostic2.json` and its UI
result. Both app runners terminate their owned app; their proxy forwards
close and private control copies retire. Continuous physical audio/display
and a successful native quality transition remain unmeasured.

### 10.262 Fragment-derived cadence and first phone SDK handoff (2026-10-08)

The candidate resolves minimum video sample duration from the actual bounded
init/fragment sample tables, including trun, tfhd and trex defaults. It
inspects only the item's media namespace, refuses redirects/encoded path
escapes, encrypted/discontinuous/sliding timelines and multiple master
variants, and bounds init/fragment bytes and sample counts. Its result is
scoped to the inspected item interval. Valid asset-track minimum duration
remains the first source. Missing or malformed proof retains the incumbent.
Local and Shared continue decoded alignment with this duration; Shared still
requires its eventual rendezvous to fit the inspected interval.

The ninth phone case verifies real fragment cadence but refuses when a
rendezvous chosen after inspection lies outside that interval. Local now
chooses one future film instant before inspection/seek; all follow-up proof
uses that same instant. Its future lead accounts for the existing inspection
and alignment allowances within the original overlap. The rendezvous wait
uses only that overlap's remaining time, rather than a fresh phase deadline;
no physical overlap extension or exposure-fence removal occurs.

The tenth build-222 case completes and adopts the 1080p successor from 720p.
Eighteen SDK probes share one viewer attempt, advance 1.17–35.57s, stay
playing, report zero access stalls and no empty buffer. The handoff changes
its server session as expected; the last 720p / first 1080p probe clocks are
19.44s / 21.27s. Fragment cadence verifies and no prepared-commit failure is
reported. This is one successful SDK handoff, not a continuous physical
audio/display measurement or the required repeated qualification campaign.
Preserve `ios-0e778892d-prepared-failure-diagnostic{9,10}.json`. Client build
222 remains paired with unchanged server component `0e778892d`.

Three focused regressions cover real video duration/default resolution,
malformed/missing duration and interval refusal, and namespace escape. Their
source compiles for tvOS; iOS production/UI source compiles and strict lab
signatures pass. Seventeen regression fields resolve statically; unit
execution remains deferred.

The post-startup CPU split preserves the actual encoder executable and
daemon admission. It applies only to verified owned descendants and restores
surviving threads. The optical run still fails (341.69ms upper hold, five
capture gaps), so it supplies no remedy or production qualification. Its
exact daemon and virtual display retire; receipts are copied locally.

### 10.263 Repeated-request control ownership (2026-10-08)

The first alternating manual subset stops on its second request and is a
failed series. Its first upshift reaches the successor; the reverse request
retains current playback. Build 223 settles the quality-only progress pin
after actual frame proof, retaining a viewer seek's separate ownership and
rejecting stale/invalid completion. Its failed-only two-request rerun still
refuses the reverse request and now identifies `transport:410:session_ended`
followed by `prepared_offer_ended:reason=not_reporting`. The actual owner
problem is that Apple discards the successor control bootstrap supplied by
the prepared payload and keeps reporting to the retired predecessor.

Build 224 preserves that bootstrap, validates its protocol/epoch/generation
and exact named successor path, and keeps it pending until the predecessor's
accepted committed acknowledgement. Rebind also requires this controller to
remain started and own that exact successor session. New-title/stop cleanup
discards pending ownership. The successor's reporter starts with its supplied
identity and the same frozen transport origin; no guessed endpoint/owner or
new feature switch is introduced. The predecessor still carries the commit.

The failed-only retry reaches three sessions in order (720p, 1080p, 720p)
within one viewer attempt. Twenty-four SDK probes advance 1.17–47.54s with
zero access stalls and no empty buffer. The first accepted rebind is logged;
the second settlement is still retrying `425 owner_transition` near teardown.
Do not count this as a fully settled repeated series, twenty successes or
continuous physical audio/display evidence. Preserve the failed manual
subset, progress-pin retry and successor-control retry under their distinct
`ios-d8bb10381-*sdk1` names. Client build 224 is component-paired with the
unchanged server `0e778892d`, not a final whole-tree receipt.

Progress-pin and bootstrap wire/namespace regressions are authored and compile
with tvOS production/test source; iOS production/UI source and strict lab
signatures pass. Nineteen regression references resolve statically. Units
remain deferred. A fresh Safari readiness attempt again times out in 30.28s;
its owned driver retires, and its source-named receipt preserves the earlier
readiness result rather than replacing it.

### 10.264 Conservative presentation cadence and batching handoff (2026-10-08)

Build 226 also reads fragment decode timestamps and composition offsets.
The tolerance cannot exceed the smallest positive actual presentation spacing;
duplicate timestamps, missing decode-time proof and arithmetic overflow refuse
qualification. This bounds reordered and variable-cadence fragments rather
than treating decode durations alone as presentation cadence. A fourth focused
cadence regression is authored. iOS and tvOS production/test source compile;
twenty regression references resolve statically. No units have executed.
The TV item-failure diagnostic reports only audio output count and finite
sample rate, without route names, identifiers or media URLs. It is compiled
but awaits its new physical measurement. New-control setup clears pending
successor metadata before an invalid bootstrap can return.

A corrected Firefox diagnostic starts optical acquisition after forward
buffering, stopped consumer loads and settling. Pausing only two identity-
verified owned producers passes its diagnostic window (95.942ms upper hold,
no capture gaps). The matched unpaused post-ready case fails at 170.891ms
and one capture gap. The earlier buffered case included acquisition during
initial filling, so it is not producer-free buffered-only evidence. A normal-
loading producer nice-floor diagnostic still fails at 375.039ms despite
complete sampling. Its census covers 885 threads across thirteen owned
FFmpeg processes; no shipping priority change is justified. Guards retire
the exact daemons and display; paused identities are resumed before retirement.
These comparisons do not qualify the shipped half-speed player.

The human assigns final unit execution, failed-test retries and merging to
the session **Coordinate PR merge batches**. Finish qualification and the
final adversarial review here, then preserve the requested Fable review pause.
After release of that pause, send the exact candidate, regression fields,
receipts and independent-clone constraint to that session. Do not merge or
run final units here. The work remains a draft and is not ready for handoff.

### 10.265 Build-226 device measurements (2026-10-08)

The fresh TV runtime again stops before any quality request with CoreMedia
−66681, after six SDK probes. At item failure it reports one output and a
48 kHz audio sample rate. This proves route metadata exists, not that physical
audio is working. The isolated UI case fails and its own-app attachments and
`tv-0e778892d-audio-route-diagnostic226.json` preserve that failure.

The phone's two-request case gives each request thirty seconds of observation.
It reaches three sessions (720p, 1080p, 720p) within one viewer attempt and
records thirty-seven SDK probes. The first control rebind is accepted, but
`425 owner_transition` follows; no second accepted rebind is measured. Preserve
`ios-226-presentation-control-sdk1.json`. Longer observation therefore does
not yet qualify repeated settlement. A bounded proxy-only refusal classifier
is prepared to distinguish publication/lease, missing worker and admission
authority changes without modifying shipping code or retaining credentials.
No fast-lane unit test runs; the designated merger owns that phase after
qualification, adversarial review and release of the Fable pause.

The one-handoff proxy classifier finishes with twenty SDK probes and records
two `publication-or-lease` responses. No worker-unavailable or changed-admission
classification is recorded in that run. It preserves
`ios-226-control-refusal-{sdk1,context1}.json`. This narrows the first successor's
425 source; it does not establish a second prepared commit or physical display
continuity. The exact native helper and daemon retire through their guard;
private control copies and launch arguments are cleared.

### 10.266 Background caption-fixture resource budget (2026-10-08)

The unmodified normal-producer Firefox census case passes its complete optical
window at 96.458ms upper hold, with zero capture gaps, unknown pixels, backward
frames or skipped counters. Preserve the earlier failing cases; this single
diagnostic pass shows variability and does not establish the full campaign.
Twenty-nine activity snapshots observe at most four simultaneous owned FFmpeg
processes and 153 threads. Background Live TV caption probes reach 97 threads;
foreground VOD producers reach thirty in this run. Lifetime process counts
are not simultaneous admission counts. The exact daemon and display retire.

Synthetic caption-fixture generation now bounds filter pools and its MPEG-2
encoder to one thread; mux preparation also bounds its filter/decoder pools.
The actual production Live TV graph audited by the self-test is unchanged.
This targets fixture production, not every caption-probe child or a proven
remedy for the browser hold. The existing byte-ground-truth regression
`the_caption_fixture_carries_608_and_708` is named for the merger; twenty-one
regression fields resolve statically. Pinned Rust 1.97.1 is verified and the
all-targets compiler loop runs before publication; unit execution is deferred
to the designated merger. Exact-source runtime measurement remains needed.

The exact committed-source Linux build of `4bfe03058` passes on pinned Rust
1.97.1. Its optical case fails at 125.002ms upper hold with one capture gap.
The role census measures synthetic generators at twenty-one threads, with
explicit filter/encoder options of one; actual caption graph workers still
reach ninety-seven without encoder thread options. This preserves
`firefox-4bfe03058-half-speed-optical-caption-budget1*` as failed evidence and
does not claim that the fixture cap fixes browser timing.

The boot graph audit now supplies a one-thread software encoder budget to
the existing production plan constructor. It had no foreground admission
budget and passed None, allowing FFmpeg automatic encoder pools. This keeps
the production builder, filter graph, captions and ordinary playback admission
policy; only the background audit's encoder budget changes. The existing
software caption-ground-truth regression covers both deinterlace modes.
Twenty-two references are recorded for static validation; units stay deferred.

### 10.267 Exact audit budget, failed optical window and quota recovery (2026-10-08)

The committed `67520f7a8` archive builds on pinned Rust 1.97.1 in 2m29s;
normal catalog, formatting, Clippy/all-targets and served-script syntax hooks
pass. Its graph-worker role census measures twenty-four threads with an
explicit one-thread encoder option, down from ninety-seven; synthetic fixture
generators remain twenty-one. This is a measured background resource reduction,
not an optical acceptance fix. Its complete optical window has 4,569 samples,
zero unknown pixels/capture gaps/backward/skipped counters, but fails at
145.967ms upper hold. Preserve the source-named caption-budget2 receipts.
The web controller consumes actual element rate on ratechange; no separately
saved rate mismatch is identified. No further priority or foreground decoder
policy change is justified by these comparisons.

The first committed-worker full Firefox campaign is interrupted by EDQUOT
on a log write. There is no completed campaign verdict. Its exact guard
retires the daemon; the final receipt write also hits quota. The orphaned
packaged driver and twelve recorded descendants are retired by executable,
PID and start identity. The guard-identified runtime and driver-log-identified
profile are removed after preserving failure logs. Fifteen remote raw optical
duplicates free 340,380,864 bytes only after matching every byte's SHA-256
against preserved local copies. Unused installer archives free 147,780,392
bytes; installed browser roots and the warm compiler target remain intact.
Preserve the infrastructure-failure and quota675 cleanup/retirement receipts.

Only the interrupted fifteen-manual/five-Auto campaign is restarted on the
same committed code under `worker-full20-quota-retry2`; it has a new bounded
guard that also tracks its packaged driver and can report final retirement
on stdout if quota prevents writing. Earlier product failures and the
interrupted series are not erased or counted as successes. No units run.

Native capture research finds that [Apple's ReplayKit overview](https://developer.apple.com/documentation/replaykit)
explicitly excludes AVPlayer content. No ReplayKit instrumentation is added and no
AVPlayer capture claim follows from it. Physical/native audio/display remains
open; software source/loopback comparisons retain their stated scope.

### 10.268 Batched merger ownership and current-app capture preparation (2026-10-08)

The human designates Codex session `01a11907-f720-71b1-8c51-89902b919e6f`,
**Coordinate PR merge batches**, as the final landing owner. Finish software
and runtime qualification here, perform the final adversarial review only
when main-ready, resolve its findings, and preserve the explicit external
Fable review pause. After the human releases that pause, send the exact ready
head/base, pull request, regression fields and scoped receipts to that session.
It owns fast-lane unit execution, failed-test fixes/retries and merging. It
must use an independent clone: its reported checkout is the human's checkout,
which this effort is explicitly forbidden to use. No handoff has been sent
and no final review or unit suite has started.

The SDK 27 ScreenCaptureKit headers expose
`presentPickerForCurrentApplication` for iOS and tvOS. An ignored, separate
CQ Lab helper uses that app-only system picker, excludes camera/microphone,
and writes app video/audio to its own container. The recorder is bounded
to 180 recorded seconds, 256 MiB, and a 300-second overall stop; it stops
on backgrounding and refuses to overwrite an existing owned receipt. This
is capture preparation, not a physical speaker or display-photon measurement.
No production source, capture setting or audio-session policy changes.

The helper passes iOS/tvOS SDK compiler syntax checks; signed iOS lab build
227 and its UI-only harness compile successfully. Strict bundle signature
verification passes, and installation onto the named 17promax succeeds after
a fresh device inventory initially reports disconnected. The app-only picker
and AVPlayer/audio capture have not yet been qualified. The exact committed
Firefox fifteen-manual/five-Auto quota retry remains active separately.

The first app-only picker snapshot is retained without granting capture. A
second diagnostic accepts only the observed system prompt naming Plurx CQ Lab,
records its setup UI, backgrounds the app to stop capture, and retrieves only
its owned container output. The finalized receipt reports thirteen recorded
seconds and no microphone/camera. The 292,653-byte MP4 has an H.264 video
track at native portrait dimensions and no audio track; there was no playback
on this silent setup screen. This proves the bounded own-app capture setup,
not AVPlayer capture, playback audio or physical continuity. Preserve
`ios-227-owned-app-picker{1,2}*` and the picker2 container receipt/video.

The second full Firefox attempt also ends in EDQUOT without a campaign
verdict. Its guard retires the exact daemon and tracked driver. Logs are
preserved privately before removing the exact 1,681,685,438-byte runtime and
469,132,693-byte log-identified profile. Fifteen more remote optical raw
duplicates free 269,699,904 bytes only after local preservation and matching
SHA-256. In the owned compiler target, 771 six-hour-old daemon linker objects
from an older build hash occupy 1,288,716,528 bytes; only those stale objects
are removed after proving no owned compiler active. The current executable's
SHA-256 stays unchanged, and the warm current/third-party dependencies remain.
The exact-source full campaign retries under `worker-full20-quota-retry3`
with a bounded fifty-minute guard, preserving failed/interrupted attempts.
No product criterion, normal forward buffer or planned transition count changes.

A fresh bounded Safari readiness attempt, `safari-readiness-67520f7a8-1`,
again times out creating its isolated session after 30,298 ms; the owned
driver retires. No personal Safari settings or remote-automation preference
is changed, and no native Safari playback evidence is claimed.

Separate lab build 228 compiles the production Apple source plus the bounded
current-app recorder and a two-request UI probe. Its own backend/proxy helpers
are syntax-checked and prepared for server component `67520f7a8`, with actual
display-aware Auto enabled only on that disposable lab server. They have not
been launched: keep the full Firefox runtime uncontended until it finishes.
The next phone measurement pairs the same scoped SDK/control diagnostics
with captured AVPlayer/app audio; captured playback remains unmeasured now.

Additional capacity cleanup verifies the current daemon's Cargo dependency
fingerprint before removing the other, unused compiler-profile core library
and metadata (551,065,526 bytes). The current core dependency and daemon
SHA-256 remain unchanged; current/third-party compilation caches stay warm.
The inactive owned packaged Chrome directory (461,618,308 bytes) is also
removed after proving no process references it. Chrome's earlier receipts
remain, but future Chrome measurements require re-provisioning its isolated
browser. Together these recover another 1.01 GB without changing Firefox,
fixtures, current compiled code or product behavior. Preserve
`quota675-retry3-unused-profile-browser-cleanup.json`.

The prepared native proxy records only bounded booleans/numeric fields for
successor control presence/protocol/path/generation shape, plus fixed known
425 response classifications. It retains no request bodies, bootstrap URLs
or credentials. These observations are prepared, not measured outcomes.
The tvOS SDK identifies AudioQueue -66681 as CannotStart; the previous route
metadata does not establish a working audible output. Keep that failure open.

### 10.269 Committed-worker Firefox twenty-transition runtime pass (2026-10-08)

`firefox-67520f7a8-worker-full20-quota-retry3` completes in 1,483,269 ms
and passes: fifteen manual and five actual Auto transitions, one session,
one player generation, zero keeper fires, hitches, stalls and case errors.
The measured server build is `67520f7a8`; TTFF is 2,764 ms and the final
observed clock ratio is 0.998. Manual callback/video gap maximum is
84.14 ms; the five Auto changes reach a maximum 84.08 ms. Preserve the
complete JSON/JUnit, ownership guard and cache-cleanup receipts.

This is the committed shipped-browser callback/transport scope. The receipt
explicitly calls its video evidence partial; there is no whole-window optical
or audio capture here. Earlier half-speed optical failures remain failed.
The two quota interruptions have no campaign verdict and do not contribute
to the success count. No unit test runs.

The shipped successful harness already removes its runtime/cache and closes
the browser. The exact guard reports retired_by_harness; the daemon, tracked
driver and guard-identified runtime are absent. No broad temporary-directory
or user-cache cleanup occurs. A subsequent separate phone lab backend starts
on the same compiled server component only after that retirement. Lab build
228 pairs two requested quality changes with the bounded current-app recorder
and token-free control-shape diagnostics; its runtime result is still pending.
The branch's newer `3eae20c61` commit changes documentation only; this remains
a component-scoped receipt, not a final main promotion receipt.

### 10.270 Native app pixels, missing captured audio and telemetry counting (2026-10-08)

Lab 228 records 23 seconds of actual synthetic AVPlayer video, but its UI
probe stops before any quality request. Its activity trace shows the initial
app tap invokes automatic handling of the app-capture system prompt; the
subsequent explicit prompt wait fails, and accessibility-description collection
raises a JSON-decoding error. Preserve that failed setup attempt and video.
The lab harness now handles only the named capture prompt before tapping the
app and avoids collecting that problematic description during capture.

Lab 229 then passes its two-request UI case against server component
`67520f7a8`: 41 SDK probes over three sessions observe 720p → 1080p → 720p,
zero access stalls and no reported prepared/item failure. Its finalized
77-second own-app movie visibly contains the burned-in source clock. The
strict clock ROI is calibrated against independently visible counter 269
in the earlier recording; guard and checksum agree. The preserved whole
movie analysis has zero observed backwards/skipped counter values where
readable, but 161 unknown samples and 2,133 capture gaps under the unchanged
12.5 ms sampling limit. It is incomplete, including menu/startup/background
regions, and does not qualify physical display continuity. The conservative
upper hold spans unknown intervals and is not an observed 45-second freeze.

App-audio output registration succeeds but delivers zero buffers/samples;
the movie contains video only. This narrows missing audio to the capture
feed, without proving whether physical playback was audible. Camera and
microphone remain excluded; no normal production audio routing changes.
Preserve `ios-229-capture-two-requests2*`, the container receipt/movie, optical
receipt and SDK/control-context receipts.

Four bounded 425 observations classify as publication-or-lease; all fourteen
observed prepared offers carry valid successor-control shapes. Repeated
`surface_log_only` reasons are suppressed per attached generation by
`noteSurfaceLogOnly`. Therefore one emitted control-rebind note is not a
count of handoffs and cannot establish that the second handoff failed to
settle. Earlier comments about only one measured rebind retain that limited
telemetry scope; treat second settlement as not directly counted, rather
than diagnosing failure from the missing repeated note. A bounded lab 230
three-request probe is prepared to count actual accepted control responses
by hashed canonical session namespace. No production fix or unit run is
justified by the deduplicated note count.

### 10.271 Three native requests and independently accepted control namespaces (2026-10-08)

Lab 230 passes three consecutive requested changes: 720p → 1080p → 720p →
1080p, 58 SDK probes and no reported failure. The owned proxy separately
counts successful protocol-valid control responses by SHA-256 of canonical
session namespace. All four SDK-observed sessions have accepted controls,
with 12, 15, 16 and 7 replies respectively. Six temporary publication-or-lease
425 responses do not prevent those accepted exchanges. This confirms the
reporter reaches each successor; repeated log-note counts were not a reliable
settlement counter. No speculative production control patch is added.

The bounded movie finalizes at 111 seconds; app-audio registration succeeds
but again yields zero samples. Preserve `ios-230-capture-three-requests3*`,
SDK/control-context receipts and the exact retired native230 backend/guard
receipts. This remains a three-request SDK/app-video scope, not twenty
transitions or physical audio/display acceptance.

Lab 231 compiles a full fifteen-manual/five-Auto UI series. It starts at
1080p in landscape, alternates fifteen manual choices down/up, then uses the
existing Auto choice. A lab-only authenticated coordinator derives link
stages from the same runtime's observed positive encoded-candidate peaks,
waits for two advancing SDK probes at each Auto target and ends on failure
or a 240-second stage timeout. Catalog and initial measured 1080p are checked
before spending time on the series. Ordinary production policy remains.
Its app-only recorder is bounded to 1,800 recorded seconds / 1.5 GiB, with
camera/microphone excluded; read-only numeric route/player audio metadata
helps distinguish missing capture from mute/volume state. The prior runtime
retires before the new forty-minute guarded runtime starts. Units remain
owned by the designated merge session after review and the Fable pause.

### 10.272 Full native startup blocked; continue independent optical work (2026-10-08)

The signed lab 231 full-series app/UI harness compiles. Before any test case
starts, Xcode reports that 17promax is locked. There are zero playback probes
and zero transitions; preserve `ios-231-full20-series1-infrastructure-block.json`
and the launch log instead of assigning a product verdict. The exact waiting
Xcode process is retired, the proxy receives its owned stop marker, disposable
launch arguments are cleared, and the forty-minute native backend/guard retire.
The phone-unlock request remains pending; no unrelated device settings change.

Independent Firefox follow-up keeps shipped source `67520f7a8`, normal
producers and the unchanged strict optical criteria. It stops only the
existing D3 acquisition observer before the independent pixel window, to
measure its contribution rather than speculate about it. Ordinary player
frame probes remain; this is an observer comparison, not a fully uninstrumented
shipping qualification. The owned virtual display and exact daemon are bounded
and guarded. Preserve the separately named d3-stopped1 results. No units run.

### 10.273 Paired observer comparison and designated merge owner (2026-10-08)

The normal-producer Firefox half-speed window with D3 acquisition stopped
passes its unchanged optical criteria: 4,586 samples over 19,112 ms, lower
hold 87.561 ms and upper hold 95.872 ms. The matched D3-enabled comparison
fails: 4,584 samples over 19,103 ms, lower hold 154.233 ms and upper hold
162.572 ms. Both captures are complete with zero unknown samples, capture
gaps, backwards frames or skipped counter values. Production source remains
`67520f7a8`; the verifier, producers, ordinary frame probes and strict limits
are unchanged. Preserve both separately named `d3-stopped1` and `d3-enabled2`
report sets, raw pixels and checksums. One pair suggests an observer effect
but does not establish causality or qualify uninstrumented shipping playback.

The enabled comparison finishes before its external guard attaches. Record
that limit honestly: a subsequent exact-command process census finds no owned
comparison daemon or wrapper. The bounded owned virtual display then retires
through its own stop marker. No unrelated process or host policy changes.

The user explicitly designates `Coordinate PR merge batches`, session
`01a11907-f720-71b1-8c51-89902b919e6f`, to receive the ready work. No handoff
has been sent while qualification remains open. Finish qualification and
fixes, obtain final adversarial review only at readiness, then stop for the
human's external Fable reviews. After the human releases that pause, hand off
the exact candidate and receipts to that session. It must use an independent
clone, run the required fast-lane units once on the merging code, rerun only
failed tests, fix failures and merge with all Regression-Test landing lines.
No unit suite or merge runs in this continuation.

### 10.274 D3 absent from startup: pixel pass, callback fault preserved (2026-10-08)

A fresh `firefox-67520f7a8-half-speed-optical-no-d3-1` run disables the optional
D3 acquisition observer from startup. The unchanged independent optical
criterion passes: 4,556 samples over 18,985 ms, complete capture, zero unknowns,
gaps, backwards/skipped counters and 95.876 ms maximum upper hold. The overall
report fails on one late-frame callback fault: expected-display step 136.32 ms
and callback step 153.26 ms at media time 2.5 seconds. Preserve the failure,
rather than replacing it with the optical verdict.

Checksum-validated captured source counters 57–62 around that media position
have conservative pixel upper holds 91.657, 91.652, 83.192, 87.478, 87.625 and
75.010 ms. This does not infer browser/capture wall-clock synchronization;
it compares the same burned-in source positions. It demonstrates the callback
fault alone does not establish an optical freeze in this window. No production
measurement threshold or diagnostic counter is changed. The exact daemon
retires through the harness/guard and its owned virtual display retires.

The next fresh full fifteen-manual/five-Auto run adds continuous post-startup
independent pixels to the existing committed qualification campaign. A bounded
120 Hz cropped recorder preserves raw pixels plus per-packet checksums. Capture
starts before any manual request and stops before the deliberate End operation;
initial startup and physical/audio output are outside that explicit scope.
The optical ROI uses the original encoded clock's proportional position so
720p and 1080p occupy the same displayed region. Whole-window completeness and
unchanged 100 ms hold / zero backwards/skipped criteria determine the added
optical verdict; ordinary qualification failures remain failures. The capture,
display and exact daemon are bounded. No verdict is assigned while running.

A fresh 17promax lock-state query reports passcodeRequired=true. The prepared
phone series remains blocked before launch; no repeated Xcode launch or unit
execution is used to rediscover that condition.

### 10.275 Continuous recorder setup refusal and bounded retry (2026-10-08)

`full20-optical1` stops before the first quality request because the recorder
produces no frames. Its warning identifies the output duration parameter;
combining `-copyts` absolute capture timestamps with output `-t 2100` places
the output stop before the first timestamp. Preserve the failed setup report,
empty raw/MD5 files and warning. This is not a product transition verdict.
The exact owned daemon and its display retire.

The ignored lab-only helper removes that output duration option and uses an
independent 35-minute wall-clock recorder stop instead. Fresh `full20-optical2`
runs the same committed qualification behavior with a fresh forty-minute
owned display and exact daemon/browser guard. It does not overwrite an earlier
receipt or change production code, thresholds, encoding policy or user devices.
Its eventual preserved pixels will also support separate conservative
per-switch source-counter join analysis against pre-switch cadence. That
analysis explicitly scopes its display-interval assumption to the software
display and cannot establish physical audio/display qualification.

A fresh isolated Safari readiness check (`safari-readiness-67520f7a8-2`) again
times out creating a session after 30,319 ms. Its exact owned driver retires;
no global Remote Automation preference or personal Safari session changes.
The browser campaign remains the only playback workload on the Linux lab.
Its captured packet checksums and burned-in source counters are readable
after resolution changes. Lightweight tail matching initially fails because
raw and MD5 sinks buffer independently; exact packet-index reads validate
checksums at packets 0, 120, 1,200 and 56,984, with readable source counters
26, 242 and 11,398 after the initial setup-screen packet. That is capture
progress, not a completed transition/whole-window verdict.

Current-source rapid-selection/seek-collision helpers are prepared for serial
execution after the active campaign. An unsent handoff preparation retains all
22 landing regression fields and explicit remaining scope; no recipient
message is sent before readiness and release of the Fable pause.

### 10.276 Captured manual campaign fails; current lifecycle cases pass (2026-10-08)

`firefox-67520f7a8-full20-optical2` completes all fifteen manual requests in
one session/player. Its unchanged video-gap p95 bound fails at 169.62 ms
against 100 ms, so the existing qualification campaign does not run Auto.
This is not twenty accepted transitions and is not silently retried. Reported
clock is 1.003×, hitches/stalls are zero and dropped-frame count is 73. The
independent 889,336 ms capture is incomplete: 106,725 samples, zero unknowns,
221 sampling gaps, zero backwards counters, 76 skipped source counters and
299.988 ms maximum upper hold. Preserve the raw pixels, packet checksums,
report, warnings and separately scoped join analysis. The capture cannot
qualify whole-window continuity. Its analysis records fifteen conservative
join bounds as not proven; no physical-refresh or physical-output claim follows.
The exact daemon's End census is empty after five seconds and its guard/owned
display retire. Earlier successful headless callback evidence keeps its scope.

The separate current-source rapid-choice case passes: final choice 720p settles
in 4,056 ms and preserves session, player generation and family identity,
with zero reported hitches/stalls. The existing suite deduplicates identical
fixture/quality/operation case names, so the seek-collision case is executed
separately rather than counted from the first run. Its own report passes with
zero reported hitches/stalls. Preserve `selection-lifecycle-current1*` and
`selection-seekcollision-current1*` receipts; these are focused lifecycle
diagnostics, not physical audio/display or full twenty-change qualification.

The installed ScreenCaptureKit SDK explicitly marks `minimumFrameInterval`
unavailable on iOS/tvOS; no unsupported frame-rate setting is added. A fresh
ignored lab232 helper registers a separate screen output and counts valid
sample timestamps, minimum/maximum positive intervals and nonmonotonic/invalid
times. It retains/copies no pixel sample and preserves camera/microphone
exclusion, normal player/audio policy and recording/time/file bounds. Its
numeric receipt will distinguish screen-stream cadence from recording cadence
when the phone can run. Its iOS app/UI harness compile succeeds (`apple232-cadence-ios-build.log`);
no native run or unit execution is claimed. tvOS online playback deliberately avoids explicit audio
session activation because that previously regressed startup; the blocked
physical route does not justify restoring that behavior speculatively.

### 10.277 Focused display comparison, native automation block and parallel ownership (2026-10-08)

`firefox-67520f7a8-headed-no-recorder3` passes three manual changes on the
matched 1920×1200 software display with no independent recorder. No Auto or
physical-output result is claimed. This short comparison narrows possible
capture contribution but does not establish causality for the longer captured
series. Its exact guard/display retire. The full captured series' 430,790,976-byte
remote raw duplicate is removed only after local SHA-256 preservation agrees;
the local pixels and all receipts remain intact.

17promax later reports passcodeRequired=false. Lab232 recompiles its private
launch arguments and passes a second pre-launch unlock check. Its UI runtime
runner then exits65 before any test case with 'Timed out while enabling
automation mode'. There are zero playback probes/transitions. Preserve
`ios-232-full20-series1-infrastructure-block.json`, Xcode log and result bundle.
The controller writes its owned stop marker and clears disposable launch
arguments; proxy/backend/guard retire. A subsequent device read still reports
unlocked, with compatible usable Developer Disk Image services. That rules
out simply counting this as another measured locked-device playback failure;
OS UI automation readiness remains unresolved. No unit suite executes.

The human explicitly requests separate parallel sessions. Each clones the
acceptance branch independently and avoids the human checkout. Ownership:

| Session | Work | Coordination boundary |
|---|---|---|
| `01a11c09-4336-7bc2-9423-848cb636eb0a` | Browser capture/observer/display attribution | No native/Rust/status edits; coordinate remote playback first |
| `01a11c09-6210-75d3-8c44-412016ce45f3` | Apple automation and lab capture | Own copied helpers; no production/status changes without agreement |
| `01a11c09-7e9c-77d3-97da-747c8cb2fa50` | Source/lifecycle/pressure inventory and focused helpers | Offline evidence first; coordinate lab and production file ownership |

This session retains integration and the shared status/ledger. Unit execution
still belongs to the designated merge session after readiness, final adversarial
review and the human's external Fable pause. Parallel development is not the
final adversarial review and does not waive any qualification scope.

Parallel browser analysis validates all 106,843 raw packets and reproduces the
retained optical metrics. It finds all 76 skipped counters across adjacent
captures within 12.5 ms, and eleven source-counter holds whose lower bound
exceeds 100 ms without a sampling hole. The worst such hold is counter5676,
191.663 ms lower / 209.403 ms upper. Therefore callback coalescing and the
221 capture holes cannot alone dismiss the pixel failure. Other callback
windows disagree with pixels: the sixth request's 134.94 ms callback window
has all expected counters and a 58.331 ms pixel upper bound. These are offline
source-scoped observations, not proof of which renderer/capture layer caused
the eleven adequately sampled holds. Preserve both classes of observation.

Parallel Apple analysis finds installation, testmanagerd connection and runner
authorization succeeded; timeout occurred after those steps while enabling
OS automation. It is not evidence for changing trust/developer settings.
The matrix inventory parses 192 receipts and preserves their source/scope;
paused-media suspension is a surrogate, and the older read-pressure receipt's
zero physical read bytes cannot prove disk pressure or shared-reader fairness.

The browser session additionally identifies an acquisition-timestamp limit:
upstream FFmpeg8.0.1 xcbgrab timestamps before its synchronous image request,
not after image completion. The retained pipeline uses `x11grab -copyts`,
120 Hz, the measured cropped ROI, RGB24 nearest-neighbor 336×4, rawvideo and
framemd5 tee outputs with a 1/1,000,000 encoder timebase. Its closed command
provenance is preserved in `full20-optical2-recorder-provenance.json` under
the owned runtime artifacts. It did not separately bracket image acquisition.
Therefore the eleven point-timestamp lower/upper estimates remain algorithm
outputs, not latency-corrected actual display-hold bounds. No failed receipt
is removed or changed. A future bounded acquisition should preserve request
and reply timing brackets rather than assume the image instant equals PTS.

### 10.278 Parallel integration and app-owned SDK series preparation (2026-10-08)

Integrate the browser session's `629bfbf62` as `31b9ba39d`: standalone offline
attribution validates every raw packet and exactly reproduces retained metric
values, without changing verdicts or thresholds. Integrate the source session's
`e488eb1d8` and `b60c218fc` as `aa2bc875d` and `ed23482d7`: focused lifecycle
helper, one catalog source-glob, indexed 26-row matrix and SHA-bound inventory.
Normal child hooks pass pinned compiler/format/JS checks; no units run. The
helper's runtime is still unrun and does not claim switches, app backgrounding
or physical/audio proof.

The Apple session's backend-free lab233 readiness reproduces the same OS
automation-enable timeout with zero cases, while the phone remains unlocked
and its DDI usable. Runner installation/authorization succeeds and the exact
owned runner retires. No full native campaign retry or OS trust/developer/route
change follows. Its copied capture helper and readiness harness compile.

Prepare a fresh ignored lab234 app-owned runner. An owned copy of PlayerView
adds one registration call and a QA-only task that invokes the unchanged
`PlayerController.selectQuality` entry point; the primary production source
is untouched. It waits on the authenticated isolated coordinator for two
advancing SDK probes at each target, fifteen manual requests spaced at least
thirty seconds, then the existing catalog-derived five-Auto coordinator.
Retained/failure outcomes end the series; deadlines stay bounded. CoreDevice
can launch an authorized own app without XCTest's UI automation mode. This
is SDK/normal selection-method scope, not menu-tap or physical/audio evidence.
Compile before any launch; no result is claimed while preparing. No unit
suite or final adversarial review begins.

Lab234's app-owned runner now compiles and its signed app identity verifies
as `tv.plurx.cq.qual216`, version234. A fresh phone read still reports
passcodeRequired=false. Install only this own app and prepare a fresh isolated
backend/guard; the disposable launch JSON is mode0600 and never printed.
The app task reports terminal failure back to its authenticated coordinator
and stops the normal player, so a failed setup/retained outcome cannot leave
the coordinator waiting silently. Do not count any transitions before
actual SDK observations. No app-video/audio recorder is enabled for this
first method-path series; it cannot fill physical/capture acceptance rows.

CoreDevice launch succeeds for own lab234 (exit0), without XCTest automation.
Initial actual SDK probes advance at 1080p with zero reported failure. The
series is now active; wait for target observations before counting any
manual or Auto changes. No UI-tap, capture or physical-output claim follows
from the successful app launch.

### 10.279 First app-owned request safely retained during startup (2026-10-08)

Lab234 launches normally and emits three advancing initial 1080p SDK probes.
Its first 720p request then retains current. The actual player reports
`prepared_offer_ended:reason=declined:seek_pending=true`; the app-owned receipt
classifies retained_current and the coordinator ends failed. Preserve
`ios-234-full20-control-{sdk1,context1}.json` and the own-app receipt. Zero
transitions are completed; do not count a callback/launch as a successful
series. The old QA receipt's empty manual_requests list contains completed
observations only and omits this sent intent; record that limitation here.
Backend/guard retire and the private launch configuration is removed.

Prepare fresh lab235 one-request startup preflight. An owned source copy adds
a read-only predicate using the existing healthy-incumbent check, no pending
seek and no retained choice; no production source or guard changes. Its task
requires advancing initial SDK probes, the predicate and five seconds of
stable startup before selecting 720p. It logs the request before awaiting
target observation, so a failed intent remains recorded. The one-request
receipt explicitly cannot replace the fifteen-manual/five-Auto requirement.
Compile first; do not rerun the full campaign to discover startup readiness.

Clarify the decline diagnostic: `selectQuality` itself creates a quality-owned
progress/seek pin before asking for an offer, and `offerPreparedQualityChange`
logs seek_pending only after the await returns. The post-request flag does
not establish that a pre-existing startup seek caused the decline. The fresh
preflight records an explicitly healthy pre-request baseline to distinguish
that uncertainty; it clears or overrides no pending state and is not a
production fix. The lab235 compile catches an overbroad copied-view edit
before any device launch. Restrict it to the appended QA runner, verify
normal PlayerView and PlayerController byte-equivalence after removing the
registration/read-only predicate, then compile successfully. Preserve the
failed compile log and repaired build provenance.

Lab235's repaired compile succeeds and the signed own app installs. The
focused proxy/backend are prepared, but a fresh pre-launch lock-state read
reports passcodeRequired=true; do not launch or assign a transition result.
The unlock request remains pending. Unlike the earlier XCTest automation
timeout, this is a directly observed lock before the CoreDevice launch.
Continue independent software work if the device cannot remain ready.

### 10.280 Parallel follow-up diagnostics and focused lifecycle setup (2026-10-08)

Three additional agents work in independent temporary clones: acquisition
request/reply timing with an independent X11 control counter; native declined
offer attribution; and shipped fullscreen lifecycle controls. These are
implementation/diagnostic tasks, not the final adversarial readiness review.
No unit suites run and no ready merge handoff is sent.

The first invocation of the integrated lifecycle helper ends before server
startup with `no cases match pause`. Its diagnostic kind collided with the
playback lab's manifest-name filter. Preserve
`firefox-67520f7a8-pause-current1.json`; zero playback observations occurred.
Save the kind separately and remove the reserved filter option before invoking
the lab. The normal commit hook also finds the optical attribution helper's
missing functionality-point registration; add its exact path to the existing
playback point. These are tooling setup repairs, not production fixes.

The fresh phone query still reports passcodeRequired=true. Lab235 remains
installed but unlaunched. Its unused backend/proxy/guard retire; no native
transition is claimed. The independent native analysis identifies missing
bounded control-wire fields in earlier receipts: accepted sequences alone
cannot distinguish a Source control route from a prepared transcode offer.
The post-await seek_pending flag still does not establish decline causality.
A fresh projection should preserve request selection/capability and response
preparation/action without credentials or raw session identifiers.

### 10.281 Focused pause evidence and diagnostic setup alignment (2026-10-08)

The repaired `pause-current2` run reaches playback. Its eight-second paused
clock stays at 2.042 seconds; resume preserves the same continuous identities.
The following moving window runs at 1.00284x, maximum callback/display gap
83.78 ms, zero new hitches/stalls/reopens. The overall receipt remains failed:
two held counters occur immediately on resume, and the all-daemon census still
contains FFmpeg children five seconds after End. Preserve the failed receipt.

The first resumed callback compares the pre-pause expected time 4901.52 ms
with 13001.62 ms. Independent source analysis confirms the detector's closure
baseline survives a pause when no callback observes the paused state. Prepare
a minimal lifecycle-boundary fix; preserve lifetime counters and the second
same-media callback fault rather than assuming both are explained. Its focused
regression is written but deferred to the designated final unit lane.

All three pre-End producer identities are gone by the three-second sample.
The later PIDs are new, and the retained log identifies independent background
caption probes during this interval. This is not enough evidence to call the
playback producer retirement a leak. Align both new lifecycle tools with the
existing qualification setup: enable ordinary Auto/display-aware preferences,
wait for eight seconds of owned startup producer quiet, and warm ordinary
engine attestation before playback. Give the fullscreen tool the explicit
binary identity required by census. Do not rewrite the earlier failed verdict.

### 10.282 Acquisition tool integration and runtime calibration (2026-10-08)

Integrate the fullscreen agent's `5863ec0e3` as `45b1aa414` and acquisition
agent's `0d14d0dc9` as `c94444afb`. Resolve overlapping catalog registrations
once per helper. Parent integration hook passes with explicit pinned Rust
1.97.1: catalog 3116, formatting, all-target Clippy and 77 served JS scripts.
No unit tests execute. The diagnostic source archive contains committed
source only and enters the approved isolated lab without `.git` or credentials.

A fresh owned display calibrates synchronous XGetImage against an independent
software counter. Both bounded processes exit zero. Five seconds yield 600
samples, zero unreadable counters, counters 12 through 131, maximum request
gap 8.544481 ms and maximum image-acquisition bracket 0.608172 ms. Every raw
packet SHA256 validates. Preserve `acquisition1-calibration-{capture,control}`
and `acquisition1-calibration-summary.json`. This proves the tool can sample
this control in its software-display scope; it is not Plurx playback,
physical presentation or audio acceptance, and the image instant stays
within its request/reply interval rather than being assigned its midpoint.

A separate fresh fullscreen-current1 diagnostic now runs shipped trusted
fullscreen entry/exit against measured server component 67520f7a8, with owned
startup probes settled before playback. No result is claimed before its
three lifecycle windows and exact process retirement complete.

Fullscreen-current1 completes passed: normal/fullscreen/normal window clocks
0.99755x, 0.99755x and 0.99823x; maximum gaps 57.06, 84.94 and 84.94 ms;
zero hitches/stalls. Same continuous identities remain. The exact End census
has child counts 2, 0, 0, 0 at immediate/one/three/five seconds. This is shipped
fullscreen state/clock scope, without quality switches, subtitles or optical/
audio/physical acceptance. Its guard retires and the calibration display closes.

Integrate the confirmed pause timing fix `a6775ea2b` as `aea0263a7`.
Only temporal frame/rate windows reset on owned pause/play events; thresholds,
nominal/decode history and lifetime counters remain. A distinct resumed
duplicate is still a fault. The meaningful regression is deferred to the final
unit lane; record its exact field in draft #844, bringing that list to 23.
A new server build and runtime on this production source remain necessary.

Integrate process-purpose metadata `667dc074c` as `4aaded294`. Only End
snapshots enrich the raw census using bracketing PID/start-tick checks and
bounded admin registration fields. Exact background caption jobs can be
attributed; unknown processes and all raw children remain visible. No failure
threshold is relaxed and no background job is disabled.

The human now confirms the phone is unlocked and staying awake. A fresh
CoreDevice query independently reports passcodeRequired=false. Prepare a
new lab235 one-request attempt with bounded control-wire projection. Let the
already active short browser acquisition baseline complete before native
playback starts; the two runtimes must not compete on the shared lab node.

### 10.283 Short bracketed playback and native startup preflight (2026-10-08)

The fresh control-off acquisition diagnostic runs 30 seconds of 1080p steady
playback with D3 acquisition disabled, preserving the qualification harness's
100-to-10 Mbps shaping. Its transport/clock receipt passes at 1.001x, TTFF
3175 ms, zero hitches/stalls. Raw capture completes 3600 samples; the first
57 are unreadable within the initial 467 ms. Apply the predeclared fixed
1000 ms warmup from the earlier optical method, preserving those startup
samples and uncertainty. The 3480 post-warmup samples have no unreadable,
skipped or backwards counters; request/reply bracket hold bounds are
57.311086 ms lower and 75.153316 ms upper. Packet checksums validate. Preserve
the bounded analysis and raw receipts. This is a short software-display
window; it cannot replace the failed fifteen-manual capture or full acceptance.
Its daemon/driver/guard and owned display retire before native playback.

Lab235's fresh focused attempt passes. CoreDevice independently confirms
unlocked immediately before launch; only own tv.plurx.cq.qual216 launches.
The app logs the 720p request before awaiting its result and reports
focused_pass with one observed change, about14.76 seconds after intent.
Coordinator records20 SDK probes and no reported failure. The new bounded
wire projection contains22 requests/replies, including actual staging and
prepare offers followed by advancing720p probes. Preserve the app receipt,
SDK/context and launch results; backend/proxy/guard retire and private
configuration clears. This proves a healthy-startup normal-selection method
path, not UI taps, fifteen/manual-five/Auto, capture or physical audio/display.
No inference that startup alone caused the earlier decline is made.

### 10.284 Exact-source rebuild and reusable QA run namespace (2026-10-08)

Committed909e0c7b7 source archive SHA256 is
b85ffc4bc03fa58de0550af88937246d25268f14fa713e476eaefa7896f2beba.
The initial compiler setup uses an incorrect cache subpath, then an unrelated
registry cache and a larger debug/incremental profile. Preserve those failures.
The prior host rustup executable is installed outside default SSH PATH.
Explicitly verify Rust1.97.1, restore the established CARGO_PROFILE_DEV_DEBUG=0
and CARGO_INCREMENTAL=0 recipe, and remove only failed current-build artifacts
newer than the commit plus disposable incremental cache. The cleanup frees
3,973,903,805 file bytes and preserves prior warm dependencies/executable.
The bounded exact-source build passes in2m23s. Restore the owned compile-loop
helper with these explicit settings. No unit tests run and CI is not used
as a compiler. Draft#844 is pushed at909e0c7b7 and remains draft, with23 fields.

The full lab235 launch on909e0c7b7 succeeds while independently unlocked but
issues zero quality requests. The app's existing cq-native-series-235 receipt
folder makes its QA runner return before execution. Its copied live receipt
still contains the earlier focused-pass timestamp, which cannot qualify this
new run. Preserve the QA namespace-block classification and initial SDK
observations; stop the coordinator, retire its exact backend/guard/private
configuration, and terminate only own launched app PID7388. No full native
product verdict is claimed.

An independent Apple agent prepares lab236 source/project copies with a
validated per-run receipt name (default fresh UUID). Existing named namespaces
report setup failure in a fresh receipt rather than silently returning. The
production81 Apple files remain byte-equivalent after removing only the QA
registration/helper and read-only readiness getter. Compile/sign first;
no production behavior, preferences, gates or thresholds change.

Integrate real-caption fixture and shipped subtitle tooling4c16188fe as
f1a71d136. Transfer only its committed tool source to a separate extraction;
the active909 server source is unchanged. Remove only the three completed
older tool extractions; preserve raw receipts/current source/warm target.
The caption recipe verifies450 cues and identical43200 video/84376 audio
packet payloads, integer timestamps and timebases. Preserve its source-packet
proof beside the caption fixture; no subtitle playback is qualified yet.


### 10.285 Native manual series and remaining Auto failure (2026-10-08)

Signed owned lab236 launches into the fresh full20-909e0c7b7-1 namespace
while the phone is unlocked. All15 normal-selection manual requests are
observed after about13–15 seconds, with two fresh advancing target-height
probes required by the helper. The coordinator records346 SDK probes,
zero reported playback failures and17 independently accepted control sessions.
The first Auto stage at100 Mbps remains720p for240 seconds and fails;
zero actual Auto changes are qualified. The app reports native_failure after
the coordinator's failed state; this classification does not establish an
AVPlayer error. Preserve the app receipt, SDK/context and bounded wire timeline.
The exact owned backend retires; its identity-checked guard confirms cleanup.
Investigate Auto selection and delivered evidence offline before repeating
any successful manual requests. Physical display/audio and menu taps remain
unmeasured.

The new909e Firefox pause diagnostic fails with one held-frame fault.
Its End child census is0/0/0/0. Preserve the result and investigate actual
callback registration/delivery against bracketed pixels; do not erase the
fault or weaken thresholds. The prepared focused acquisition coordinator
uses monotonic request/reply brackets and fresh owned display/runtime guards.

Android source f1a71d136 compiles main and unit-test sources and assembles
its signed APK without executing tests. All340 production Android files
match67520f7a8. A fresh owned Android36 ARM64 AVD boots and installs build151;
its Connect screen renders, then the app is stopped. The owned ADB server
uses5041, explicit emulator-5580 and disabled mDNS auto-connect after initial
wireless discovery; no physical-device commands are issued. This is readiness,
not playback qualification. TV lab237 compiles/signs with read-only startup
app/scene/audio-route metadata, preserving production controller equivalence.
The TV is paired, connected, booted and unlocked; display/audio readiness
and historical−66681 causality remain unmeasured. No unit tests run.


### 10.286 Bracketed pause observations and focused device diagnostics (2026-10-08)

A single fresh Firefox pause capture on909e0c7b7 verifies the actual1:1 ROI,
1529 bounded callback records without drops, and all4200 pixel packet hashes.
The post-resume moving window has1022 samples, no unreadable/skipped counters,
12.400525 ms conservative maximum sampling interval and75.129096 ms hold
upper bound. Zero lifecycle hitches/stalls are reported: the earlier one-held
fault does not reproduce, which is not evidence for another fix. The strict
original result remains failed because raw End samples contain FFmpeg children.
Stable process/registry joins classify all four samples as background Live TV
caption probes, not demonstrated lingering VOD writers. Those exact processes
are absent after owned daemon retirement. Preserve raw census, advisory purpose
classification and failed verdict; all display/driver/configuration cleanup
receipts are retained. No physical/audio or full-series acceptance is claimed.

The native236 coordinator's first Auto stage expects1080p independent of
actual display dimensions. Production Auto chooses the smallest display-fitting
candidate;720p can be legitimate on a phone. Actual target dimensions and Auto
predicates were not retained, so this remains a harness hypothesis. Its bounded
wire observer exhausts64 entries before Auto, and app reporting reclassifies
coordinator timeout as native_failure before the coordinator overwrites its
reason. These are evidence/provenance defects, not established decoder faults.
Lab237 adds bounded read-only Auto facts and an Auto-only method diagnostic,
starting720p and calling ordinary selectQuality(nil), with no forced target.
The new observer separately preserves first64/latest128 projected exchanges.
It never claims full acceptance. Install/launch succeeds after a fresh unlocked
preflight; a150-second observation is underway on exact server909e0c7b7.

TV lab237 installs successfully, but foreground launch is refused by tvOS:
System is asleep - foreground app launch forbidden. Preserve sanitized OS
error and zero-probe SDK setup receipt. Its backend/guard retire before the
phone campaign. Ask the human to wake the TV; no settings/audio policy change
is made. The refreshed evidence matrix integrates as7db67e604, with27 rows
and28 hash-bound references, retaining historical source scopes. Unit tests,
final adversarial review, Fable pause and merge handoff remain deferred.


### 10.287 Real captions pass; Auto facts identify a successor binding defect (2026-10-08)

The caption-bearing909e Firefox diagnostic passes all three shipped selector
windows: Off→On→Off, active deterministic cues aligned with the film clock,
clock rates1.00225/1.00229/0.99927, zero reported hitches/stalls and unchanged
attachment identity. End direct-child census is0/0/0/0. Preserve the original
passed receipt and exact daemon/display retirement receipts. This is text-track
state/clock/identity evidence, not quality-plus-subtitle, pixel cue visibility
or physical/audio acceptance.

Phone lab237 finishes its150-second Auto-only diagnostic with145 read-only
fact rows and no app error. Actual portrait target is1125×2436, aspect-fitted
need1125×632.8125; display policy prefers720p. Thus the earlier unconditional
high-stage1080 expectation is invalid for this target. Preserve the failed
full-series receipt rather than changing its verdict. After entering Auto,
fresh transfers report installed_session_current=false and
installed_candidate_current=false. Source inspection identifies a causal
binding order: prepared commit installs its observer before assigning the
successor sessionId, and the later Auto-driven reinstall is skipped for a
manual→Auto transition. The native agent prepares a minimal product fix;
receipt absence is investigated separately. No link authority is fabricated.
The bounded wire observer preserves56 requests/replies in both early/tail
arrays without eviction. Backend/proxy/guard/private metadata retire.

Long-campaign acquisition support integrates as4defd5e09: explicit campaign
capture up to1800 seconds and fresh graceful stop marker; focused120-second
limit remains. Ignored coordinators stream bounded callbacks/clock brackets,
and the verifier requires actual15-manual/five-Auto original evidence plus
unchanged100 ms hold/12.5 ms sampling bounds. No full campaign run is claimed.
An isolated Android UI backend starts on909e and its guarded emulator reaches
only an explicit localhost reverse port. Normal login/fixture/quality actions
are delegated; readiness is not a completed transition. Units remain deferred.


### 10.288 Android selector diagnosis and display-fitting Auto sequence (2026-10-08)

Android normal UI Connect and Sign in succeed against the explicit owned
localhost proxy. Exact fixture search/result selection succeeds, then the
helper's exact Play selector times out: the production detail label contains
two leading spaces. No playback event or720/1080 request is reported. Preserve
first fixture failure and the first offscreen Signout selector failure.
Two bounded Settings swipes expose normal Signout; authentication screen is
observed, then the app stops and its exact XML dump is removed. The proxy
finishes its500-second bound, the exact reverse port is removed and backend/
guard retire. Parent had initially queued instructions to an idle agent rather
than restarting its task; correct dispatch with followup_task before actual
UI execution. The ignored helper now trims ASCII padding for Play/Signout
roles while exact fixture identity and unique-match requirements stay intact.
No unit tests or production Android changes are made.

Plan§8.3 requires twenty alternating completed changes with at least five
actual Auto changes; it does not fix the pair to1080/720. The native viewport's
720 preference is confirmed. Choose720/480 for a later fresh campaign:
start480, fifteen alternating manual requests end720, then five policy-driven
low/high/low/high/low changes yield480/720/480/720/480. Mode entry with an
unchanged height is not counted. Catalog peaks6.16/3.16 Mbps define a3758 kbps
low stage inside the existing upgrade/downgrade bounds; high remains100 Mbps.
First verify a single actual cliff after successor identity and receipt proof
are measured. The failed236 series cannot be extended into a pass. Preserve
all original continuity limits and unresolved physical/audio scope.


### 10.289 Current main, successor binding and receipt bootstrap (2026-10-08)

Merge main079960daebd5a1e23dff2b0e8f8506c1238bc1b0 into the independent
acceptance branch as b234bd090. Preserve Apple version226 and resolve Android
version to153. The merged baseline compiles with pinned Rust1.97.1 in3m16s.
Current Apple lab239 compiles83 production Swift files and36 unit-source files
without running tests; its signed isolated bundle installs successfully.
Android153 app/unit-source compilation and assembly pass in57s; the verified
APK installs only in the guarded owned emulator. Current-source runtime
qualification is still pending. Isolated portable Chrome155.0.8059.39 extracts
from the verified official package and reports that version; no host install
or personal browser profile is used.

Phone lab238 on71d7f2ba4 completes145 Auto diagnostic fact rows. After Auto
entry,143 rows bind transfer metrics to the current session and142 to the
current candidate, confirming the observer ordering repair. No SDK playback
fault is reported.156 complete200 segment responses carry ETags but no link
receipts. The planned cliff never fires because the diagnostic watched Auto
create, whereas mode entry uses prepared control. Preserve this run as a
binding/receipt diagnostic, not an actual Auto-switch pass. Backend/proxy and
private metadata retire. The fresh diagnostic must observe accepted Auto
control selection and successor receipts before applying its single cliff.

Integrate agent repair831d85eeab as dfb9e2a03. An authenticated same/lower
encoded Auto preparation can register for its own completed-body receipts
without an incumbent nonce. RegistrationOnly is excluded from transition
admission; upgrades still require measured incumbent Link/output cost. Exact
candidate/source identity and accepted/staged route, cancellation and expiry
fences remain. Original/remux retain existing measured/trial registration.
Two meaningful regressions are authored and compile, but are not executed:
chunk_06.rs::auto_receipt_bootstrap_requires_own_eof_and_cannot_admit_upgrade
and ::a05_prepared_http_observation_is_optional_auth_not_capability_authority.
The agent's pinned all-target check and normal catalog/fmt/Clippy/JS hook pass.
The parent archives the exact integrated commit for the warm Linux build;
no .git directory or credentials are transferred. Units remain deferred to
the batch merge session. No final review, qualification or handoff is claimed.


### 10.290 Receipts measured; Auto retention remains open (2026-10-08)

Freeze60c0f0f00197b36c03c1ba342970776ccf16831b for the phone diagnostic.
Its pinned Linux build passes in2m13s; archive SHA256 is
2a96713159ff29896cd546015cea65734f26bb162a3d0cefb1d867c009f05128
and binary SHA256 is
e7204b619ef88db8b2c07ec58a21da26e9ea4e10fa6dd9e9f04d5710a3c7b12f.
Draft844 is pushed/verified at that head with26 regression fields.

The first fresh239 setup attempt fails before phone launch because current
main's deviceRunCommand requires a canonical CoreDevice process reply,
whereas the old238 helper only prepared deferred arguments. Preserve that
setup failure. The agent verifies an empty owned-app process census,
reconciles the exact nonce-matching unresolved lease and retires its backend.
The next fresh239 attempt uses the direct private CoreDevice bridge and
verifies owned PID7436. The app completes150 seconds normally, error none,
with145 policy facts.131 facts attest completed valid link evidence, current
installed session/candidate/origin and receipt/ETag. This directly measures
the receipt bootstrap repair. The cliff applies after accepted Auto control,
a fresh advancing720 successor and an eligible completed successor receipt.
All SDK heights remain720, switch_count0, auto_preparing false. Final runway
47.66s and link3.896Mbps do not establish a720→480 transition. Investigate
actual policy inputs; do not force an unsafe cliff or relabel a pass.

The SDK harness reports failed solely because the deliberate restore adapter
omits production restoration. Owned PID absence is verified. Full projected
context is incomplete because the old outer helper writes it only after a
successful await; preserve the durable SDK/app/progress receipts and that
gap. The shaper's captured_at field is generated locally, not supplied by
the phone, so its event ordering uses one host clock. No physical/audio
continuity or full twenty-switch qualification is claimed.

Integrate checked tool repair3cbf860d4e as c7f9055f0: explicit
--restore-policy isolated-lab with a separate QA bundle skips only production
restoration, after verified owned process cleanup. Production restoration
remains the default; exact PID/executable, lease, snapshot, proxy-close and
signal reconciliation remain. Two meaningful regressions are authored,
with the existing default-restoration regression included in the batch;
none execute here. Node syntax and normal pinned hook pass. Integrate
matrixf09bbd751 as612661b25:37 artifact references match; subtitle909 scoped
pass and native238 diagnostic are distinguished from prerequisites.
TV239 current83-source signed app installs successfully, but awake playback
is unmeasured. Android153 normal Play/quality retry awaits the next source
build and lab slot. No remote source/binary overwrite occurs during phone
playback. No final adversarial, Fable release or merge handoff is claimed.


### 10.291 Qualified costs, retention diagnosis and current phone alignment (2026-10-08)

Freeze0d989755ed3d748b12ba87de1f30c7e6c19cb645. The exact pinned Linux
build passes in2m13s; archive SHA256 is
2b082c21263381bce94f0bd55e34f9a0cd3f6451fafa9ff22b8228c271f425d6
and binary SHA256 is
05bb6d2168a27c40ed65443c7346f8950ebfe3a88509df793904f6f36ec37211.
Draft844 remains pushed and draft, with29 named regression fields. No units
execute here; the batched merge coordinator owns final execution.

The isolated full-output-cost2 campaign produces actual bound normalized
480p and720p whole-title outputs. Both have900 observed entries, ENDLIST,
1800-second duration and complete_full_mux_rfc8216_v1 measurement. Their
peaks are2,443,984 and4,562,440bps. Source SHA256 remains
d7074838fddd09bbfde0fb1585793148955ea44684da847d49677a0e42c7c28d.
Production measurement validates member hashes; no separate rehash of every
retained byte is claimed. Fresh native decision and installed catalogs agree:
480p subsequently disappears through the normal300-second idle retirement,
while720p remains. Cost queries do not renew retention. This is not evidence
for a stale-catalog repair. The owned backend and guard retire and original
output preparation/cache/display-aware settings restore with readback.

QA240's cost2 and warm1 attempts preserve real metadata-ready successor
failures;6888ms and7184ms are remaining budgets, not elapsed seek latency.
QA241 adds a bounded readonly diagnostic journal to copied lab sources. All
83 production source files are inverse-byte-equivalent to the frozen branch;
app and36 unit-source files compile and signing verifies. Its actual focused
fixed-high-bandwidth run completes cleanly: initial and commit seeks for
manual and Auto entry all succeed (724/102/936/101ms), with127 valid installed
completed-link observations. Current720p measured peak matches. Owned PID
retirement and isolated-lab cleanup pass. No cliff, downgrade, physical
audio/display continuity or full twenty-switch qualification is claimed.
Earlier readiness failures remain unexplained, not erased.

Android153 has byte-equivalent current sources and compile-only evidence.
Two normal-UI followups reach actual720p first frames in3190ms and3036ms.
Both quality helpers stop before any tap or quality request because their
expected player semantic root is absent. Preserve these failures. A bounded
text-free actual player-structure diagnostic is prepared; no production
state fix is justified yet. Owned app/backend/reverse/private metadata retire.

The fresh full-output-pinned3 campaign uses normal cached viewer sessions to
retain each qualified output and verifies actual cached bytes before the next
job. Its480p output completes, but the first holder media response does not
match the retained-manifest SHA/length. It stops before720p or a phone run;
cleanup completes. Diagnose actual resource selection and response semantics
before retrying. No retention, admission, proof or overlap threshold changes.
Private digital-audio package preparation stops before download because host
APT sources fail official-domain validation; independently signed official
repository preparation continues separately without host changes.
No final adversarial review, Fable release, qualification receipt or ready
merge handoff is claimed.


### 10.292 Cache non-reuse isolated; diagnostic and capture repairs integrated (2026-10-08)

Instrumented pinned4 reproduces cache non-reuse on0d989755e. The retained
seg00000 member matches its manifest before and after HTTP delivery:
535,225 bytes, unchanged inode/link count and SHA. The actual HTTP200 body
is536,131 different bytes, no Range requested, with no retained ETag UUID
and a newly active owned FFmpeg. This establishes non-reuse, not corruption;
it does not identify the refusing comparison. Normal APIs do not expose the
private origin, full binding and logical production fields. No720 job or
phone campaign is admitted. Exact guard1476595, daemon1477212 and encoder
1481766 retire; original settings restore with readback, runtime/private
control retire. Raw backend log is never transferred and is removed after
retaining its hash. Seven structured receipt files are copied with verified
hashes; handoff SHA is
a9d756ebe3f727e9edc2f75bff83ee0479496d0e38bc592dc14bf2deab13e3e2.

Integrate ecd3c1c773 as52eb48500: bounded debug equality facts under the
dedicated plurxd::retained_reuse target cover early candidate/audio refusals
and private artifact matching. No paths, raw arguments, tokens or identities
are logged; differing argument positions are capped at32. All authority
predicates remain unchanged. Own pinned1.97.1 check passes before editing,
then final check and normal catalog/fmt/all-target Clippy/served-JS hook pass.
No log-mirroring tests are added or units executed. One new exact-source
compiled diagnostic reproduction is required before a behavioral fix.

Integrate43dc5db19 asb352a70be: an optional calibrated alternate video ROI
is sampled in the same synchronous XGetImage and clock bracket. One valid
counter or agreeing valid counters resolve; conflicting valid counters fail
the whole capture, while neither valid remains unknown. Single-ROI default
and timing/integrity limits remain. Four meaningful regressions are authored
and named in draft844; none execute here. Normal pinned hook passes. Actual
fullscreen geometry calibration and state-plus-switch campaign remain open.
No VOD mute control is invented for qualification; observed browser-native
controls must be measured before any trusted mute claim.

QA242 compiles/signs/installs the separate bundle216, with83 production
files inverse-byte-equivalent to0d and36 unit-source files compile-only.
Its ignored harness uses absolute probe counts and bounded full-series facts.
No run occurs. A generic-name preinstall check failed but the shell continued
to install; canonical reconciliation proves PID6767 belongs another QA bundle
and bundle216 had no running process. The other bundle remains untouched.
The helper now stops dependent actions on failed exact-scope checks.
Superseded owned build artifacts reclaim726,982,656 allocated bytes.

AndroidUI4 fails before UI because its metadata wait was only five seconds.
The corrected monotonic setup wait permits UI5 on the unchanged0d daemon:
actual720 first frame in3295ms, followed by a six-node native hierarchy
without expected player controls. No quality tap or switch occurs. Foreground
owner is unresolved because package identity was not retained; future bounded
diagnostics now preserve package/resource/foreground owner and own-process
crash classifications without raw text/logs. UI5 finishes101.240 seconds;
normal Signout, app stop, reverse/proxy/private cleanup and daemon1490074
retirement are verified. Both attempts remain scoped and preserved.

Private Pulse17 packages and modules pass signed official Ubuntu metadata,
package hash, version and dependency checks, without host changes or daemon
runtime. Owned download temporaries reclaim18,558,810 bytes. A60-second
nonperiodic stereo48k audio reference is materialized: copied H264 payloads
and rational timestamps match1,442 original packets; AAC decodes2,880,000
samples/channel, with600 unique reference windows. Captured-window thresholds
and physical speakers remain unvalidated. Short nonzero-origin stream-copy
and18-second VFR inputs are also measured; preparation does not qualify
production normalization, family compatibility, joins or full20 acceptance.
No final adversarial, Fable release, qualification or merge handoff is claimed.


### 10.293 Exact cache refusal and canonical incoming audio repair (2026-10-08)

Combined11d5289f27b20effff7391fdb23c852d386fc802 builds on pinned Rust1.97.1
in2m14s; archive SHA256
cd50e39e395c00edb780ca2c6ff9f3f4d7d754d0893e2cbbeaba279be20c0bc4,
binary SHA256
1326dc6aa7482b794a2bd68b004efc4164ba8464e77ff833d35c5bcdd9222422.
A single480p diagnostic verifies running executable/source identity before
its one preparation job. Job succeeds, failed attempts0/yields0, exact cost
match1. Both seed and holder have request_audio_present/valid false and
recipe_audio_present/valid true, with context/binding/logical present and
all20 request/context/binding comparisons true. Refusal precedes the private
artifact matcher at request.audio_delivery.as_ref(). The holder again serves
newly encoded bytes. This isolates the first refusing condition; it does not
prove later private comparisons will pass after repair. Four filtered events
are preserved; handoff SHA256 is
890c004da04c780b6337707f0ecd6fc7dce47e50da474078a56e3a085228d203.
The run promptly retires after143 seconds: guard1505306, daemon1505325 and
encoder1509627 absent, runtime/private control removed, settings restored
with readback, raw log removed after hash. No720 job or phone run occurs.

HTTP create deliberately publishes final audio delivery only for Copy.
Encoded requests retain the typed audio claim until the actual producer route
is resolved. This absence is not caused by synthetic capability fields. The
constructed probe and actual Apple caps are not byte-equivalent; the original
body is not preserved and no such claim is made. The independent incoming
LogicalOutput records the actual producer resolution before rendition sharing.
Integrate checked repaircd3a22f69 as27d398daa: obtain candidate audio from that
private incoming logical output, rebind exact file/kind/track/offset/claim and
EncodedVod route; ordinary absent delivery requires a valid typed claim and
canonical source/claim resolution with exact byte identity. Explicit invalid
or mismatched delivery still refuses. Existing Copy path, canonical recipe
checks and full artifact/logical/source/origin/expiry gates remain.

The meaningful regression is retained.rs::
encoded_candidate_reuses_completed_output_with_resolved_claim_audio. It
exercises completed registry/member/ETag reuse for an ordinary encoded request
and refusals for changed claim/offset, mismatched or invalid explicit delivery,
claimless absence and wrong privately resolved audio. It does not claim real
encoded-media qualification. Pinned check and normal hook pass; units remain
unexecuted. Runtime proof must follow the exact integrated new build.

Integrate calibrated capturea84e02e6a as the parent tool commit: optional
independent normal/fullscreen maps sample42 cells at four interior reference
rows in the same XGetImage/bracket. Floor mapping, finite positive bounds,
minimum two-pixel cells and no aliases preserve504-byte streams and strict
ambiguity/integrity rules. Three authored regressions remain unrun. Static
resolution catches class-qualified Python trailers; correct the unpublished
parent commit to bare methods before push. No capture qualification is claimed.

AndroidUI6 confirms actual720 first frame in2844ms, then six nodes owned by
com.android.systemui with immersive_cling resources and unique OK control.
Plurx MainActivity is resumed; own PID6181 alive, no current fatal/ANR markers.
Historical exit reasons are USER REQUESTED, not a current crash diagnosis.
No overlay/quality tap occurs. Normal Signout and exact cleanup pass within
92.788 seconds; daemon1510915 retires. The authorized acknowledgment followup
UI7 fails before input on malformed UI XML, actions empty; no login occurs.
It cleans app/reverse/proxy/private metadata and daemon1523188 within61.339
seconds. Preserve both results. A bounded same-view XML reacquisition is being
prepared; no blind quality retries, production UI patch or switch claim.
All37 regression references resolve statically; no units run here. Final
adversarial review, external Fable release and ready merge handoff remain open.


### 10.294 Cached bytes pass; retained viewer must not drive an encoder (2026-10-08)

Fixed44f1cde489961328bd3d2b08ad5af902a4d31912 passes normal pinned hook and
Linux build in2m12s. Archive SHA256
02d5ac127bbebdd460847cc75f560dcbc72616e9338b6789868fbfcbcc8348f9;
binary SHA256
a668b386d2719dfa4f84d6654d1b9f5c2860537a94642462c8affb730164b548.
The next paired campaign stops after480p: HTTP535,672 bytes exactly match
the retained member, its UUID/digest ETag and unchanged file before/after.
Every private matching/logical/source/audio/binding comparison is true,
including identical81-argument production recipes. This directly confirms
the canonical incoming-audio repair. It is a partial pass only: a new owned
FFmpeg1540802 starts, so the strict no-new-encoder guard stops before720p
or phone launch. Physical argument role was not recorded and is not asserted.

Source inspection independently isolates a producing-reader defect. The
factory installs verified retained output but creates an ordinary producing
reader; rendition.kick can therefore feed driver Produce even while HTTP
bypasses that rendition and serves the artifact. Exact retained repair copies
existing bytes and never requires a new producer. Retained removal detaches
the reader/rendition; it needs no later role promotion. Integrate checked
3e9428129 ase820e7354: Session::attachment_reader preserves authority-only
controlled children and also marks verified retained attachments. Ordinary
readers, owner/control/lease/source/repair and admission fences remain.
The meaningful regression retained.rs::
cached_attachment_serves_retained_bytes_without_driver_demand uses completed
fenced artifact acquisition on a fresh empty rendition, actual session reader
factory and retained member/ETag; cached frontier and accidental WaitPool
requests create no driver demands, ordinary missing reads still produce,
and detach retires demands. Unit sources compile and normal pinned hook
passes; no units execute. Runtime no-encoder and720p coexistence remain to
be verified on the next exact build.

The partial campaign retires within144 seconds: guard1536198, daemon1536214
and encoder1540802 absent, runtime/private metadata removed and settings
readback restored. Scoped evidence is preserved in the parent. QA24283
production Swift sources remain byte-equivalent to44f and reuse its signed
installed app; no unnecessary rebuild occurs.

AndroidUI8 reaches a720 first frame in3064ms but makes no acknowledgment
or quality tap: the helper counts four references to one immersive window
as four windows. Full visible-window record parsing is corrected offline,
with distinct full records still rejected. Normal Signout and exact cleanup
pass in99.103 seconds; parent1546061/daemon1546077 and their exact runtime
are independently absent. UI9 is the justified same-source followup, not
a claimed pass. The XML parser retains a first malformed snapshot and permits
only one same-view reacquisition with unchanged foreground token, no input
or arbitrary trimming. Earlier startup cleanup is hardened in ignored guards:
exact child/runtime ownership is persisted before startServer returns, so
failed metadata setup cannot leave private runtime/config behind.
All38 regression references resolve statically; units, final adversarial,
Fable release and ready merge handoff remain deferred.


### 10.295 Retained output avoids redundant preparation; Android route diagnosis (2026-10-08)

Exact2314ccb45 passes the480p retained-member check:535,828 HTTP bytes,
SHA256 b4265d14 prefix, matching UUID/digest ETag and unchanged retained
file. No FFmpeg exists at EOF or one second later. The subsequent cached-job
census fails, stopping before720p or phone launch. Its exact unexpected job
identity was not projected before the assertion; do not infer its kind from
that missing evidence. Guard1567440 and daemon1567461 retire within144
seconds, settings restore and runtime/private metadata are removed.

Independent source inspection finds an unconditional preparation handoff after
attachment. Integrate7cd4760db as51c0df4a6: take one actual post-attachment
HLS snapshot and skip preparation only when its private response owner owns
verified retained output. Cold/no-artifact responses still enqueue, even if
public candidate hints say complete_cache. Audio and retained response facts
come from that same snapshot. The regression
cached_output_attachment_skips_preparation_but_cold_candidate_enqueues uses
an actual completed artifact, attached response graph and bounded worker
channel. Pinned check and normal child hook pass; units remain unexecuted.
The paired runtime helper now projects job facts before its assertion.

AndroidUI11 selects the observed1080 row and receives prepared successor
responses, but retains the incumbent720 after12,326 milliseconds. Family
response seq4 contains only480 and720;1080 therefore exercises prepared
replacement, not a continuous switch. Successor playlist/init/segments return
HTTP200. The only presented transition is initial seq23, before the tap; it
cannot count as target presentation. Available receipts do not distinguish
readiness, rendezvous or player error at abandonment. Diagnose bounded stage
facts before another attempt; do not extend the12-second overlap limit.
The earlier continuous-only matcher was mis-scoped for this family. Android
cleanup finishes within132.231 seconds; exact parent1582934/daemon1582954,
runtime, reverse, proxy and private control are absent. Preserve the parallel
non-atomic progress JSON read failure; the ignored helper now publishes via
atomic rename and stops on the actual terminal SDK outcome.

QA242 remains installed;83 production Swift files are byte-equivalent to
2314. Recheck equivalence before reusing it with the Rust-only repair. Fresh
480/720 coexistence and cost/identity proof must precede phone launch. All39
regression references resolve statically; final units belong to the batched
merge session. Final adversarial review, external Fable review and ready
handoff remain open.


### 10.296 Current paired reuse passes; phone Auto-entry seek fails (2026-10-08)

Frozen1659a185d3d96fd2dbf250e44ab77b8adbc19766 builds on pinned Rust1.97.1
in2m13s. Archive SHA256
edff5ff4e3bda4c2c4c9f149ef78b7f64d9a7d834ff476ce16e58edfd043f8b1;
binary SHA256
71e4be7867e305a574367f43cb35582524889a540db8d51464f6cb2ebd51116d.
Both480 and720 cached media responses match their retained member bytes and
UUID/digest ETag, with no encoder or unexpected job. The720 preparation job
runs within30 seconds while a legitimate480 viewer holds its completed
output. Normal60-second media touches keep both current without retention
changes. Actual480 average/peak are2,159,861/2,433,424 bits per second;
720 are4,160,964/4,570,064. Historical peaks must not substitute for current
artifact costs. Eleven safe paired receipts pass independent hash checks.

QA242 passes canonical owned-bundle idle and exact daemon/source/binary
preflight, then launches asPID7505. All83 production Swift files match the
frozen source. Manual480-to720 alignment succeeds: initial40.784-second
target in2808 milliseconds, commit52.578-second target in107 milliseconds.
The old driver expected previous artifact peaks and correctly refuses the
cliff. Preserve that setup failure. Independently, ordinary Auto-entry720
prepared replacement fails metadataReady alignment:70.841-second target,
origin0, nativeReady1; after4097 milliseconds item time remains0 and loaded
range is54–57.961 seconds. Outcome is absent, cancellation false, current
pipeline/owner match; readiness/overlap7128 milliseconds is remaining budget,
not elapsed. No accepted Auto successor, cliff or twenty-switch pass exists.
The actual control request includes position70844 and seek_target70841;
a stale incumbent position is not supported. Prepare origin/start/playlist
and segment-index projections were not retained and remain unmeasured.
The proposed corrected retry is stopped until seek/media-request RCA exists.

Owned phone/proxy/forward/control cleanup passes. Warm guard1594515 and
daemon1594531 are independently absent; runtime/private control and raw
backend log removed, bounded projections retained. Original lab settings
restore by readback: preparation off/cache50/display-aware Auto false. The
paired cache pass and native failure retain separate scopes.

Integrate Android diagnostic43b99297 at this safe boundary. Finite failure
reason/phase/player-state/track/rendezvous/seek/runway/warm-frame/error-code
facts are captured before release; reporting is guarded and free-text decoder
messages excluded. Existing12-second overlap and20-second readiness remain.
The surface-ready query is read-only; exposure/invalidation mutations are
separate. JBR21 Kotlin and unit-source compilation pass, normal pinned hook
passes; units remain unexecuted. Signed APK154 is prepared offline with an
explicit ignored version override, not installed yet. Future480/720 continuous
and outside-family1080 prepared checks are separate and bind actual family,
recipes, source and current control revision. All41 regression references
must resolve before push; final adversarial/Fable/ready handoff remain open.

### 10.297 · Android continuous settlement and acquisition failures remain separate

Frozen server3201f925c has one measured Android1080-to720 continuous switch,
not a whole-series receipt. UI13 stops on the observed connection screen before
login or playback. Fresh `am start -W` and just-in-time view inspection locate
the actual manual-connection action. UI14 then reaches an initial1080 frame,
but480 is outside its observed720/1080 continuous family; no quality tap occurs.
UI15 selects the actual720 row and settles in13.623 seconds. Its new presented
transaction67eb4df9-dd95-42e3-ad70-91d592267b0e has revision2, matching latest
revision2, target720 and accepted frame tick912. The initial frame and revision1
are excluded. This is SDK/UI/protocol evidence, not physical pixels or audio.
All27 safe receipt files independently match their SHA256 and length manifest.
Owned daemon, proxy, reverse, private control and runtime close; the app stops.
Signout was not observed after four known navigation actions and is not claimed.

The short Firefox geometry preflight on that server fails. Both trusted
fullscreen transitions and actual native Mute work; the requested native
Unmute menu does not match and the exact failed menu labels were not retained.
Among1963 optical samples,25 are unknown, none conflict, and11 acquisition
intervals exceed the unchanged12.5-millisecond bound; maximum20.582797ms.
Twenty-one unknowns are startup samples. Four occur during fullscreen exit:
only one original sixteen-pixel band has a valid counter, insufficient for the
required four spaced rows. Retain every sample and these failed verdicts.
Processing/request/XGetImage timings are measured; scheduler causality is not.
Exact owned daemon/display processes and sockets close. The old WebDriver
profile path was not recorded, so its absence remains unmeasured.

The integrated optical search translates the existing four spaced rows across
bounded intermediate vertical positions in one synchronous XGetImage. It never
accepts one band or four consecutive pixels as the four-row pattern. All valid
windows and fixed ROIs must agree; conflicts fail and no valid window remains
unknown. Seven regression references are authored and statically resolved,
not executed. The normal hook passes. Next preflight adds a fixed one-second
settled baseline before acquisition, finite actual chrome-menu observations,
and explicit owned profile provenance; captured transition samples remain.

Android automatic accepted-presentation journaling and read-only network/frame
probes are integrated. Auto records only the actual accepted current revision
and candidate. A body observation requires upstream EOF, immutable media
authorization and the current owner; transfer close is not EOF. Its duration
starts after response headers, before reading the body. Unknown status, cache,
pacing, timing and decoder counters remain unknown. Absolute counters are
attachment-owned and guarded reporting uses the existing cadence without
changing playback policy or deadlines. APK156 source compilation and its
normal pinned hook pass, and the signed APK assembles with SHA256
`de71f37a5d0244c2a3f88ca21dc08884acc02564f8ade20177f95e37033637ef`.
It has not been installed or run. The two probe regressions and two Auto-journal
regressions remain unexecuted. Source equivalence must be rebound to the next
frozen parent before runtime.

QA243 is installed in the owned phone bundle, with all83 production Swift
inputs matching the parent at installation. No QA243 playback is claimed.
Read-only seekable ranges, duration, seek-call/completion generations and
hashed prepared wire/segment observations are ready for the next focused
alignment attempt. The first-preparation durable seal repair is still local:
a static audit catches SQL placeholder first-appearance ordering before push.
Both backend parameter lists and the shared SQL are being corrected together,
with predicates unchanged. The storage agent owns the sole compiler slot;
no unit execution, final adversarial review, Fable release or ready merge
handoff has occurred.

The correction is now committed and integrated as0d7307123. Actual Hiqlite
all-target source check passes58.97 seconds, Hiqlite Clippy passes97 seconds,
and the normal one-job pinned hook passes109-second workspace Clippy,
catalog3166, formatting and77 served JavaScript syntax checks. The actual
replicated SQL validator regression is authored but not run. Owner-local
hashed capture events follow successful durable sealing while holding the
actual owner; caller-ready events follow an independent durable readiness
check. Their local sequence/monotonic brackets supply diagnostic ordering,
not publication authority or native presentation proof. Both recipe objects
are validated before diagnostic serialization. The next parent hook and
exact-source Linux build precede runtime admission.

### 10.298 · Frozen first-prepared runtime admission

Draft844 is pushed atf32594248d44a8f9a6ba9f1aad52b6d33909f1c9 with57
statically resolved regression fields. The parent normal one-job hook passes
3m46-second workspace Clippy, catalog3166, formatting and77 JavaScript syntax
checks. No units execute. Exact committed-source Linux build passes3m15s on
verified Rust1.97.1. Archive SHA256 is
`5ab09193fe400eaff2390e19dd5a7648de5489ed02dc3a5367c3bb21daaffd58`;
binary SHA256 is
`b1666e5c2919936e0d9d0203d4844f010881a1a51c1c6be35728883cdf9e0657`.
All83 QA243 production Swift inputs and345 APK156 Android inputs plus three
reader assets match this frozen source. APK156 upgrades only the owned idle
emulator installation in7.329 seconds; exact installed bytes and version are
read back. No playback follows from these build/install facts.

A fresh paired warm begins once inretained-reuse-f32594248-prepared1,
guard1679044/daemon1679058, absolute deadline1791509095623 and60-second
cleanup reserve starting1791509035623. It retains ordinary60-second media
touches with120-second maximum gap and never resets the deadline. Both
artifacts must independently prove current cost, immutable member bytes,
ETag, no encoder and no unexpected preparation job before phone admission.
The first480 job is running; no warm or native pass is claimed at this entry.

The executable QA243 proof callback joins streamed prepared media to the
current authoritative retained member table and owner-local first-seal /
caller-ready events. Private RemoteStartRequest canonical hashes are compared
only between owner and caller for the same prepared identity. They are a
different domain from the catalog encoder recipe digest; do not equate them.
The member table separately proves current source, audio, catalog recipe,
actual resolved candidate, artifact and output identity. Unknown or missing
bindings refuse the experimental cliff; no new production authority is added.
Cross-host wall clocks do not prove seal ordering. The server-local event
sequence and successful seal/caller checks provide that ordering, before the
acknowledgement and activation sites. The actual current playback target is
recorded; historical70.841 is never substituted into the control request.

Browser short-preflight helpers are rebound offline to this same source and
binary. They retain the fixed one-second settled baseline before acquisition,
four spaced rows, all captured transition samples and unchanged sampling
bounds. They remain inactive while native owns the backend lane. Android's
full-series driver also remains inactive; an offline timing fix samples the
hold start once so its mandatory30-second post-acceptance hold is not rejected
by a second clock read. Its2100-second budget and required2400-second fixture
are unchanged; that longer fixture has not been generated. Final adversarial
review, external Fable pause and merge-coordinator handoff remain pending.

### 10.299 · QA243 failure narrows the remaining first-prepared miss

Both current480/720 warm artifacts strictly pass: actual first members are
536457 and1059880 bytes, with exact retained ETag/body digest, no new encoder
or unexpected output job. Actual480 average/peak are2159845/2441628;
7204160937/4561088. Current5Mb/s lies within
4394930.4≤link<5929414.4 bits per second. Preserve these current costs separately
from1659; historical constants are not evidence. QA243 launches after fresh
canonical unlocked/connected/DDI/version243/idle checks, as ownedPID7552.

The focused run fails ordinary Auto-entry metadataReady. It performs no cliff
or full series. Manual720 succeeds in the same run, with40.486-second alignment
in2563ms and later52.548-second alignment in25ms. Failed Auto seeks70.528 with
origin0, duration1800, seekable0–1800, loaded54–57.961 and item time0. Generation3
issues the actual70528/1000 CMTime with zero tolerances; the bounded wait ends
after4096ms. Current prepared item/pipeline identities remain valid and native
error is unreported. Completionfalse arrives16ms after abandonment with the
item no longer prepared, so that completion is not the initiating cause.

Actual Auto manifest isHTTP200 VOD, sequence0,900 two-second entries,1800-second
sum, ENDLIST and no EXT-X-START offset. Observed Auto segments0/27/28/29 reach
HTTP200 and upstream EOF with non-retained ETags; segment35 is not observed.
Segment27 request-to-headers takes3813.337ms on the same proxy clock and
request-to-EOF3839.857ms; these intervals are separate from phone-clock seek
measurements. Do not subtract cross-host clocks or assert sole causality.
Incumbent503/410 responses follow failure/end and are not assigned as cause.
Media random-access/PTS details and native access/error logs remain unmeasured.

The four owner-local debug events establish FIRST capture then complete caller
readiness for manual720 and failed Auto, local sequences0→1 and2→3. Per identity,
private canonical recipe hashes agree and current owner checks pass. Both
choices honestly seal None, with no artifact/output hash. Thus no actual
prepared cached-body pass exists. One initial native480 encoder/new preparation
job is observed independently of the strict ordinary warm holders; later encoder
count is zero, while that historical new job remains in the raw census. The
cliff proof remains false; no resource row is ignored or reclassified as a pass.

The final comparison group matches candidate, recipe, geometry, grade, route,
file, audio offset, actual audio delivery, engine/executable/source/playlist and
all81 producer arguments. LogicalOutput differs only in audio_claim and
owner_node_id. Restored catalog context currently has ownerNone, whereas normal
creation records the eligible owner. This is a source-supported repair seam;
the separate claim difference still requires exact observed capability evidence.
No equality or ownership predicate is relaxed. All12 safe failure files are
independently verified against manifestSHA256
`ae1b7857c9eb83d58ef093920df3295a3de51700e7f940ace08bd70d54c5a563`.
The app has118 facts, proxy115 and SDK38 probes; their different scopes remain.
Owned phone/proxy/forward/control cleanup passes and the shared warm backend is
untouched. The ignored coordinator originally serializes a failed receipt but
exits0; future helper exits nonzero on failure while preserving this original
receipt/hash. No retry, unit execution or final review occurs at this entry.

The audio difference is now explained by authoritative durable data: the warm
claim has one AAC stereo48k sink and decoderAAC; actual native initial/manual/
Auto requests have five stereo sinks and decodersAAC/AC3/ALAC/EAC3/MP3. Strict
claim rejection is correct. Actual normalized candidate_catalog.caps is retained
and its audio decoder/sink snapshot exactly matches the request claim. Export
SHA256 `e9c4a02717abb098e435e77a34cb55d6cf674174fe129ed6eb553a5df6d2ed27`
preserves all13 normalized fields; the original wire capability document was
not retained and is not reconstructed. The next seed uses this observed
normalized authority, without guessed HDMI/hardware values or relaxed equality.
The third job is an unbound ordinary480 preparation: normalized geometry false,
no candidate ID/digest and the actual native audio claim. It is distinct from
the bound720 recipe. Its physical FFmpeg PID-to-job/session mapping was not
retained and remains unknown. Any next resource receipt must retain the whole
raw census and define its preparation baseline explicitly; this failed run
is not promoted by later attribution.


### 10.300 · Browser geometry integrity passes; lifecycle and sampling still fail

Focused geometryf325a1 preserves every captured sample and the unchanged
thresholds. All1947 samples across three raw streams independently decode with
zero unknown/conflicting counters. The fixed pre-acquisition baseline is
1000.998ms and bounded spaced search is active. Actual native Mute succeeds;
Unmute fails before a fifth phase. The failed menu still reports the prior
fullscreen/unmuted state while the observed content video is normal/muted.
Popup closure after the first command was not measured, so stale-target
causality remains unproven. Future helpers require observed closure and a
fresh trusted context/popup event before inspecting the actual target; labels
or IDs are never guessed.

There are18 sampling-upper-gap violations; maximum51.35314ms exceeds12.5ms.
That largest bracket contains previousXGet2.787ms, elapsed after-reply
processing39.193ms, next wait7.848ms and nextXGet1.525ms. Processing median is
4.549ms/p955.921ms. Elapsed processing can include descheduling; CPU or
compositor causality is not established. Add advisory own-process CPU
endpoints beside existing monotonic brackets, reporting unknown when
unavailable. These never replace wall bounds, subtract waits or turn a sampling
failure into a pass. One authored regression exercises capture and the actual
frame-clock analyzer to preserve the failed wall verdict with zero/unknown CPU
metadata; it remains unexecuted.

All22 original optical evidence files pass independent SHA/length verification
against manifest5661bff3f05fb0d910ce2fb4b81e32c6ec22070ca1e969d769e07be19485e00b.
Exact daemon1699539, coordinator1699504, guard1699503, display1699499 and
Firefox1702552 are absent. Profile/runtime/config/authority and helper scratch
are removed. The exact staleX525 socket is removed only after no kernel
listener and matching owner/type; no global preferences or foreign files change.
Overall verdict remains failed, with no runtime retry or full twenty claim.

### 10.301 · Bind fresh restored ownership from ordinary eligible-source authority

Integrate source repair153ee1fd1 from properly committed0adbb3a89. Local and
remote preparation callers supply private current source authority. Only the
serialized genuinely new, unattached FirstPreparation obtains the ordinary
eligible local catalog. Exact candidate/recipe/geometry/grade/source binding,
decoder compatibility, complete nonpartial dispatch support and agreement with
the reserved owner are required before injecting that owner into restored
context. No artifact supplies ownership. Missing authority preserves normal
nonretained preparation; recovery, attached retries and sealed choices never
refresh or reinterpret absence. Audio and shared-unbound predicates remain.
The source-restore regression includes owner/source/candidate/dispatch refusals.

Pinned Hiqlite all-target source check passes134seconds. Clippy finds an enum
size issue from carrying AppState by value; private Arc storage corrects it.
Final Hiqlite all-target Clippy/source compilation passes186seconds. The first
bounded normal hook reaches its original600-second limit and its owned group
is verified gone; a separate serialized hook attempt succeeds in68.582seconds,
including59.74-second workspace Clippy/catalog3166/formatting/77JS checks.
No successful source check or unit suite is rerun, and no units execute.

Next warm uses exact observed normalized native capabilities. An explicitly
named ordinary unbound480 setup job is prepared before phone admission,
separately from the two qualified candidate artifacts. It must match the
observed current source/claim/legacy role and be terminal; no legacy cached
playback is inferred. Existing awaited manual720 facts can establish a
prospective durable resource baseline before Auto within four seconds of the
unchanged five-second HTTP timeout. The full raw census stays visible; live
FFmpeg or unclassified/new jobs refuse admission. Later target proof requires
actual Some seal/current owner/body/ETag/EOF and zero new jobs after that exact
baseline. No retrospective subtraction, initial cache claim, production
selection change or native readiness/overlap/budget extension is allowed.
These next helpers are preparation only; no retry or promotion occurs here.


### 10.302 Current-main integration and longer source closure

Integrate main1088d7529401297bddced74bfa11c166457468d8 before the next
qualification freeze. Conflict resolution retains both prepared-owner binding
and selected-output-codec helpers, Android version155 and Apple version226.
The parent includes the eligible-owner repair and advisory process CPU timing;
wall sampling limits remain unchanged. Current main changes client capability
inputs, so APK156/QA243 equality and the f325 normalized native caps packet are
historical evidence. New client builds and current capability proof are needed.

The isolated2400-second source materialization completes in294.028seconds.
The approved-node fixture is1246989788bytes, SHA256
27c6987176016755e89371c962ebbe862953dda66f63e4333d3db489e90efe8c.
All57600video and112501audio packets have complete strictly increasing
per-track PTS/DTS, retained payload/sequence hashes and decoded clock prefix.
AAC priming PTS-1024 is recorded. Worker and transferred helper are gone;
free storage6001704960bytes exceeds the4GiB reserve. This is source preparation,
not playback acceptance. No unit tests, full series or promotion occurs.


The first current-main hook reports three test-source candidate initializers
missing main's new planned_codec field and exits1 in298.027seconds. All three
receive planned_codec:None, preserving their original unspecified codec
behavior. This is source compilation feedback; no unit test executes. Its
failed log/lease remain unchanged, and the retry uses separate owned records.


The current-main integration lands as ee0655789 after the separate normal
hook succeeds in363.166seconds (workspace all-target Clippy5m52s, catalog3398,
formatting and86served scripts). No units execute. Main's new planned_codec
field controls VideoToolbox execution; prepared owner binding therefore also
requires exact codec equality. The existing restored-source refusal fixture
adds a codec mismatch with otherwise unchanged candidate identity/digest.


### 10.303 Takeover, main integration and Auto after a viewer choice (2026-10-10)

A new session took over from the 10.302 handoff. Its lab differs: the
operator Mac is reachable only through a Linux VM, so Mac-native runs (owned
emulator, physical Apple devices, Safari) are not driven from here. Android
runs move to physical devices over wireless debugging from lab3. Apple builds
and simulators move to the macOS CI runner.

**Main integration.** Merged `main` `c96142ac5` (136 commits) into the branch
as `55db341a7`. Conflicts were in `create.rs` `StartInfo` (the single
post-attachment `response_facts` snapshot is kept, plus main's
`processed_dv_profile`), in `web-control.test.js` (both sides appended
independent tests, so both are kept) and in the client versions: Android
versionCode **160** (main took 159), Apple stays at 227. On lab3, the pinned
1.97.1 toolchain passes workspace all-target `cargo check` and
`make precommit-check` (catalog 3432 files, fmt, Clippy `-D warnings`, served
scripts). Both release and capability-probe APKs build and the unit-test
sources compile. No tests ran.

**Root cause: Android Auto never decided again after a viewer quality
choice.** `Controller.directedChange` keeps the viewer's last directed
change, and nothing ever clears the reference. `DirectedChange.isSettled`
records when the change is over. Six sites nevertheless tested
`directedChange != null` as "a change is in flight": the display-aware Auto
tick gate, decode-pressure observation, stall-link recovery, both negative
link-sample paths and the original-boundary re-plan. After the first
quality choice on a title, including choosing Auto itself, the tick gate
reported `change_pending` for the rest of the title. Auto made no decision,
answered no link cliff and answered no decode pressure. UI30 (10.302) shows
exactly this sequence: `manual`, then `change_pending` once Auto was entered,
then no change while an applied cliff waited 60 s.

The fix is `991289a62`. The six sites ask `directedChangeOutstanding()`,
which is `isSettled == false`. A reopen in flight is still held by its own
pending seek, and a prepared successor by `preparedPlayer`, exactly as
before. Regression:
`AutoDecisionGateTest::onlyAnUnsettledDirectedChangeHoldsAuto`.

**Physical Android TV verification.** Hardware: Google TV Streamer, API 34.
The capability-probe build of `991289a62` is a separate package, so the
viewer's installed app was not touched. It played the 1800-second clock
fixture from an owned lab daemon on lab3 behind the shaping device proxy,
with display-aware Auto enabled. The sequence was manual 720p, then Auto:

| Device time | Gate / event |
|---|---|
| 14:54:17 | `auto gate manual` (720p chosen; committed `via=continuous quality=720`) |
| 14:55:58 | `auto gate change_pending` (Auto chosen) |
| 14:56:05 | `quality_switch via=continuous quality=Auto` |
| 14:56:08 | `auto gate open` |

The second sequence was manual 480p, then Auto. The gate went to `manual`,
then `change_pending` at 15:06:33, then committed `quality=Auto`, then
`open` at 15:06:43. Auto then prepared and presented its own candidate
(`change_pending` at 15:07:03, `continuous_auto_presented` at 15:07:10,
`open` at 15:07:13). Before the fix, every one of these stayed at
`change_pending`.

This is a scoped hardware pass of the gate root cause only. It is not
the 20-transition series. One lab-induced failure is preserved: restarting
the shaping proxy refused connections for about three seconds, and the
player ended with `ERROR_CODE_IO_NETWORK_CONNECTION_FAILED`. That is an
expected terminal network failure, not a switch failure, and a proxy
restart is not a valid way to change a shaping stage mid-run.

On the unshaped link, Auto twice stepped 720p→480p about 35 s after start
with no link cliff. Neither a link sample nor a decode cause was reported, so
the remaining downgrade path is producer pressure. Software x264 on a loaded
shared host is plausible, but it was not measured, and it is recorded here
as unexplained.

**A9 optical failure is an instrument outage, not a held picture.** The A9
geometry preflight (zero quality changes) failed on an upper hold of
125.6 ms. Its only wide sampling gap (packet 2591, 74.4 ms) has 3.7 ms of
processing CPU and 69.9 ms wall time between processing completion and the
next request, with 0.22 ms CPU. The acquisition process was off-CPU, so the
cause is not the A8 `search_video` cost. Every lower hold bound is at most
59.3 ms. The other four gaps are 12.7–13.9 ms: X server acquisition spikes
of 4–5 ms plus about 4 ms of in-loop processing exceed the 12.5 ms budget
by design.

**Acceptance scope, pending Paul's ruling.** §8.3 measures *switch-induced*
gaps. 10.228 found every switch boundary optically clean, and every
whole-window failure since (10.244, A8, A9) lies in steady playback away
from any switch. This session treats those as lab display/capture
limitations rather than switch failures. It does not relax any limit. It
also recommends that #844's repairs land on `main` through the normal
review, fast-lane and merge sequence, with the per-platform campaigns
continuing against `main` afterwards. Both points await Paul's ruling.

### 10.304 Rulings, review, fast lane and landing through #979 (2026-10-10)

**Rulings.** Paul ruled that the repairs land on `main` now, with one fast
lane on the final code and no external Fable pause. The per-platform
campaigns continue against `main` as separate work. The §8.3 scope reading
(switch-induced gaps) stands as recommended in 10.303.

**Adversarial review.** A three-way review (server, Android, Apple/web) ran
on the frozen tree. The server major: `LogicalOutput` equality compared the
dispatching `owner_node_id`, so a sealed reused output could never be
reacquired after a restart, reap or takeover. Fixed in `abdb46374`; durable
identity now excludes only the dispatch owner. The Android majors were fixed
in `0e7a7e010`. Auto keys on the quality actually executing, the directed
change exists from the tap, commits and fallbacks honour only an outstanding
change, and the read-only probe log is debug-only. In the Apple major
(`20db2824d`), the shared receiver plans its switch point before inspecting
it, and the local handoff keeps the post-swap reserve for its first-frame
proof. In the web major (`1c213e17e`), a stuck verification worker fails its
own jobs and is replaced. Minor items are in #978. All 19 corrective client
commits carry `tests/client-fixes.toml` anchors (`4a6388f4b`).

**Campaigns on the frozen tree.** Chrome on `7fc2d9c15` failed Auto change 4
on two hitches at the 10 Mb/s stage while compile jobs loaded the same lab
host. The quiet rerun on `4a6388f4b` passed: 15 manual and 5 actual Auto
changes, with zero hitches, stalls or drops and an 83 ms maximum gap. The
Firefox campaign on the same tree is still running.

**Fast lane.** The first preflight on `7f0136789` found three gaps:
- An unlisted census comparison: `commitPreparedSuccessor` settles the
  manual-quality pin's seek only while no newer seek replaced it. It is
  listed with `retainManualQualityFailure`'s reason, because it reads the
  same record.
- Stale Apple build claims (222 against `project.yml` 227).
- Two web test files that no lane ran.

The next preflight reached the rolling-producer ownership ledger. Ten shapes
added by the server repairs now have reviewed counts. Two of them are
pattern false positives.

Running the two web tests then showed that `aea0263a7`'s per-element
lifecycle registry broke the web-policy metadata harness, which extracts
`armHitchDetector` alone. The harness now supplies that module state, as it
already supplies the detector's constants.

That node-script failure left a phase error in #844's journal. The receipt
adapter refuses to replay any later attempt on that PR until a bespoke
recovery accounts for the partial node log. #844 was closed without
deleting any evidence. The same branch landed as #979, so every unit runs
once on the final code.

### 10.305 Auto link cost, the held failing rung, and Android TV acceptance (2026-10-10)

**Firefox on the frozen tree.** The Firefox 20-change campaign on
`4a6388f4b` failed one limit: quality-cycle video-gap p95 166.28 ms
against 100 ms. 13 of 15 manual gaps were 83.8–84.1 ms (two frame
intervals). The outliers were changes 1 (116.5 ms) and 3 (166.3 ms), both
early 720p→1080p requests. Each gap lay about three seconds after the
request, while the successor was being encoded on the same host as the
browser, not at the switch. The run had no stalls, hitches or backward
steps, and 6 and 3 dropped frames on those two changes. Host load averaged
4.9 on 16 cores. The co-location cause is a hypothesis: the next Firefox
run against `main` samples per-process CPU at preparation start to confirm
or refute it. No limit is relaxed.

**Android TV series on `main` `a86517f43`.** The capability-probe build ran
on a Google TV Streamer against an owned lab behind a shaping proxy at
60 / 3 Mb/s stages. 15 of 15 manual continuous switches passed. Auto then
held 720p at 3 Mb/s for five minutes and rebuffered every few seconds. A
debug-only diagnostic logged on every tick:
`link=3026945 cost=17799734 severe=true pressure=true
eligible=480:9799734,720:17799734`.

**Root cause 1: the cost was the publication ceiling.** A continuous family
rendition declared only `continuous_peak_bps`: 3× the encoder target plus a
two-object burst over the shortest segment. That is a per-object ceiling
enforced on publication, about 4× the rate a rung needs. Web and Android
bound it as the rung's Auto cost (10.158, 10.160). Downgrades therefore
found no fitting rung below about 10 Mb/s. Upgrades needed 32 Mb/s for 720p
and 61 Mb/s for 1080p.

**Root cause 2: recovery held the failing rung.** Under link pressure every
client's recovery admitted only a lower rung whose cost fitted the link.
When none did, it returned nothing, and Auto kept the rung the link had
just proved it could not carry.

**Root cause 3: the qualification moved with the costs.** The browser
qualification derived its low link stage from the bound costs, inside the
window where a 1080p→720p step fits them. That is why the Chrome campaigns
passed with a 4× cost error.

**Fixes (#985).**
- The family a client reads declares `sustained_bps`: the video VBV cap
  (`vbv_maxrate_bps`, now shared by the encode arguments, the catalog's
  advertised encode peak and the Auto rate profile) and the soundtrack's
  configured rate. The durable family descriptor is unchanged; its bytes are
  re-bound exactly and parsed by older nodes during a rolling deploy.
- Web and Android cost a rung by video plus audio `sustained_bps`, and fall
  back to the ceiling when the server omits it.
- Recovery takes the cheapest costed lower rung when none fits the link,
  provided it costs less than the current rung. An uncosted rung is never
  chosen for a link cause.
- The qualification runs at fixed 100 / 10 / 25 Mb/s links and requires the
  declared rates. 25 Mb/s carries 1080p with the 1.8× margin only when 1080p
  is costed by the rate it needs.

**Hardware then exposed two more Android defects.**
- *Auto re-requested the rung already playing.* After Auto stepped to 480p,
  every control exchange put Auto's rung back on 720p. The server's
  effective selection names the continuous session's starting rung, not the
  presented member. Auto re-requested 480p about every fifteen seconds. For a
  family member, Auto now takes the rung whose frame the attachment observes
  on screen, then the last reported presentation.
- *Auto never climbed back.* The Android and Apple upgrade picker returned
  nothing when no affordable rung covers the display. A 480p/720p family on a
  1080p display therefore never climbed back from 480p, even at 60 Mb/s. It
  now takes the largest affordable rung, as the web selector does.

**Android TV acceptance on the branch.** The capability-probe build of the
branch, plus the debug-only diagnostic, ran against a fresh lab:
- 15 of 15 manual continuous switches passed.
- Auto went from 480p to 720p at 60 Mb/s.
- Five applied cliffs passed: down to 480p in 18, 18 and 20 s at 3 Mb/s, and
  up to 720p in 124 and 120 s at 60 Mb/s. The upgrade wait is the post-cliff
  evidence window.
- No buffering surfaced after startup, and no presentation repeated.

**Preserved, not explained.** One earlier attempt ran while another
session's Rust build loaded the lab host to about 12. A manual 720p change
took the prepared-successor path instead of the continuous one. The server
resurrected a session from its durable route and replaced it 1.5 s later.
The successor then failed with a player error (2004), and the change was
retained. The client log for that window had rotated away. The run directory
and server log are kept, and the case stays open.


### 10.306 Browser campaigns after #994, and Firefox on a shared lab host (2026-10-11)

#994 merged as `38799f3d7`. Both browsers ran the fixed-link qualification
(100 Mb/s, then 10 / 25 / 10 / 25 Mb/s stages) on the lab host. `4f18b67c9`
is an earlier head of the #994 branch with the same Auto changes; `a1b94d607`
is its final head, after two merges of `main`.

**Chrome on `4f18b67c9`: PASS.** All 15 manual changes passed, with maximum
and p95 video gaps of 50.1 ms. The 5 Auto changes alternated 1080p and 720p
in one session. The run log records TTFF 2.8 s, clock 1.000x, and no hitches
or stalls.

**Firefox on `4f18b67c9`, browser and daemon sharing CPUs: FAILED one
limit.** Change 0 (720p, requested 0.2 s into playback) had a 166.9 ms gap.
With one outlier in 15 changes, that gap is the p95. The other 14 changes
were 83.8–84.1 ms. The gap fell at film 4.04→4.21 s, during startup, before
the switch landed at 6.25 s. Auto did not run.

**Firefox on `a1b94d607`, browser on CPUs 0-3,8,9: FAILED.** This aimed at the
10.224 topology. The daemon and its FFmpeg were pinned to 4-7,10-15 by a
0.2-second walk of the harness process tree. Five changes exceeded 100 ms:

| Change | Gap | Film at gap | Frames presented | Target presented at |
|---|---|---|---|---|
| 2 | 100.6 ms | 77.33→77.42 s | +2 | 92.1 s |
| 5 | 116.8 ms | 216.71→216.83 s | +3 | 278.1 s |
| 6 | 132.9 ms | 281.25→281.04 s (backward) | +1 | 340.1 s |
| 11 | 100.1 ms | 597.17→597.25 s | +2 | 650.1 s |
| 12 | 450.3 ms | 693.96→694.42 s | +11 | 712.1 s |

**What the outliers share, and what they do not.**
- No outlier in any run is at a switch boundary. Each falls between the
  request and the target's first frame, while the successor is prepared.
- In all except change 6, `presentedFrames` advanced by the number of frame
  intervals the gap spans. Firefox reports those frames as submitted for
  composition; the `requestVideoFrameCallback` deliveries between them are
  missing. Firefox also counted 1–6 dropped frames on these changes, so not
  every frame need have reached the screen.
- Change 6 is different. Its callback's media time stepped back 0.21 s, with
  one frame presented. That matches the backward-callback class seen in
  headless Firefox before (10.167); it is not explained.
- The harness measures expected-display spacing between delivered callbacks
  (10.197); that is unchanged. No run captured pixels.

**The host was not quiet.** Around change 12, `mpstat` shows the browser CPUs
64–98 % busy, about 40 points of it niced work. `pidstat` shows the Firefox
content process waiting for a CPU in two of the six samples (19 % and 26 %),
and 4–6 % in the rest. Several FFmpeg processes ran on the browser CPUs at
up to 449 % CPU. At least four `plurxd` daemons were running under the same
user, so other sessions' labs shared the host. The receipts do not record
which PIDs belonged to this run, so those FFmpeg processes cannot be
attributed, and pinning cannot be shown to have held throughout.

**Conclusion.** Neither Firefox run achieved the qualifying topology. The
gaps coincide with heavy CPU load on the browser's CPUs; that is consistent
with contention, but not proven as the cause. The earlier qualifying pass
(10.228) ran other code (`a28c6560c`) on disjoint CPUs. No limit is relaxed,
and Firefox stays unqualified for #994. A qualifying run needs a host where
nothing else runs on the browser's CPUs, or the browser on a separate
machine (the production topology), and it should record the run's own PIDs.
Decision for Paul: reserve such a host or window, or accept Chrome and
Android TV as the evidence for this change.

Evidence: `docs/evidence/continuous-browser-2026-10-11/campaign-extract.json`
holds every manual change of the three runs, the hashes of the full receipts,
and the `mpstat` and `pidstat` window around Firefox change 12.

### 10.307 · October 12 postmerge hardware acceptance (2026-10-12)

**Scope and ownership.** Resume from the operator's October 12 handoff.
Implementation and repairs #994, #1020, #1024 and #1029 are merged; #978 is
closed. There is no remaining implementation branch to revive. Preserve the
Chrome and Android TV passes. Live chat, worker and process inventories found
no other general continuous-quality owner. Independent HDR owners confirmed
their separate scope; their Safari tab and unknown native processes were not
interrupted. All work uses an independent clone.

**Exact source.** The clone and source-only lab extraction contain
`1f02b7938a2f3924de6a3969483e38ffe3e8bd6f`. The handed-off scripts referenced
deleted binaries, so the lab copied the deployed server executable read-only
into its own directory. The image revision and executable version both match
that source. Its SHA-256 is
`a32d4ceeb0e8a07e06bd699d4095ecd2c923389323060e3cf4426beb0a31969b`.
No production service changed; neither `.git` nor credentials travelled with
source. Client versions remain Android 165 and Apple 231. These campaigns do
not require a new production client release.

**Firefox: PASS.** Run the committed
`scripts/continuous-quality-qualification` against that executable, with
Firefox and its children on CPUs 0–3,8,9 and the daemon/encoders on
4–7,10–15. An external 3,000-second supervisor records each owned process's
PID, parent, start ticks and affinity, plus shared process CPU ticks and load.
It changes affinity only for descendants of its own campaign, after checking
birth identity.

- All 15 manual changes passed; video-gap p95 and maximum were 84.04 ms.
- All 5 actual Auto changes presented 1080/720/1080/720/1080 at fixed
  100/10/25/10/25 Mb/s.
- TTFF was 1,801 ms; observed clock rate was 1.000×, with zero hitches and
  stalls. Session and player identities remained unchanged.
- End census had 1 exiting producer immediately, then 0 at 1/3/5 seconds.
  The final process-birth audit found none of the 75 owned processes alive.
- No sampled owned encoder overlapped the browser CPU set. Maximum one-minute
  host load was 3.785 on 16 logical CPUs. Two production daemons remained;
  their peak sampled CPU use was 88.3% of one core. No foreign encoder or Rust
  compiler appeared in the recorded census.

This resolves the missing callback campaign in §10.306 without waiving a
limit. It does not identify the cause of the earlier failures or supply an
optical capture. The report retains `browser_video_partial` evidence scope.
Raw result SHA-256:
`f532bce2b3fd06f3e42e0a8c79471b6ef6e814e18ca4e634b6f9a763bb0c6c40`.

**Wireless Android phone: PASS.** The operator explicitly authorized the
existing physical ADB server on port 5037, and clarified that Android is
wireless. A paired Pixel 11 Pro XL was awake, unlocked and stopped on an
existing production error screen. That app and its data were preserved.
Compile only `:app:assembleCapabilityProbe` from the exact source, then install
its separate `tv.plurx.app.capabilityprobe` package. No unit suite runs.
APK SHA-256:
`ef4e598b57f7811cb742d16e76139ce3ca85c5f461ffcc69d4dd64f096053d07`.

Use ordinary UI to connect to the isolated lab, log into its fabricated
account, select initial 720p and play the deterministic MPEG4/AAC clock
fixture. Android 17 requires local-network permission even for manual server
entry; only the diagnostic package receives that permission. Production
permissions and pairing remain unchanged.

The bounded actor keeps all credentials on the lab node. Before each UI
request it records the current accepted hardware probe and arms the next
numbered target. Acceptance requires a fresh `via=continuous` outcome,
advancing frame/film counters, the requested actual frame height and a newer
intent revision in the same family/session. Auto requires an unsuperseded,
current accepted transaction and unique transaction identity. Errors, stalls,
new 100 ms frame gaps, nonprogressing frames or owner changes abort the run;
neither selected UI labels nor retained/fallback outcomes count as delivery.

- All 15 manual 720↔480 changes passed. Request-to-delivery time ranged from
  12,054 to 14,056 ms; it is preparation latency, not a display gap.
- Following a fresh automatic 720p presentation, all 5 applied cliffs passed:
  480/720/480/720/480 at 3/60/3/60/3 Mb/s. This repeats the native fixed-link
  protocol in §10.305; the browser's 100/10/25 protocol remains separate.
- One continuous session and family remained active. The family declares
  video rates 3,000,000 b/s at 480p and 6,000,000 b/s at 720p, plus shared AAC
  at 160,000 b/s. The 3 Mb/s cliff therefore exercises the cheapest-lower-rung
  recovery rule when no declared cost fits the link.
- Observe 32,534 hardware frames: maximum gap 98 ms, zero gaps at or above
  100 ms, zero nonprogressing frames and zero stalls.
- Actor and external supervisor exited 0 without timeout. Birth-checked
  cleanup found none of the 67 owned processes alive. Remove the temporary
  diagnostic app and read back production Android 165. No pairing or global
  ADB setting changes were made.

Hardware journal SHA-256:
`ea9138786ea1bdbc3e45e653f5c5c943a580978b9e71b1466b1a4f8edd18ef92`.
Disposable actor source SHA-256:
`e726a9962bb5bc383077011fefb73dd957b6b8bffb30cdce220bc6256bf0021f`.
Hardware callbacks and client stall observations do not replace independent
optical or audible-output measurements. After cleanup the wireless ADB list
and mDNS advertisements were empty; no reconnect, restart or re-pairing was
attempted, and the completed pass is retained.

**Remaining hardware and installs.** Separate current-source CQ Lab iOS and
tvOS build-231 apps compile. Both paired iPhones and the tablet with the
larger display report passcode required. The unlocked smaller tablet has an
existing production Plurx process. The TV has existing production and older
CQ Lab build-216 processes, which the HDR owner confirmed were not theirs.
Leave these processes intact pending an unlock or explicit idle/cleanup
reply. The independent HDR Safari owner released its lane before the campaign in
§10.308. HDR phases do not count as a continuous-quality series.
Physical iPhone/TV and Safari campaigns, unreachable client installs, and the
broader independent-output/source/pressure limits remain open.

**Infrastructure and policy.** #995 remains open on October 12. Preserve the
handoff's reports of compiler OOMs, checkout/auth hangs, the offline Apple
runner, cold-build timeout and moving-main preflight ruling; they have not
been silently waived or claimed repaired here. This continuation runs no
unit suites and makes no new implementation merge. Any new reviewed change
goes to the operator's designated batched-merge chat for final qualification.


### 10.308 Safari LAN HTTP qualification and verifier diagnosis — October 12

**Status: failed acceptance; diagnosis in progress.** After the independent
HDR worker released Safari, use a separate owned native Safari window against
an isolated Linux daemon from the same `1f02b7938` deployment. Native controls
perform every playback, quality and close action. The adapter only installs
measurement observers and reads the lab page. The committed `runOneCase` and
`mixedCase` scoring limits remain unchanged.

One adapter-only preparation attempt started no media. Two subsequent attempts
timed out at the 30-second first-frame deadline. Preserve both failures: the
first had one decoded 1080p frame while paused; the second had no advancing
frame. Each actor retired every owned process (46, 48 and 45 respectively).
A read-only observer then confirmed valid 0–2-second video/audio buffers and
paused transport. A native Play click after preparation started the fixture.

That run presented all 15 requested 1080p/720p manual changes in the same
session and player, but **failed**: transition video-gap p95 and maximum were
2,000 ms, with 53 wait events, 10 stalls and 52 hitches. Auto was not run because
the manual series failed. The long 116,566 ms handoff field includes the
operator's delay opening a hidden quality menu; it is not a measured 116-second
backend switch latency. Supply stalls also occurred independently at successive
two-second media boundaries. No limit was relaxed and no partial pass was
promoted. End retired the producers and all 55 owned processes exited.
Raw receipt SHA-256:
`971d90e540fa8d965b96a48b67179baa63b55617604bc91507cad60e1233dc36`.

A separate deterministic 4 MiB timing diagnostic found that Safari LAN HTTP
has no secure-context WebCrypto: the shipped attachment worker took 2,289 and
2,329 ms to compute the correct SHA-256. A secure localhost control took 9 and
2 ms with the same digest. Allocation, synchronous-batch and unrolled JavaScript
experiments were insufficient; preserve their results rather than ship them.
A fixed 2 MiB WebAssembly compression candidate, with the full JavaScript
fallback retained, took 493 and 487 ms over LAN HTTP and returned the same
standard digest. This is timing evidence, not playback acceptance. A focused
three-manual-change diagnostic explicitly overrides that one verifier asset
to check the suspected supply bottleneck before any production edit.

The iPhone still reports passcode required. Existing production and unclaimed
older CQ Lab TV processes remain untouched. All Android connections are wireless;
no USB connection, ADB restart or pairing changes are required. Firefox and
Android passes in §10.307 are retained; no unit suite was rerun.


**Candidate binding correction and steady evidence.** The first intended
verifier-override diagnostics still served the original script: the app's
versioned asset URL carried a query string that the adapter's exact-path match
missed. Reject those attempts as candidate evidence. The corrected adapter
matches the parsed pathname, counts actual override requests and refuses to
measure unless the served-byte SHA matches the bound candidate. Preserve all
original-code failures and the no-media supervisor path failure separately.

With the candidate actually served, a 40-second steady 1080p diagnostic passed:
TTFF 2,618 ms, clock rate 1.002×, maximum presentation/callback gap 57 ms, zero
wait events, stalls, hitches or dropped frames, and 59.9 seconds of runway at
End. It started without the extra native Play action required by the slow
verifier attempts. Real worker observations show 2 MiB video sample-fact jobs
around 219–244 ms and full verification around 489 ms. All 45 owned processes
retired without timeout. Raw receipt SHA-256:
`cdff880b63183eecf777b4ba150daf21828c49da13efb170b53034ec92a8a4b6`.
This diagnostic proves the suspected verification bottleneck, not the complete
15-manual/5-Auto acceptance series. That series remains due on an exact built
candidate, without the diagnostic asset override.

**Source repair under qualification.** Keep native WebCrypto as the first
choice. On LAN HTTP, use a fixed 2 MiB WebAssembly compression instance when
available, with at most 1 MiB per synchronous batch; retain the complete
JavaScript SHA implementation when compilation is unavailable. Hash output,
attachment cancellation, worker retirement, byte limits and reservation proofs
are unchanged. There is no feature gate or manual switch for this internal
compute repair.

The embedded module is built from [`scripts/continuous-sha256.c`](../../scripts/continuous-sha256.c).
Run `scripts/generate-continuous-sha` to check it, or add `--write` to regenerate.
The recorded compiler is Apple clang 21.0.0, with the pinned Rust 1.97.1
`rust-lld`; the generator also accepts `--clang` and `--wasm-ld`. Compiler
upgrades can change module bytes and require normal review. The module imports
nothing and its memory cannot grow beyond 2 MiB. Generated object/module files
live only in a temporary directory and are removed by the generator.

New regressions cover large concurrent hashes across padding/batch boundaries,
continued SHA availability when WebAssembly is denied, and attachment-worker
hashing without native WebCrypto. They are added but not executed before final
adversarial review and the designated merge chat's fast lane.


### 10.309 Exact Safari verifier build, retained failures and focused Auto pass — October 12

The source repair in §10.308 is committed as `26c172d6b341ef6f9e464f5d7dd6775fb17bd34e`.
A source-only archive compiled on the lab with Rust 1.97.1, locked offline dependencies,
two compiler jobs, incremental compilation disabled and the dev profile's debug
symbols disabled. Debug assertions remain enabled. The daemon reports
`cq-safari-lan-g26c172d6b`; binary SHA-256 is
`2d1b297cfeb7fd5eb995b16611ff93f2df47dfad5fdfe95fea32f36d032e490b`.
The actual versioned production asset matches committed SHA-256
`3cc293162e46465d502ff0faf24c394999140a1d2645d89275bc734be4ec1866`.
These campaigns serve compiled assets without the diagnostic override.

**Startup receipt.** Safari reached playable 1080p media but remained paused;
the first exact-build attempt failed before switching. All 50 owned processes
retired. The private measurement adapter now requests an ordinary native Play
click only when media is ready and paused. This changes neither product source
nor scoring limits.

**First complete manual receipt: failed timing.** All 15 manual changes ran
with zero hitches, stalls or dropped frames; maximum/p95 callback gap was 69 ms.
One switch measured 119,332 ms against the unchanged 90,000 ms limit, including
the operator's delayed response to the native action request. Preserve the
overall failure rather than subtract that delay after the fact. Auto did not run.
All 69 owned processes retired. Raw receipt SHA-256:
`d703ccc48315b16daa388282e342eec955d687d684e17173c0d6d8b599b7b2c4`.

**Journaled 15-manual receipt: failed frame bound.** Native action request and
completion times are now recorded. Every switch met the timing limit (maximum
85,442 ms), with zero hitches, stalls or dropped frames. One 135 ms callback
interval failed the 100 ms p95 bound. Its presented-frame count advanced by
three, but that does not prove intermediate physical presentation; the failure
stands. Auto did not run. All 66 owned processes retired. Raw receipt SHA-256:
`eae4d6ad0701778ccd290bea116eba0393abde7e9bd321bb006bbb27b90057f9`.

**Focused three-manual/five-Auto receipt: passed.** Three alternating manual
changes passed with maximum/p95 gap 61 ms. All five actual Auto presentations
then alternated 1080p/720p/1080p/720p/1080p in one attachment at the fixed
100/10/25/10/25 Mb/s links. Auto gaps were 68, 60, 61, 58 and 72 ms; mixed p95
was 72 ms. TTFF was 12,125 ms including native startup interaction, clock rate
1.004×, with zero hitches, stalls or drops. All 56 owned processes retired.
Raw receipt SHA-256:
`4856be96884f33383092c2f9ee12a146710aa67a9327cc36ac614e5cbc59d380`.
This is `browser_video_partial` evidence. It does not replace a qualifying
15-manual/five-Auto series or prove independent optical/audio continuity.

**Native readiness.** The paired phone is unlocked and production Apple 231
is installed. A separate signed private frame-observation app, build 231 and
bundle `tv.plurx.cq.frames20261012`, is installed without replacing production
or the earlier QA apps. It has not launched playback. The observer distinguishes
decoded frame media timestamps from callback timing; its scope is
`AVPlayerItemVideoOutput_partial`, not optical or audio evidence. A private
manual-intent harness is being prepared against Apple's documented prepared
handoff contract (§7.3), rather than assuming browser session-ID invariance.
Installed idle apps do not reserve hardware; only active use does.

No unit suite has been run during this continuation. Final adversarial review,
the requested external review checkpoint and the merge coordinator's affected
fast lane remain ahead.


### 10.310 Lab restart and remaining native qualification — October 12

The next isolated native startup failed before any playback: its committed-source
staging directory was absent. Inspection also found the exact verifier binary and
the earlier remote Firefox, Android and Safari raw-report directories absent. The
lab node reported eight minutes of uptime at 22:32 UTC, consistent with a recent
reboot clearing temporary storage; the specific deletion mechanism is not proved.
Local compact summaries and the ledger's previously recorded hashes remain. Those
hashes are historical identifiers, not a claim that the missing raw files can now
be inspected. Do not fabricate replacements or turn failures into passes.

Restore committed source only and rebuild the same `26c172d6b` candidate with the
pinned toolchain and profile recorded in §10.309 before running another campaign.
The first failed startup's process-birth census has no residual owned process.
Neither an older production binary nor a diagnostic asset override substitutes
for this build. The final Safari 15-manual/five-Auto series remains due.

The private Apple actor exercises the actual public manual-selection action and
joins prepared offers, committed acknowledgements, accepted successor control
responses and advancing decoded target frames. It follows the documented native
prepared-handoff contract (§7.3), permitting predecessor/successor sessions while
retaining logical viewer and file ownership. Its evidence remains partial:
`AVPlayerItemVideoOutput` is not independent optical/audio observation or proof
of physical quality-menu taps. The separate phone app is installed; a separate
TV app is being compiled. Production and older QA apps are preserved. Idle
installed apps reserve no hardware; only an active run claims a device.


### 10.311 Restored verifier and native first-switch diagnosis — October 12

The restored source-only `26c172d6b` build reproduces the exact daemon SHA-256
recorded in §10.309. The lab runner must explicitly bind its fixture probe;
a startup without that binding failed before creating media. A separate native
UI deadline failure also preceded playback. Both remain failures, not playback
qualification.

A subsequent complete 15-manual Safari series had maximum/p95 callback gap
64 ms, zero hitches, stalls, drops or waits, and one player/session. It nevertheless
failed the unchanged 90-second action limit twice: operator response contributed
to measured ready times of 93,433 and 101,511 ms. Auto therefore did not run.
Raw synthetic receipt SHA-256:
`78bf45298432275189a428211d29dbf6233277f7f504d5ef5d6a1f952e909991`.
A sanitized local summary and the empty residual-process census are retained.
A dedicated operator is running the complete series again. Its first attempt
selected a background fixture link instead of the exact quality-menu row;
that operator failure was preserved and all 77 owned processes retired. The
replacement matches the complete native quality-menu row and verifies that the
player remains present after each selection. Neither change relaxes a scorer.

**Phone diagnosis.** The latest bounded first-720p diagnostic completed its
seek to 5,110 ms, then reached buffer-ready but failed the frame-duration
checkpoint. The actual cadence inspector observed playlist HTTP 200, init HTTP
200 and fragment HTTP 503 before returning unverified. The asset exposed no
video tracks; the ready item exposed a video track whose minimum frame duration
was invalid. This observation establishes an unavailable fragment response,
not its server-side cause. No 720p landing or manual/Auto acceptance is claimed.
The earlier metadata-ready failure remains a separate unresolved observation.

The DEBUG launch path also read an item ID of `2147483647` from its defaults
argument domain while the explicit launch argument and synthetic backend item
were `2213361592683154835`. The proposed correction reads explicit decimal
integer arguments directly and refuses malformed explicit values rather than
falling back to saved defaults. This changes diagnostic launch intake only.

**TV diagnosis.** The newer targeted TV diagnostic failed at metadata-ready,
before its cadence inspector ran. It does not establish an HTTP cause. The
previous TV frame-duration failure and the phone's actual inspector response
remain distinct receipts. Both unique QA apps exited, their isolated backend
processes retired, and production and older QA apps were preserved. Neither
idle device is reserved.

The proposed public cadence correction retries only HTTP 503 on the same URL
and Range, with a 100 ms delay and the original absolute preparation deadline.
Refused response bodies cannot supply sample evidence; every attempt cancels
its actual transfer task on exit. Authorization failures remain terminal. The
parser, sample proof and admission limits are unchanged. Source integration and
regressions are prepared; affected compilation and a fresh bounded first-switch
reproduction are still required before any native acceptance claim.

The six new Apple regression cases remain unexecuted under the agreed workflow:
final adversarial review first, the external-review checkpoint, then the merge
coordinator's affected fast lane, with only failed tests repeated. No unit suite
has been run during this implementation continuation.

**Dedicated full Safari receipt: passed.** On the restored exact `26c172d6b`
verifier, all 15 manual selections and five actual Auto presentations passed the
unchanged campaign scorer. Manual maximum/p95 gap was 87 ms and maximum readiness
was 69,652 ms. Auto presented 1080p/720p/1080p/720p/1080p at fixed
100/10/25/10/25 Mb/s, with gaps 59/72/107/87/61 ms. The combined 20-change p95 was
87 ms. The 107 ms Auto maximum is retained explicitly: this pass does not mean
every interval was below 100 ms. TTFF was 8,625 ms, clock rate 1.002×, with zero
hitches, stalls or dropped frames. Player, session and family remained stable.
The runner recorded its CPU assignment, without claiming independently sampled
affinity evidence. Four End samples had no children; all 96 owned processes
retired with zero same-birth residuals, and the owned Safari tab was left blank.
Raw synthetic receipt SHA-256:
`7a4b9e966b06c5940ffc94f950b47ba28c8dbc0cc57aa7e905dd0d1b242d04fc`.
A sanitized local receipt preserves per-switch timings, identity and cleanup.
This closes the full Safari campaign in its `browser_video_partial` scope;
independent optical/audio and Safari iOS evidence are not claimed by this run.

**Apple candidate and retained terminal failures.** Current main `290346685`
was integrated as `d909f4f2e`; public correction `fd322f23a` claims Apple 232.
Normal pinned hooks passed. Both iOS and tvOS test targets compiled with
`build-for-testing`; no unit tests executed. Private signed QA apps retain build
231 and distinct bundle identities; their executable provenance is recorded
separately from the public correction.

The updated phone now proves that its actual full-width item ID matches the
fresh isolated backend's item. Its bounded first-720p attempt still fails: the
actual inspector sees playlist/init HTTP 200, then fragment 503 followed by 410
on the same fragment. The 410 precedes cadence failure and the failed
acknowledgement; the later disposal therefore does not explain that refusal.
No 720p landing passes. The updated TV reaches metadata-ready and buffer-ready,
then its actual inspector receives playlist HTTP 410 after 84 ms with 3,911 ms
remaining. Its actual runtime item-ID readback was not observed in this attempt;
a private identity/seek probe is prepared for the next diagnostic. No TV target
landing passes. All 55 owned TV backend processes retire, the unique app exits,
and production and the earlier QA apps remain intact.

HTTP status alone does not establish the terminal cause. Some legacy ownership
paths classify a retired control as pending, then consult durable terminal state
when response authorization finds the owner gone; these need not produce a VOD
terminal-enum log. The next bounded diagnostic captures only fixed response codes,
synthetic-session state and terminal-reason enums, and numeric timestamps from
the isolated lab database. It does not retry 410, extend preparation, or export
unfiltered logs or signed URLs. Native acceptance remains open.

The committed integrated backend `fd322f23a94f758f6c9ff0b11f013e4a7fbce418`
builds with Rust 1.97.1 and the recorded locked/offline dev profile in 258 seconds.
It reports `cq-integrated-gfd322f23a`; binary SHA-256 is
`cdb6cf1a5e205f6bcdf29a0dc73523da19fc422e6e23e7ec448de28ed72968d5`.
Its source-only archive transferred neither `.git` nor credentials. Two compiler
jobs used a CPU set separate from the native diagnostic. The earlier exact
Safari verifier was retained at a stable isolated path before the warm build
directory was reused. This is compilation evidence, not a new runtime pass.

The next bounded phone diagnostic again observed terminal HTTP 410 before its
failed acknowledgement, but its read-only database helper returned unavailable.
No terminal cause is inferred from that result. The helper's fixed field-presence
and categorical SQLite-error diagnostics must be validated with an isolated
bootstrap before another physical run. The private actor removes its runtime
on close, so no retrospective database recovery is claimed. Filtered synthetic
receipts remain; unfiltered local log exports were removed.

**Server-first correction, at Paul's direction.** The generic client HTTP 503
retry introduced in `fd322f23a` is removed from the candidate. Calling the
observed refusal transient was premature: its actual cause has not been proved.
The server's quality-change path must be corrected rather than masked by an app
retry. The separately proved full-width DEBUG launch-ID correction remains,
as does cancelling the actual cadence transfer task and refusing error-body
media evidence. A regression covers terminal 503/401/403/410 responses, one
request and no refused body contribution; it remains unexecuted until the agreed
final fast lane. The native cadence and landing requirements are unchanged.

The device-free bootstrap identifies the diagnostic helper failure: the active
legacy schema lacks `principal_kind`, while the helper queried it unconditionally.
Its correction uses observed schema fields and parameterized synthetic UUID/local
user predicates. This is a private evidence-tool correction, not a change to
application authorization or media admission. The terminal reason still requires
an actual capture.

**Cancellation cause captured.** The current non-retrying TV probe verifies its
full-width runtime item ID and observes `foreground_claimed` increase from zero
to one before the first HTTP 503. The other seven cancellation buckets remain
zero. That first response is `response_state_changed`; the following 410 is
`media_session_ended`. The failed client acknowledgement arrives about 10.9
seconds after the refusal. All 71 owned backend processes retire, the unique
QA app exits, and the existing production and earlier QA processes remain intact.
This proves the foreground-admission watcher initiates this cancellation.

The source currently registers a Live admission guard before attempting a free
first fit. The preparation watcher treats that fairness registration as blocked
capacity and can retire a prepared successor while admission is merely in
progress. The pending server correction preserves fairness registration and
separates actual capacity pressure, marked only after a failed resource attempt.
Actual blocked foreground demand must continue to preempt prepared capacity;
no owner exemption or client retry is introduced. Its compiler checks and
physical landing evidence are pending. Unit regressions remain deferred to the
agreed final lane.

Server correction `9d2bb526e8995b89b7135f4629791d7aa0700620` now covers
the five production admission-registration paths. Rust 1.97.1 affected
all-target compile/Clippy and the normal catalog/format/workspace-Clippy/JavaScript
hook pass. Regression cases cover free first-fit fairness, blocked-demand
preemption and multi-waiter cleanup, and source-copy pressure release; none has
executed yet. The exact committed-source Linux rebuild is running before the
next physical quality change. A passing compiler is not hardware qualification.

The exact committed server correction rebuilds in 160 seconds on the warm
Linux target with Rust 1.97.1, locked/offline, two compiler jobs and a CPU set
separate from native playback. Binary version is
`plurxd 0.3.0 (cq-native-g9d2bb526e)` and SHA-256 is
`40def617d1fd0aaa4f5913929ebe31ac5c2a74ddad8c13653cf77e5f707c60c6`.
Only the server crate rebuilds; source transfer contains no Git directory or
credentials, and temporary archives/extraction are removed. Phone first-switch
qualification is now starting on this binary. No unit tests execute.

**Corrected-server phone result remains failed.** On exact `9d2bb526e`, the
actual first 720p transition has zero landings. Its real 5,038 ms seek completes
in 237.7 ms, and the bounded wait reports landed. Nevertheless,
`foreground_claimed` increases from zero to one by the first fragment 410
(`media_session_ended`); the other seven cancellation buckets remain zero.
The failed client acknowledgement follows the refusal. No 503 is observed in
this attempt, but that does not qualify the transition or establish that the
server lifecycle fault is resolved. The queue-registration correction is
insufficient; the actual blocked admission that triggers the watcher still
needs attribution. Incumbent decoded-frame maximum gap is 59.28 ms.
The corrected backend removes all 63 owned processes; the two baseline
readiness runtimes separately remove all 70 and 74 owned processes. The unique
phone app exits and its process is absent. No full native campaign starts.

**Actual capacity conflict confirmed by TV.** The awake TV's bounded first720
run on exact `9d2bb526e` also fails with zero landings. On-node fixed-field
admission telemetry shows a Speculative request for three software threads
while four are used, followed by a Live request for four while three are used.
Both observe software budget five, hardware use zero/limit two, no background
hold, no retained reservations, and `over_budget=false`. The second record has
one Live waiter. Each request fits alone; their combined seven-thread demand
does not fit the real five-thread policy. No budget is raised and no acceptance
requirement is relaxed. Partial incumbent frame maximum gap is 53.95 ms.
The remaining server diagnosis is why the manual preparation's existing
predecessor handoff does not protect this resource transfer before foreground
pressure retires its successor. Compilation and removal of 503 alone do not
resolve the failed offered transition.

The TV's same-run cancellation capture records `foreground_claimed=1` by
first503/410, with all other reasons zero. Its first503 is
`response_state_changed`, followed four milliseconds later by playlist410
`media_session_ended`; the failed acknowledgement follows the503 by434ms.
Actual cadence playlist410 arrives in71ms with3,926ms remaining. All69
owned backend processes retire and the unique QA process is absent. The TV
had rebooted, so prior process IDs are not used to claim production-process
continuity. Handoff-reason/yield proof was not captured before automatic
owned-log cleanup; it is unknown, not inferred from the resource numbers.
A bounded device-free reproduction is prepared to capture those fixed enums
before cleanup; it will not constitute native or display acceptance.

**Handoff expiry reproduced without hardware.** A bounded synthetic client on
exact `9d2bb526e` observes the successor request at01:12:31.512735UTC and
predecessor yield at01:12:31.525777UTC. The incumbent then refuses Live
admission at01:12:33.515711UTC, 1,989.934ms after that yield, requesting four
threads against the successor's three under budget five. Its fixed handoff
reason is `not_prepared`; foreground cancellation increases to one and an
actual media503 follows. The run contains22 media200 responses and one503.
This establishes the two-second handoff expiry/re-admission path rather than
merely inferring it from source. The synthetic metadata acknowledgement was
rejected400 because its QA input was incomplete, so native acknowledgement
equivalence and acceptance are not claimed.

The pending correction retains the two-second fail-safe for unclaimed or
abandoned requests. A successfully admitted exact claim instead remains bound
to its matching staged preparation, only through that preparation's bounded
lifetime, with commit/abort and explicit incumbent-waiting cleanup authoritative.
The timeout is not globally increased; no client retry or capacity override is
introduced. Compiler checks and corrected native qualification remain pending.

The bounded handoff correction is committed as
`e2d246a3743861d16f04fda6ddf91b769e9762fa`. Rust1.97.1 affected all-target
check passes in95seconds; the normal catalog/format/workspace all-target
Clippy/JavaScript hook passes, with Clippy113seconds. No unit executes.
The added regression keeps an admitted prepared handoff beyond the retry
expiry, prevents incumbent re-admission, then verifies abort releases it;
the existing unclaimed-expiry regression remains unchanged. Exact Linux
rebuild and native landing evidence are pending.

**Bounded-handoff TV result: transfer commits; continuity still fails.** Exact
`e2d246a` builds in144seconds with Rust1.97.1. Binary SHA-256 is
`747786887e9b8229c362403a018e9766b899c356aacdc2b12ec389e3ab7f8975`.
Its first720 run records25 actual decoded720 rows, metadata-ready/buffer-ready
and an accepted committed acknowledgement. Requested-handoff and yielded-permit
counts are one each; all eight cancellation counters remain zero. This proves
the transfer now crosses the old expiry/cancellation boundary.

The unchanged strict scorer nevertheless fails on a208.0698ms active720
decoded-output gap. The first exposed successor row has rate zero/changing true;
the next distinct720 row has rate one/changing false208ms later. Callback
maximum102.4639ms is retained, so selection work alone is not assigned the whole
gap. The committed acknowledgement follows the second row by46ms. Public
Local playback exposes the paused successor before awaiting asynchronous media
selection reconciliation and starting it. That exposed suspension path is being
corrected with exact staged-item/attempt ownership rather than bypassed active
selection guards.

A remaining503 is `media_owner_transition` on the successor,105ms after its
first-frame timestamp and114ms before the accepted commit; no410 occurs. This
requires a separate server ownership-transition correction, not a client retry.
All66 owned processes retire and the unique TV app exits. Full native campaigns
remain unqualified.

Current main `6dc031387` is integrated as `08be988faab7afb06790c22eb561d3806e5d7434`
before final qualification; its normal pinned commit hook passes. The focused
`e2d246a` run above is diagnostic evidence on its stated source, not acceptance
of the newly integrated tree. Safari iOS session creation is refused with a
Web Inspector reference; no session/media starts and its owned driver is cleaned.
The required device settings cannot be checked by the operator currently, so
Safari iOS remains explicitly blocked. No unit tests execute.

**Combined corrections ready for qualification.** Public Apple correction
`0c2fcd962b5eb07bb79a9b0e603dd61b82f222a2` resolves genuine staged audio/subtitle
operations before alignment and exposure, under exact item/player/attempt and
viewer ownership. iOS and tvOS test targets compile; normal hooks pass. Its two
regressions cover nonactive staged-item application and late owner/viewer changes;
unit execution remains deferred. Both distinct private QA apps now include that
patch with their existing frame/seek/HTTP probes preserved.

The remaining refusal's resource hash proves it was the successor status route.
`ae62361c5f5955a52629361d2207c44117ebb260` uses existing exact prepared-media
authorization for status in relay and local reads, retaining publication-owner
checks and all ended/expired/foreign ownership fences. Delete, passive presence
and control remain fenced. A staged/committed/ended status regression is added
but unexecuted; pinned all-target Clippy and normal hooks pass. No client retry
is added. The combined committed-source Linux build and native campaigns will
run next on unchanged five-thread policy and continuity bounds.

**Combined server and retained failures.** The committed combined source
`bc96526a7dd3b39cdd41f2781d1858ac7d5af050` builds with pinned Rust1.97.1
in233seconds. Its `cq-native-gbc96526a7` binary SHA-256 is
`e01bb5793791cf8d2374908caeb2267b1408868b25908336f8e6b195b9011dc7`.
No unit executes. A phone run on that exact server has no HTTP refusals and
all eight cancellation counters remain zero, but fails the unchanged100ms
active decoded-output limit with a383.408ms cross-item gap. The private
observer attaches its new output only after active-player adoption;17 playing
callbacks precede its first new pixel across a317.698ms observer interval.
All69 owned backend processes retire and its unique QA process exits. That
failed partial observation remains recorded, not promoted to acceptance.

A separate private measurement output is then preattached to the hidden
successor and retained through adoption; hidden decoded frames never enter
scoring. On the same exact server the first720 transition still fails with
a166.677ms observed gap. The tap is8.099seconds old at the first active720
pixel; its first active callback precedes that pixel by83.829ms. The last
1080 row and first720 row both report playing/presenting. An accepted
committed acknowledgement follows. No HTTP refusal occurs and every
cancellation counter remains zero; all68 owned backend processes retire and
the exact phone QA process is absent. Neither full manual nor Auto acceptance
is claimed because the campaign stops at its first failed switch.

The first-active timestamp is an observer callback, not an exact surface
promotion timestamp. The private output also drains hidden samples while
parked; whether it omits an already aligned visible frame needs measurement.
The next private diagnostic records exact promotion/play checkpoints and
active sample availability without scoring hidden frames or changing the
100ms limit. Apple TV qualification on the frozen combined candidate proceeds
independently. Safari iOS remains blocked on unavailable device settings.

**Query-only phone diagnostic separates the observer gap.** On the same
`bc96526a7` server, a private query-only hidden tap retains its aligned sample
until the item is active. One focused manual720 switch passes the unchanged
100ms decoded-output bar: cross-item gap68.652ms, maximum decoded gap74.594ms
and callback maximum68.652ms. First active acquisition reports a genuine
1280×720 pixel buffer, `hasNew=true` and `copy_available=true`, at active tap
age zero. Its14333.333ms film timestamp matches the last1080 sample but has
new attachment identity; the existing scorer preserves that identity. Hidden
frames remain excluded and no advancing film sample is manufactured.

Exact surface promotion takes0.3325ms; the path from before promotion through
playback start takes3.81675ms. First active acquisition follows playback
start by55.5427ms. This supports the private hidden-consumption diagnosis
and does not justify another production playback change. The earlier383ms
and166ms failed observer receipts remain preserved; neither proves physical
display failure. The focused run completes one manual action, no Auto series,
with no HTTP refusals and49 owned backend processes retired without residuals.
Full15-manual/five-Auto qualification and independent physical display/audio
evidence remain separate requirements.

**Full phone campaign exposes a later admission failure.** The query-only
observer's full campaign on the same combined server completes one manual
change, no Auto series, then fails the second1080 presentation deadline.
Decoded-output maximum99.741ms and callback maximum54.070ms remain below
the strict frame limit; this failure is missing second preparation, not an
observed frame gap. The fixed control outcome is `declined` with
`seek_pending=true`; effective playback remains720. No503/410 occurs, but
`foreground_claimed` increases from zero to one; the other seven cancellation
buckets remain zero. The seek flag alone therefore does not establish cause.

Fixed admission evidence records the first successor request and predecessor
yield at02:23:00.329572UTC and02:23:00.343125UTC. Live requests for four
threads, while the successor holds three under budget five, report
`not_prepared` at02:23:09.440831UTC and02:23:15.465633UTC. The first accepted
commit rebound is recorded at02:23:09.454UTC and the second declined offer
at02:23:16.271UTC. Those timestamps narrow investigation to admission,
predecessor retirement and newly staged ownership; they do not alone identify
which preparation the final cancellation belongs to. All69 owned backend
processes retire without residuals, the exact phone QA process exits and
private bootstrap material is removed. Further campaigns wait for a concrete
correction; no whole-campaign retry or additional unit execution occurs.

**Bounded provenance capture (2026-10-13).** A private instrumented server
built from the combined candidate records the exact initial1080 rendition
requesting Live admission at06:08:49.231789UTC after the first720 durable
activation; the predecessor becomes superseded at06:08:49.463UTC. This
establishes the requester relationship, without attributing a later
preparation cancellation to that request. The focused phone capture ends
before a joined manual landing: a same-720-attachment decoded gap112.154ms
exceeds the unchanged100ms limit, with callback maximum61.879ms. All eight
cancellation deltas remain zero. The first active720 pixel is immediate;
AVPlayer reports waiting while the requested output time moves backwards
before advancing. Startup clock settlement needs separation from physical
presentation continuity. No hidden frame is scored and no optical/audio
acceptance is claimed.

The isolated phone supervisor retires50 owned processes and the TV launch
attempt retires57, both with zero residuals. The TV console exits before a
usable capture. Device inspection finds neither unique QA app active;
hardware is released. Private diagnostic instrumentation is not shipping
code. Unit suites remain deferred under the operator's explicit final-review
and batched-merge policy.

**Predecessor drain correction, implementation in progress.** Exact successful
prepared settlement now marks only the bound predecessor's root and child
readers as draining before releasing the encoder handoff. Draining readers
retain their eviction windows and admitted GET obligations; their obsolete
playback anchor and marker speculation stop contributing proactive producer
demand. Other readers of the same cached rendition remain active. Encoder
admission rechecks this demand after its asynchronous policy read and holds
the reader guard through queue registration and admission. This closes the
in-flight policy-read race without globally changing cached encoder priority.
Two focused regressions cover exact ownership, abort, protected bytes,
admitted response drain and a paused admission crossing commit; they are
written and compiled only, with execution deferred to the final fast lane.

**Aligned Apple pipeline priming, implementation in progress.** After final
selection and seek alignment, the hidden paused successor now prerolls at
the captured intended rate before decoded alignment and rendezvous. Native
priming consumes the existing overlap allowance, requires ready player and
item status, and retains exact player/item/viewer/rate ownership. Timeout,
cancellation or owner loss cancels the pending preroll and preserves the
incumbent. Three focused regressions exercise deadline disposal, task
cancellation and late native success after ownership changes. This targets
the measured successor startup wait; it does not change automatic waiting,
frame scoring or the100ms qualification limit. Hardware evidence remains
owed after compilation.

**Exact corrected probe and native cached-successor proof.** The bounded
API-order probe now retries the same packet through425 owner transition,
preserving sequence one and acknowledgement timestamp. It subsequently
accepts47 control packets with23 transition refusals and no409; this is
synthetic ordering evidence only. Its second1080 preparation reuses the
initial cached rendition and asks as Live, then ends as replaced without an
offer. The58 owned processes retire without residuals.

The phone independently reproduces that defect on committed server8ca2487b6
and the exact private app carrying bounded preroll: one manual720 landing,
no Auto series, maximum decoded gap97.518ms and callback64.172ms. The
second1080 preparation is created at06:37:58.619UTC and ends as replaced
at06:37:58.815UTC, with cache identity reuse confirmed by an on-node join.
The foreground_claimed cancellation delta is one; the other seven remain
zero. All49 owned processes retire without residuals and the exact QA app
exits. The first-switch pass has only2.482ms margin; startup waiting and the
requested-time backward jump remain observable. It neither proves preroll
eliminates startup waiting nor claims optical/audio continuity. The scoped
cached-reader admission-purpose correction now has independent native and
synthetic cause evidence; full campaigns wait for that correction.

**Scoped cache admission correction, compiling.** Consumer priority and
nonpreemptive trial purpose are captured before a healthy cached rendition
can replace the incoming recipe. Root and private child readers retain that
purpose; family reservation uses it explicitly. The driver aggregates actual
current reader and admitted-GET purpose after the policy read, under the
reader guard. Only genuine Live demand registers foreground pressure;
prepared-only reuse cannot inherit an obsolete Live wait. Exact commit
promotes only its own root and child readers. A handoff requires the exact
incarnation still named by a live predecessor slot; historical committed
markers and nonpreemptive trials cannot claim it. Cached encoder identity
and unrelated viewer priority remain independent.

The focused regression recreates four requested threads beside a committed
three-thread incumbent under budget five, then verifies prepared-only
refusal, unrelated Live admission, detachment, exact promotion and trial
restrictions. It is written for the final fast lane, with no unit execution
during this implementation pass.


**Scoped admission runtime proof and synchronized Apple clock correction.**
Exact server `e796a2ed71da858d3b728bd908897203e21e6f81` compiles with
pinned Rust 1.97.1. Its bounded API-order probe reaches the second1080
prepared offer with Speculative admission, with53 owned processes retired
and no residuals. This is ordering evidence, not native acceptance.

On that server, the phone and TV focused captures fail the unchanged decoded
continuity limit at114.464ms and203.257ms respectively. Both record zero
media503/410 responses and zero deltas in all eight cancellation reasons.
The phone retires50 owned processes and the TV53; both unique QA apps exit.
The TV's first720 frame arrives0.605ms after play, but its item clock then
moves backward69.042ms before advancing to the next frame. The observer was
attached7.962seconds earlier, and the cross-item gap was46.749ms. Preserve
this startup failure rather than attribute it to an attachment blind spot.

The Apple correction schedules the muted hidden successor against the
incumbent's current clock using AVPlayer's host-clock synchronization API.
It requires contiguous loaded media from the scheduled immediate start
through the unchanged target and switch runway. If the loaded interval
starts ahead of the incumbent, it waits within the original overlap for
the incumbent to enter it; it never moves the target or extends the deadline.
Exposure requires both players actually playing at the captured rate with
film clocks agreeing within measured frame cadence. It does not restart
the successor at exposure. Apple's precise scheduling API requires temporary
`automaticallyWaitsToMinimizeStalling = false`; the successor's original
policy is restored after the proof or refusal. Five numeric regressions
cover rate/origin mapping, exhausted lead/reserve, invalid clocks, cadence
and backward-startup refusal. Units remain deferred. Hardware qualification
of this correction remains due.


**Clock correction qualification and conservative planning.** The exact
clock correction `a9e62b680` builds iOS and tvOS test targets without executing
units. A focused phone two-switch capture accepts both commits with zero
origin mismatch, maximum decoded gap97.535ms and no cancellation increments;
all54 owned processes retire. Its subsequent full campaign fails at the
third switch:114.016ms decoded gap and102.480ms callback gap. Playback clocks
are already running and advancing; retain that failure. A bounded
three-switch diagnostic accepts all three commits with86.642ms maximum
decoded gap,77.695ms callback gap, zero cancellation increments and65 owned
processes retired. Fixed numeric checkpoints measure post-proof predecessor
disposal and waiting-policy restoration in a few milliseconds in that run;
they do not establish a teardown cause for the earlier pause.

TV still fails before a staged commit in the latest diagnostic. The durable
initial session is superseded, its preparation is replaced and a fresh720
attachment appears. A predecessor-superseded cancellation increments once,
with60 owned processes retired and no residuals. A separate private QA
readiness/reopen checkpoint captures the path before abandonment; it changes
neither production behavior nor the scorer. The earlier ordinary TV
clock-anchor refusal and failed phone second commit remain preserved.

The planner can spend all available lead above the exact post-swap reserve,
leaving zero clock-sampling slack. Reserve one existing100ms poll interval
before choosing the fixed future target. Keep the original overlap deadline,
exact4000ms post-swap reserve and measured cadence checks unchanged. A numeric
regression demonstrates50ms of media-clock lag without consuming that
reserve, and still refuses one millisecond below it. This prevents a
mathematically brittle anchor; it does not claim to explain the unmeasured
inputs of historical refusals or eliminate the callback pause. Compilation
and exact updated hardware qualification remain due; units are deferred.


**Updated phone campaign and Auto bootstrap diagnosis.** Public Apple source
`a150efc31`, with the unchanged isolated server `e796a2ed7`, accepts all15
manual changes in the full campaign. Maximum decoded gap is98.9769ms and
maximum callback gap86.2850ms; all82 owned backend processes retire, with
zero residuals. The first Auto action reaches its deadline without an actual
Auto commit. This is a manual-only pass, not full native acceptance.

A bounded private diagnostic applies manual720 followed by Auto through the
same controller action. It confirms saved Auto, a retained manual incumbent,
no active candidate binding, and no transfer receipt. All three protocol
readiness checks pass; six catalog candidates are valid. The completed body
is a fresh network200 with an ETag, but cannot authorize adaptation without
its candidate binding and receipt. The actual portrait presentation target
is1125×2436; the full campaign's1080/720 Auto series also needs a real
landscape presentation before that series is meaningful. The diagnostic
records frame gaps above100ms and remains explicitly unqualified. Earlier
short attempts stopped on a frame gap or the private command validator;
neither proves an Auto result. The completed bounded capture retires all68
owned backend processes. No admission, receipt or scoring threshold is waived.

**TV cancellation identified.** A private transport diagnostic records
AVAudioSession `oldDeviceUnavailable` (raw2), followed by transport pause,
viewer epoch1→2 and prepared-action abandonment. The app is inactive at that
boundary. This is audio-route loss rather than a measured prepared-clock
refusal. Existing route-removal pause behavior remains intact; a visible,
awake display/app is needed for further TV acceptance. All51 owned backend
processes retire with no residuals. This evidence does not establish why the
OS changed foreground or audio route, and does not qualify the TV campaign.


**Authoritative manual-to-Auto bootstrap repair.** Prepared planning now
negotiates a real, complete and dispatchable candidate at or below the manual
incumbent when unnamed Auto has no current binding. It uses the existing
ordinary explicit-candidate planner to construct the actual successor and
checks its returned candidate identity and raster/rung ceiling. The incumbent
is not relabeled. Fresh runtime display/decoder capabilities participate in
Auto planning. Existing receipt registration may measure the new candidate's
own bodies; an upward implicit switch still requires transition admission.

An actual planner regression covers the legacy720-to-Auto binding and keeps
the predecessor unattributed. A negative catalog regression refuses larger
actual/recipe outputs, partial/parser-only entries, incompatible/forged and
unsustainable candidates. Pinned Rust1.97.1 all-target compilation and Clippy
with denied warnings pass; units are written/compiled but remain deferred.
Exact isolated-server hardware proof is next; no Auto pass is claimed yet.


**Bootstrap runtime refusal and ordinary Auto ceiling.** The exact
`ed2295b02` server accepts the actual unnamed Auto request, reports staging,
then offers no preparation. The private phone app verifies real landscape
geometry2436×1125. Its bounded diagnostic accepts one manual action, no Auto
commit; all72 owned processes retire. The first landscape attempt fails only
the private console protocol because its local geometry event was forwarded;
that bridge mistake is corrected, and its42-process cleanup remains recorded.

Structured DEBUG tracing at `2ed23494f` confirms a legacy manual predecessor,
no candidate, valid decoder/planning capabilities, and an eligible bootstrap.
The catalog contains six rows and an ordinarily selected bound candidate,
but the first repair admits zero rows and fails planning. All70 owned
processes retire; no unit suite is executed. The isolated log collector
persists only fixed phase/count/boolean facts before deleting the runtime.

`partial` marks an unfinished discovery sweep, not an incomplete candidate
recipe. Ordinary initial Auto already permits locally resolved partial rows
when no complete compatible rows exist. Bootstrap now uses that same
negotiation with an internal ceiling on both actual raster and requested
rung. The ceiling cannot be supplied in a client body. Named and foreign
partial admission remain restricted, source/decoder/recipe bindings remain
authoritative, and the full canonical catalog remains available for later
measured upgrades. The predecessor remains unattributed until a real
successor is committed. The prior strict lookup and duplicate named replan
are removed. Regressions retain their names and cover a landscape request
that normally chooses1080 but must bootstrap at or below manual720, alongside
local/foreign/complete/named catalog boundaries. Compile-only checks and
exact hardware verification are recorded when completed; no pass is assumed.


The narrowed bootstrap refuses rolling presentation because the negotiated
VOD recipe digest cannot truthfully describe rolling bytes. This preserves
the incumbent and reports unsupported output. Pinned Rust1.97.1 all-target
Clippy with denied warnings passes on the exact revised source; formatting
and whitespace checks pass. Units remain unexecuted. The catalog boundary
regression also covers forged identities, incompatible decoders, larger
actual/rung geometry, unsustainable and parser-only rows. Runtime proof of
the corrected ordinary negotiation remains next.


**Apple refresh of completed Auto costs.** A prepared canonical attachment can
be valid before its complete encoded output measurements exist. Apple now
refreshes missing measurements through the existing playback-decision API,
with one request per thirty seconds and a five-second cancellation deadline.
The response must still own the lifecycle, viewer action, recipe, source,
file, attached session/candidate, item and real presentation target. It
updates only the candidate catalog and measured outputs; it does not rename
the attachment or reset Auto evidence, cooldown or switch budget. Invalid
catalog identity and duplicate candidate IDs are refused. Conflicting output
proofs remain duplicated so the existing unique-proof check refuses them.

iOS and tvOS build-for-testing pass, including the two ownership/proof
regressions, without executing units. Real cost proof still requires completed
production full-mux output jobs; partial preparation and advertised bitrate
remain insufficient. Native runtime verification remains outstanding.


**Cold bootstrap production and rung correction.** The exact89f04485c phone
diagnostic completes one manual change and no Auto commit. Fixed tracing
reports candidate encode-route refusal; all68 owned processes retire.
The bounded filter had required measured sustainable production before a
first attachment, while ordinary cold Auto may stage an encoded route with
unknown production. It now retains identity, decoder, positive geometry,
dispatch authority and both incumbent ceilings without inventing production
proof. Scoped preparation still owns actual admission. Its fallback selects
an offered encoded rung within the ceiling instead of searching for the
unbounded default1080 after narrowing to720. Early fixed catalog counts
now survive selection refusal. The existing boundary regression explicitly
admits unknown production without changing its measured playable verdict.
Units remain deferred.


**Local prepared output publication parity.** Ordinary canonical session
creation hands complete-output preparation to a bounded owned worker, but
first local prepared attachments did not publish that work. After actual
attachment, the local path now offers the same work under the existing
output-preparation setting. Recovery, split families, disabled preparation,
actual retained outputs, missing canonical source/caps/recipe and foreign
ownership do not enqueue. A queue-only owner is bound to the actual local
source/cache owner; the attached context and strict retained-byte reuse
authority are unchanged. The worker restores current source/settings and
revalidates the exact recipe before publishing a durable job.

Cold production remains unknown rather than falsely sustainable. The
regression exercises the real bounded receiver with a cold canonical
attachment, proves no attachment-context mutation, and refuses foreign,
missing, disabled, incompatible or forged ownership. Pinned all-target
compilation and denied-warning Clippy pass without executing units. Genuine
full-mux jobs and exact native verification remain next.


**Actual audio authority for completed output costs.** Exact000f352ee
API-only setup now offers a canonical1080 Auto successor when given the
existing unnamed height hint, and separately accepts exact named creation.
Both attempts refuse setup success because no matching output job appears.
The video-only capability reconstruction supplies no audio sink claim;
encoded-output publication requires one. No missing job or proof is hidden.
All setup processes retire; failed records remain.

A focused physical phone capture obtains the actual full planning caps with
five audio sinks and the actual decoder snapshot. Both stay on the isolated
node with private permissions; only capture/count facts are exported. It is
a capability capture, not playback qualification. All63 owned processes
retire, and its owned bootstrap is removed.

Prepared replanning now restores audio decoders/sinks from the validated
predecessor claim into an existing negotiated video capability context.
Absent claims stay absent, invalid claims refuse preparation, and empty
legacy capability paths stay unchanged. This preserves actual audio
authority and output recipe without inventing a sink. The existing bootstrap
regression now covers real stereoAAC source/typed sink claims, equal output
audio and canonical context, alongside absent/invalid claim boundaries.
Pinned all-target compilation, denied-warning Clippy and formatting pass;
units remain deferred. Private prewarm uses the actual full planning caps
and exact production identities, with full-mux proof still required.


**Completed-output assembly diagnosis.** The exact audio-authority candidate
queues a real canonical1080 output job using the captured phone capabilities.
Three attempts reach `preparation assembly failed`; the first two consume
233.699s and219.696s, with no lease yield. Those durations do not establish a
production timeout: assembly starts only after complete output measurement.
No complete retained proof is published, and no hardware campaign starts.
Normal shutdown retires all259 owned processes, with zero residuals and the
private bootstrap removed.

Fixed structured assembly diagnostics distinguish reservation, namespace,
metadata, capacity, linking and staging refusals. They report fixed reasons
and bounded accounting facts without identifiers or paths. The next isolated
attempt stops at its first failure so repeated full encodes do not hide the
cause. No unit suite runs before final review and batched qualification.


**Preparation budget ownership.** Source inspection finds a mismatch when
`cache.max_gb` is absent: complete-output preparation reserves against its
50GiB default budget, but rendition assembly uses the ordinary admission
budget, which deliberately remains zero when unset. Consequently a real
full-title encode can be admitted and then refused only at assembly.
The isolated actor does not configure this setting. A read-only fresh-server
probe confirms its actual absence before another expensive encode: no encode
starts, and all44 owned processes retire with zero residuals.

Private full-output renditions now retain the budget that admitted their
preparation. Ordinary rendition admission keeps its existing zero-when-unset
policy and never admits private preparation storage. The focused regression
uses actual complete-copy preparation with ordinary admission zero and a
positive preparation budget, requiring a real measured retained result.
Explicit zero preparation budget remains refused. Units are written but
deferred to the final review and batched fast lane.


**Isolated storage headroom.** The corrected-budget attempt reaches the
first1080 completion boundary, then the isolated node reports disk quota
exceeded. No completed proof or native pass is claimed. The remote
supervisor cannot finish its birth-ledger receipt, so only the later bounded
process census is retained: no owned actor, backend, supervisor, fixture
encoder or probe remains. Twelve obsolete verifier binaries are removed,
reclaiming5.94GB; the current server and diagnostic binary, source, actual
capabilities and evidence remain. The rerun waits for adequate scratch
headroom and adds the separate3Mb/s down/recovery check after the unchanged
15-manual/five-Auto series, preserving both verdicts independently.


**First genuine completed proof on the corrected budget.** After reclaiming
6.92GB of obsolete owned verifier copies, the fresh isolated node has
10.19GB of headroom. Exact656d2532d publishes its canonical1080 complete
full-mux proof on the first attempt after239.412s: unique proof, measured
average8,161,655bps and RFC peak8,811,808bps. This crosses the previous
assembly-failure boundary. The720 and480 costs and both native campaigns
remain outstanding; this server result is not a hardware qualification.


**Three genuine measured costs before native launch.** The fresh corrected
server completes all three canonical jobs on their first attempts in
530.723s. Each candidate has exactly one qualified complete full-mux proof:

| Rung | Actual average (bps) | Actual RFC peak (bps) |
| --- | ---: | ---: |
|1080 |8,161,655 |8,811,808 |
|720 |4,160,929 |4,557,460 |
|480 |2,159,853 |2,434,764 |

The measured480 output fits3Mb/s. The1080 output's1.8× upgrade headroom
fits25Mb/s. Preparation restores the original setting and ends its own
sessions before exposing the native bootstrap. The phone SDK launches
promptly after an unlocked preflight, with the unchanged15-manual/five-Auto
scorer followed by a separate3Mb/s down-and-recovery verdict. Actual
capabilities, identities and joins stay private on the isolated node.


**Preserved strict phone failure after genuine costs.** The combined phone
run completes three manual landings, then fails during the fourth switch
to1080:109.379ms decoded-output gap,92.682ms callback gap, all eight
server cancellation deltas zero. Auto and the supplemental low-link bar
never start. The interval stays on the same1080 item with rate1 and moving
film/host clocks. This does not prove optical continuity or pass the100ms
bar. Promotion occurs before the interval; measured predecessor teardown
and policy restoration each take less than1ms, ruling them out as its
long delay. All218 owned backend processes retire, zero residuals; the
SDK wrapper closes, and both owned bootstraps are removed.

A separate private QA build moves JSON serialization and console writes
onto a bounded ordered writer, with explicit evidence invalidation on
overflow. Row timestamps, decoded-pixel criteria and the strict scorer
remain unchanged. Fixed numeric spans measure native observation getters
and any observer call taking10ms or longer. Build, signing and installation
pass without units. The focused capture completes all four manual landings
with no errors: maximum decoded gap94.8355ms and callback gap71.269ms.
All eight cancellation deltas remain zero; all78 owned backend processes
retire with zero residuals. This short diagnostic contains no Auto or
low-link acceptance. Both owned bootstraps and the SDK wrapper are closed.

The104 getter snapshots identify four access-log reads lasting36–56ms.
Those reads overlap the four longest callback silences; the maximum
access-log read is55.927ms within a56.192ms snapshot. Every other getter
stays below0.4ms. This measured correlation motivates asynchronous,
item-owned throughput sampling rather than speculative teardown changes.
The public fix is in progress; the exact656 server remains unchanged.
Unit regressions remain deferred to final review and batched merge.


**Playback-thread sampling correction and full phone outcome.** Public
`12eb6b592` moves all Apple controller access-log reads to one bounded
background sampler. Actual scalar facts carry exact item, session and
lifecycle ownership; replaced or late results cannot publish. One native
read remains in flight even after invalidation, preventing worker growth.
The two-second poll admits facts for at most two poll periods. Switch and
pressure observations consume each actual sample once; authoritative
network-transfer receipts remain separate. Two ownership regressions are
added but not executed. Both test targets compile and the normal hook
passes.

Current main integrates cleanly as `a0446f3d2`. Exact integrated iOS/tvOS
build-for-testing, pinned formatting/Clippy/syntax and Linux compilation
pass without unit execution. The Linux binary SHA256 is
`017ed394c9b4e54a4fec788fc8b33b592f8f867227eda4218ea80b62fd9b685b`.

The corrected private phone build completes all15 manual changes with no
errors: maximum decoded gap82.913ms and callback gap53.108ms. Across336
snapshots, the cached access-log lookup takes at most0.040ms; the entire
snapshot takes at most0.746ms. No observer span reaches10ms and the bounded
writer records zero overflows. This is decoded-output evidence, not optical
or audio qualification.

The full campaign still fails its unchanged300-second Auto presentation
deadline. Auto commits an actual720p bootstrap, with current candidate,
catalog and completed-network receipt/ETag bindings; it does not produce the
expected first1080p upgrade. Scored Auto changes and supplemental low-link
changes remain zero. All eight cancellation deltas and known planner-refusal
counts are zero. Cleanup verifies226 owned processes with zero residuals;
the SDK wrapper and both owned bootstraps are closed.

The three prewarm proofs were freshly re-read together at538.177seconds;
they were not accumulated stale success counters. Unleased retained artifacts
can retire after300seconds, while measured-cost lookup does not refresh
that idle lease. This is a source hypothesis for later missing cost authority,
not a captured retirement or established cause. The previous daemon log was
removed by normal cleanup and successful idle retirement emits no trace.
The next private diagnostic prepares only a genuine1080p proof and records
exact chooser exits, per-rung matching proof counts, runway and timer ages.
It cannot claim the full manual/Auto or low-link acceptance bars.


**Cold Auto capacity refusal and scoped bootstrap purpose.** The next short
phone diagnostic freshly prepares one genuine1080 complete full-mux proof.
The client sees exactly one matching qualified descriptor at8,815,772bps;
720 and480 have no completed proofs. The diagnostic completes its manual720
landing but never reaches a canonical Auto incumbent. All28 chooser ticks
stop at the initial guard;22 report the missing incumbent candidate, with
manual retention and no active preparation. Runway, fitting and upgrade
quiet/headroom checks have not run. Their absent fields are not failed
thresholds and cannot justify changing those thresholds.

The exact Auto720 preparation is planned with its canonical binding and
activated after257ms. The client receives two failed acknowledgements at
6,091.112ms and6,317.234ms after the first offer, before metadata-ready,
hidden output, alignment or commit. No HTTP refusal is observed. The server
join finds the target waiting for three software threads while its
predecessor holds three and the budget is five. Speculative admission
registers no live waiter. Its handoff reason is `not_prepared`; there is no
producer spawn or init/fragment body before the original six-second native
readiness bound. A playlist200 does not prove playable successor bytes.

The source assigns `nonpreemptive_trial` to every automatic candidate
recipe. This includes an actual bounded manual-to-Auto bootstrap, although
its predecessor still owns the only usable capacity. Attachment correctly
preserves incoming consumer purpose across cache resolution, but that
purpose consequently forbids the bootstrap's predecessor handoff.

Public `aec293fc1` derives bounded bootstrap purpose from the validated
first-prime ledger, exact durable manual predecessor and staged canonical
VOD successor. Source, principal and playback must match; decoder authority
and canonical candidate identity must exist; successor height cannot exceed
the manual incumbent. Local and remote first primes share this derivation.
The private purpose reaches only the exact session's attached readers,
including a replayed first prime. Cached encoding identity and another
reader's voluntary trial remain unchanged. Existing incarnation, exclusive
predecessor and capacity-fit checks still decide the handoff. The native
six-second deadline, encoder budget and strict continuity scorer are unchanged.

The shared-cache regression covers three-thread incumbent and target demand
against a five-thread budget, a voluntary reader sharing the target Arc, and
an unrelated predecessor reader that prevents exclusive handoff. The
classifier regression in `d075287ee` separately rejects voluntary/upward
proposals, foreign principal/playback/source, missing decoder authority and
unbound or mismatched canonical identity. Pinned Rust1.97.1 all-target
compilation, strict Clippy, formatting and both normal commit hooks pass.
These regressions are compiled, not executed. Exact Linux compilation and
post-fix native binding/upgrade evidence are pending. The prepared next
120-second diagnostic preserves the one-manual720/unnamed-Auto sequence and
fresh1080 proof; it is not a full15-manual/five-Auto or low-link campaign.


### 10.312 Validated retained costs and loaded native rendezvous

**Implementation is built; native acceptance remains open.** Draft PR #1048
contains the retained-cost repair and the native preparation correction.
The final adversarial review, external Fable review checkpoint and batched
merge coordinator's fast lane have not run.

A source-bound diagnostic captured the exact qualified1080p artifact retiring
through idle expiry after300,006ms without a lease. Valid measured-cost reads
had not refreshed its use. Public `7018bf615` validates the same retained
entry's artifact facts before refreshing its use and clearing idle state.
Invalid or foreign reads extend nothing; pins, expiry, accounting and retained
budget remain unchanged. Pinned Rust1.97.1 compilation, strict Clippy and the
exact Linux build pass. The two retention regressions are compiled, not run.
The fixed-server phone campaign keeps all three genuine cost proofs valid
through389seconds of Auto after15 manual changes and one1080p Auto upgrade.
Its78.91ms maximum decoded gap is partial evidence, not the full acceptance.

The private qualification tools needed separate corrections. Console transport
now verifies ordered original-byte packets before unchanged scoring. A strict
fixed-link fixture removes250ms idle burst credit: the earlier nominal10Mb/s
phone link actually measured11.6–12Mb/s and could not prove downshift. A later
phone run credited12 manual changes; its actual13th accepted, healthy native
commit was rejected by the observer after repeated offers overwrote the first
binding. Immutable first-offer retention fixes that observer. A deliberate
empty manual-route candidate string remains valid. These private corrections
do not add application503 retries or relax wire, owner or frame checks.

The strict TV campaign completes15 manual changes and one Auto upgrade below
79ms, then fails the lower replacements. A focused late-position diagnostic
captures the cause:720p target372,082ms has loaded media only through361,961ms
at its four-second seek bound;480p target383,107ms has loaded media only through
377,961ms. Both targets are seekable. The successor serially fetches13–14seconds
of earlier fragments while sharing10Mb/s with its incumbent. This is absent
target media, not a proven seek hang despite a loaded target.

A private preceding-only initial-parking experiment removes that backward
fetch, but does not complete recovery. Its480p initial target386,065ms parks at
386,000ms. The final exact target393,966ms lies beyond its loaded386,000–390,011ms
window and again times out. The production correction therefore separates
initial parking from final exact alignment and chooses one fixed future
rendezvous within the actual contiguous loaded window that admitted the
original target. It preserves the original target and media origin, two-second
runway, original overlap and four-second bounds, exact final seeking, decoded
alignment, clock matching and display ownership. A later buffer island cannot
supply the missing runway. Consumption of the future lead still refuses
exposure. Both Apple targets compile with build-for-testing; no units execute.
The new numeric regressions cover source position, gaps, lead, rate and invalid
facts. The corrected full physical campaigns remain to be qualified.

Low-link qualification now prepares a genuine360p full-mux output in addition
to1080p,720p and480p. The actual480p peak exceeded3Mb/s and could not establish
a fitting lower choice. Production already offers lower candidates; the
private harness had omitted their measurements. Only an exact qualified
output cost and actual accepted landing can close the3Mb/s recovery/rebound
bar. Its thresholds and the15-manual/five-Auto series remain unchanged.

The two late TV diagnostics close213 and222 owned processes respectively,
with zero residuals and closed SDK wrappers. The rejected new diagnostic
field was caught before launch and removed; that preparation closes71 owned
processes with zero residuals. Failed and incomplete captures remain failed
or incomplete. Existing Chrome, Firefox, Android TV, wireless Android and
macOS Safari evidence retains its original source and scope. Safari iOS
settings, independent physical display/audio, broader source/pressure cases
and unreachable installations remain explicit limits. No new native full pass
or whole-matrix acceptance is claimed.


The combined current-main candidate `ec15fe629` compiles on pinned Rust1.97.1
and both public Apple build-for-testing targets without executing units.
The exact signed QA artifacts preserve the private instrumentation. Four
real completed full-mux costs remain finite; in this candidate's new fixture,
480p peaks near2.44Mb/s and360p near1.54Mb/s, both below3Mb/s. These new facts
do not rewrite the earlier fixture whose480p cost exceeded3Mb/s.

A short phone diagnostic exposed a private acquisition defect: the launcher
merged SDK stderr into stdout, allowing a system log to interrupt an original
frame-packet envelope. The private launcher now keeps stdout bytes untouched,
drains stderr into bounded terminal facts, and invalidates capture if CQ
bytes appear there. Its source-bound60-second smoke closes with zero malformed
or oversized stdout records, zero CQ records on stderr, and successful bridge
and collector exits. The supervisor closes65 owned processes with zero
residuals. This proves the bounded transport smoke, not full phone acceptance.

A fresh TV diagnostic provides the missing loaded-plan evidence. All playback
and ownership guards allow the first manual change. The original target is
5,416ms and its contiguous loaded interval is4,000–7,989.333ms. The incumbent
has advanced to7,944ms; a future target with one-second lead and two-second
runway needs coverage through10,944ms. Readiness admitted the original target,
then commit refused that future plan before the final exact seek. The repair
aligns readiness admission with the actual future-plan predicate and waits
for that predicate after media-selection work within the original readiness
and physical-overlap deadlines. Neither the target lead, runway, exact seek
nor the exposure proof is relaxed. Both public Apple build-for-testing
targets compile the correction and its numeric regression without executing
units. Physical qualification of this additional correction remains pending.

The preceding short TV attempt fails earlier following audio-device and
foreground loss. Its playlist response is410 for an already ended session,
not503. The successor is replaced before that GET and the incumbent is
superseded; those bounded facts do not establish a separate server defect.
Cold admission contention remains recorded without attributing that teardown
to a codec or hiding it with an application retry. The two short TV attempts
close68 and52 owned processes with zero residuals. Failed attempts remain
failed. The full corrected15-manual/five-Auto and3Mb/s recovery/rebound
campaigns, formal adversarial review and Fable checkpoint remain open.


The corrected first-manual TV diagnostic on `0e3e079d9` commits its exact
10,000ms target within loaded4,000–14,000ms media. It credits one manual
change, records a54.313ms maximum decoded gap, and closes53 owned processes
with zero residuals. This is a focused repair proof, not full TV acceptance.

The subsequent full phone campaign on the same public source fails after
15 of15 manual changes and one of five Auto changes. Maximum decoded gap is
68.348ms and transport framing remains clean. At the fixed10Mb/s stage,
720p fetches2,200,764bytes from its first two fragments before the initial
293,106ms seek starts3.932seconds after the offer. An incumbent1080p fragment
transfer overlaps those startup reads. The successor does not reach future
readiness within its original12-second deadline. These timings prove default
startup acquisition, not a scheduler queue wait.

The following480p attempt prepares its cadence after freezing a315,989ms
future point. Cadence inspection takes833ms. A decoded incumbent sample
6.351ms before seeking is already at315,791.667ms, leaving197.333ms of lead;
the subsequent clock-anchor check sees the incumbent past the target and
correctly refuses exposure. Auto eventually commits360p, which does not
satisfy the required720p landing at this stage. The failed run is not accepted
by changing the expected rung, retry policy or original bounds. All274 owned
processes close with zero residuals, and the SDK is closed. Startup acquisition
and cadence ordering repairs remain in progress; full corrected native
acceptance, adversarial review and the Fable checkpoint remain open.


The startup repair gives each authorized VOD attachment a fixed requested-start
hint using [HLS `EXT-X-START`](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.5.2).
Its media origin, complete rendition graph and exact alignment remain unchanged;
repeated reads retain the same attachment bytes. Cadence preparation now starts
while the successor is hidden and loading. Commit chooses its single future
point only after a matching cadence interval and actual loaded runway coexist.
Both Apple app and regression targets compile with build-for-testing without
unit execution. Physical evidence must establish whether these repairs close
the Auto failures.


### 10.313 — requested acquisition works; speculative incumbent fetching competes with readiness

The short TV diagnostic on public `123ec52bd` uses QA build239. It completes
15 manual changes and the first Auto step with a79.090ms maximum decoded gap.
The required720p preparation at10Mb/s fails, and480p subsequently commits.
This is not an Auto2 pass or full qualification. The SDK closes and all156
owned backend processes close with zero residuals.

The requested-start hint works:720p first acquires fragments146 and147,
not0 and1. Those200 responses finish1.673 and3.633seconds after the offer.
Initial parking reaches293,123ms at3.763seconds, with metadata ready at
3.774seconds. The measured loaded interval is292,000–295,989.333ms. The
incumbent is already at296,865ms, so its future point and two-second runway
require coverage through299,865ms:3,875.667ms beyond that loaded end.

Preparation expires at11.999seconds in metadataReady with no item error,
zero readiness remaining and zero physical overlap remaining. No cadence
failure is recorded. The terminal AVFoundation loaded interval is unmeasured;
it must not be inferred from downloaded bytes. Meanwhile incumbent requests
fetch media at354–362seconds while playback is near305seconds. Both players
request speculative forward buffering on the same capped link. Later720p
fragments finish through10.675seconds, and the next response closes partially
at11.974seconds. Every observed playback request is200; a503 retry is not
part of this repair.

The correction gives the incumbent an item-owned forward-buffer
preference only when its actual contiguous runway already covers the unchanged
12-second overlap plus the four-second reserve. It reduces speculative
fetching while visible playback continues. The original preference must be
restored when preparation ends, without overwriting a newer owner or changing
loaded media, playback rate, seek policy, deadlines, expected rungs or exposure
proofs. This is an AVFoundation preference, so new physical evidence must show
whether it actually frees sufficient capacity. Both final iOS and tvOS build-for-testing targets compile the correction and
its two regression anchors without executing units. Physical qualification
remains pending; units stay deferred until final review and batched merge.

### 10.314 — owned fetch preference works; future coverage is the readiness limit

On public `0a7ce34b9`, the strict short TV series completes15 manual changes
and1 Auto change, with an83.221ms maximum decoded-frame gap. Required720p
still fails and480p recovers. This failure remains preserved. The incumbent
preference lease acquires60→16seconds with59.830seconds of actual runway and
restores60seconds. Identity-joined transfers show no incumbent segment request
competing with the720p acquisition before the deadline. The correction therefore
removes the observed speculative contention, but is insufficient by itself.
At12.024seconds,720p is still metadataReady: its loaded interval is
298,000–318,010.667ms, the parked item is300,121ms and the moving incumbent is
312,125ms. Those terminal facts do not prove coverage before the admission cutoff.
Three cadence probes succeed; cadence success alone does not admit bufferReady.
All155 owned processes close with zero residuals.

A separate private diagnostic changes only the actor's normal manual-count
guards from15 to1 and uses the existing explicit native count1 channel. It keeps
normal Auto scoring, strict link pacing, zero burst, requested rungs and every
readiness/overlap bound. Auto first establishes1080p, then commits the required
720p at10Mb/s. The diagnostic completes1 manual and2 Auto changes with no errors
and a66.753ms maximum decoded-frame gap. It is not full qualification.
All149 owned processes close with zero residuals; the SDK closes first.

Bounded private snapshots preserve each existing gate's short-circuit order and
full numerical precision; only diagnostic values round to whole milliseconds.
The server's200-character detail limit is respected. Missing or unevaluated
checks remain unknown. Required720p has all earlier readiness gates true, while
its loaded future rendezvous is false: at2.377seconds its original target is
153,084ms, incumbent155,461ms and loaded range152,000–156,000ms. At5.554seconds,
incumbent158,638ms still needs coverage through161,638ms, beyond the160,000ms
loaded end. At5.761seconds the range reaches162,000ms and the incumbent is
158,845ms; the unchanged future-point predicate admits with6.239seconds of
physical overlap left. Neither voluntary-pressure guards nor a failed cadence
proof explain those measured false predicates.

The earlier failed capture includes three206 metadata reads of262,144bytes,
each taking443–460ms; two overlap acquisition of the next successor fragment.
A read-only audit during the new capture inspects16 actual cached720p fragments.
Each has one1,844–1,856byte moof; complete index metadata and the following mdat
header fit a1,980–1,992byte prefix. This audit is scoped to the100Mb/s mode-arm
720p artifact, not an identity-joined10Mb/s downstage transfer. It establishes
unnecessary metadata bytes, not a new qualification pass or readiness exception.

For the full campaigns, a fresh900.01-second fixture is stream-copied from the
preserved1,800-second source. Its SHA256 is
`8b85173c8a49a0e3ba5395c1449462868b3b3d3549572e498663d6f3a93370c9`.
Independent24-frame prefix and final-second comparisons match the original;
video/audio codec, raster and cadence are unchanged. Each new campaign must
measure its own complete output costs and finish all15 manual changes,5 Auto
changes and both actual3Mb/s downshift/recovery landings before EOF. The shorter
fixture saves preparation resources; truncation or missing receipts cannot pass.
No old cost or acceptance proof transfers to this fixture.

Full phone/TV qualification, formal adversarial review and the requested Fable
checkpoint remain open. No units have executed; the batched merge coordinator
owns final affected fast-lane execution after review.

### 10.315 — inspect bounded fragment metadata without speculative media bytes

Cadence inspection now begins with a4KiB unknown prefix. Once a box header
identifies a retained moof, the remaining metadata extent and one following
extended header determine the next read, capped at the existing256KiB window.
An incomplete header requests only its remaining8/16-byte header bytes. Media
payloads are skipped by their declared box extent rather than acquired for
inspection. Large or multiple moofs still use bounded adaptive continuation
instead of exhausting the request allowance on small reads.

The existing4MiB retained-index bound,64-request limit,16MiB unranged-response
limit, exact box tiling, Content-Range validation, terminal HTTP failures,
deadline and task cancellation are unchanged. The readiness, future-point,
runway, cadence scope and exposure policies are unchanged. No retries or feature
gates are introduced.

The regressions cover one4KiB206 request for a small index before a40MB media
payload, and adaptive completion of3MB/800KB moofs separated by two40MB virtual
media payloads without downloading those payloads. Both iOS and tvOS
build-for-testing targets compile the repair and regressions successfully;
no unit test executes. Physical qualification remains pending on the next
integrated Apple build240.


### 10.316 — measure acquisition-clock lag before changing prepared hints

The full Apple240 TV900 capture on `b6ba64703` completes all15 manual changes
but fails after the first Auto step. Required720p remains metadata-ready,480p
recovers, and the original Auto deadline expires. The maximum decoded-frame gap
is63.256ms. Actual cadence inspection now uses4KiB206 responses and completes
in207ms; smaller metadata reads alone do not resolve readiness. The SDK closes
and all187 owned backend processes close with zero residuals.

A separate private capture preserves the normal15 manual changes, strict fixed
links, zero burst, original scoring and every readiness/overlap bound. It reads
the actual start tag from the playlist response already being delivered; it
makes no additional media requests. Early buffer facts come from bounded
snapshots of the existing readiness polls. Identifiers and response ownership
joins remain on the qualification node; exported facts contain numbers and
fixed enums only.

For the actual required720p transfer at10Mb/s, the playlist advertises
`TIME-OFFSET=295.016,PRECISE=NO`; native preparation targets296.065seconds.
The1.049-second lag crosses the294/296-second fragment boundary. A precise
playlist/transfer join confirms both ends of the request belong to the10Mb/s
stage. Matching prior accepted control positions do not, by themselves, prove
which control exchange created the stage.

At3.464seconds the loaded interval is294.000–297.989seconds, short of the
original target's two-second runway. By4.311seconds, original-target runway and
all earlier evaluated admission predicates pass, but the loaded future point
still fails. At6.973seconds only927ms of allowable wall lead remains, below
the unchanged1,000ms minimum; the loaded end303.984seconds is2.054seconds short
of the required306.038seconds. Sufficient buffer geometry appears at8.254seconds,
after physical admission has expired. No observed row admits the720p successor.
Skipped predicates remain unknown. Cadence inspection is not admission evidence.

The diagnostic stops after a proven720p failure and a same-owner, healthy480p
recovery. It awards no second Auto credit or full qualification. The console
bridge and filter close with exit0, and all174 owned processes close with zero
residuals. TheTV and phone are released for other sessions.

The next repair binds response-scoped acquisition to the same captured native
film position used by the prepared item's original seek and readiness target.
It must retain the immutable rendition, full timeline, exact response owner,
final alignment, original deadlines and exposure proofs. No client retry or
feature gate is involved. Updated daemons register the implemented relay protocol in the existing
heartbeat transaction. A selected remote owner receives the optional hint only
when its capability belongs to its current heartbeat and committed in-process
membership. The lookup uses the local replicated database within the original
request deadline and makes no extra HTTP probe. Missing, stale, rolled-back or
unsupported claims retain the legacy wire shape and attachment hint. The
receiving owner applies the same response-scoped scalar-VOD transformation;
unknown fields are never sent blindly to an older strict relay decoder.

Server and native repairs are committed and compiled. The authored regressions
cover query preservation, invalid/zero offsets, immutable response ownership,
actual HTTP publication fences, atomic heartbeat registration and strict old/new
relay shapes. Both Apple app/test targets compile without unit execution. The
replicated-storage regression requires `make unit-core` or explicit
`--features hiqlite-store` when the coordinator runs it. Fresh native
qualification remains open. Skipping the earlier fragment is not yet a proven
repair. No units have executed. Formal adversarial
review starts only after qualification; the requested Fable checkpoint follows
that review and its fixes, before the batched merge coordinator's fast lane.

### 10.317 — acquire future media without moving the viewer's clock

The Apple 241 phone capture on `6dac64442` passes the original 15 manual and 5 Auto
changes, with a 76.441 ms maximum decoded-frame gap. Its separate 3 Mb/s series
stalls before any low-link landing. All 188 owned processes close with zero
residuals. The TV 241 full attempt measures its four output costs but the SDK
launch is refused because the device is asleep; it receives zero manual, Auto
or low-link credit. TV wake readiness remains pending.

An isolated private incumbent-hint experiment reduces the advisory forward
preference from 16 to 4 seconds while retaining the actual 16-second protection.
It does not cancel an already outstanding 2.137 MB incumbent body, which overlaps
the successor's acquisition for the six-second metadata window. A 480p successor
loads 104–108seconds while the incumbent reaches 111seconds; a later 360p successor
reaches metadata-ready but its loaded 114–126second interval trails the incumbent
at 127seconds when readiness expires. The observed media responses are 200; these
failures are not 503 refusals. The hint-only patch is rejected and is not part of
the public repair.

A separate private probe `f22185c5f` retains the captured viewer position as an
immutable observation and gives pressure-driven Auto acquisition its own bounded
future anchor. The response URL hint, initial hidden seek and loaded-media proof
use that same anchor. The visible incumbent continues at its own clock until
the final exact rendezvous; it is never paused, sought or advanced to the
acquisition position. Original owner, item, viewer-action and rate fences remain.
Unknown, paused, backward, unsafe-rate or infeasible end-of-title facts retain ordinary
acquisition. No feature switch is added.

The private probe records two actual low-link landings: 360p at 3 Mb/s and 1080p
recovery, with no errors and a 69.696 ms maximum decoded-frame gap. The 360p
acquisition anchor is six wall seconds ahead; its initial exact position is
124,076 ms and the final exact rendezvous is 125,976 ms. Independent typed landing
joins verify the actual offer, accepted wire acknowledgement, media ownership
and decoded frames. This is a focused diagnostic, not the original 15-manual/
5-Auto qualification, and it makes no largest-fitting-rung claim.

The public two-anchor repair is committed in `1eb39847a` for Apple 242;
exact final iOS/tvOS compilation and full qualification remain pending. The 77 authored regression
anchors (73 retained plus 4 for this repair) have not executed. Metadata 6 seconds,
readiness 12 seconds, reserve 4 seconds, minimum lead 1 second, runway 2 seconds and
100ms readiness polls are unchanged; final cadence, seek, decoded alignment,
clock matching and exposure proofs remain mandatory.

Fresh full phone/TV qualification on the final Apple 242 tree, final adversarial
review and the requested Fable checkpoint remain open. The earlier6dac full
series does not qualify changed242 code. Independent display/audio, Safari iOS
and the broader source/pressure matrix retain their existing limits. Units stay
deferred through review to the authorized batched merge coordinator.

### 10.318 — full Apple 242 low-link refusal and exhausted protection

The exact `32422998e` / Apple 242 phone capture passes the original 15 manual and
5 Auto changes with an 80.132 ms maximum decoded-frame gap and four fresh complete
output-cost proofs. The separate 3 Mb/s series then stalls with zero low-link
landings. The SDK/backend are closed; all 216 owned processes have zero residuals.
The complete campaign is not qualified.

The first 480p pressure attempt advances its acquisition anchor by 6,000 ms and
acquires the incumbent-buffer preference with 16.871 seconds of actual runway.
It fails the original six-second metadata bound. The next 360p attempt retains
ordinary acquisition, advancing by zero; its initial seek to 629,093 ms succeeds,
but the actual loaded interval is 628,000–639,989.333 ms at the twelve-second
readiness failure while the incumbent is at 639,866 ms with only 89.251 ms of
remaining runway. The interval does not supply the required future lead/runway.
The earlier focused successful 360p probe advanced acquisition by six seconds;
that diagnostic does not qualify this full capture.

All twelve captured refusals are HTTP 410 on the actual 360p successor; no 503
is observed. The first refusal occurs 11.526 seconds after the offer, before
the failed acknowledgement and native stall, with no preceding DELETE. The
recorded response code is `media_session_ended`; its body cause is unknown.
Existing cancellation metrics record one `incumbent_waiting` increment at the
first refusal and no expiry, ownership or intent-cancellation increments. An
accepted predecessor control exchange finishes one millisecond before that
refusal. The frozen actor does not preserve ordinary control demand/render-state
bodies, and the bounded server tail has no exact owner cancellation line; the
metric supports the incumbent-waiting explanation but does not reconstruct that
missing request body or prove an exact incarnation-level cause. Bridge teardown
follows the terminal failure and is not attributed as its cause.

Client pressure selection and server preparation-cancellation repairs are being
investigated against these preserved facts. Original deadlines, physical
protection and acceptance remain unchanged. Fresh full phone/TV qualification,
formal adversarial review and the requested Fable checkpoint remain open; no
unit bodies have executed.

### 10.319 — bounded severe-pressure acquisition and sealed cached recovery

Apple 243 keeps the existing severe-pressure classification and uses actual
contiguous incumbent runway and playback rate to choose the lowest measured
output peak only while the original metadata, overlap and reserve budget is
limited. Invalid or unknown facts, mild pressure, decoder recovery and ordinary
selection retain their prior ranking. Candidate identity, decoder, grade,
rejection and strictly lower-cost fences remain. Measured peak is a cost proxy;
it does not prove native startup latency. This emergency choice may select 360p
before the nominal largest fitting 480p; normal headroom policy still governs
subsequent upgrades. No deadline, readiness requirement or feature gate changes.

The server retains an already primed cached Auto recovery reader during an
accepted incumbent Waiting/Stalled control only when its private, durable
retained-output seal, exact live local response owner, original deadline and
current accepted quality intent all match. Canonical downward Auto and the
existing validated bounded manual-to-Auto bootstrap are the eligible purposes.
The reader is authority-only and has no producer children. Cold, remote, stale,
unknown, contended, voluntary and superseded work retains cancellation. Explicit
user cancellation remains authoritative. Waiting makes the decision without
awaiting Store or peer work; late proof publication cannot recreate a removed
registration, and a retained keeper's exact pending token is preserved.

The earlier Apple 242 full-series pass and low-link failure remain distinct
evidence in §10.318. Exact combined-source compilation, fresh full phone/TV
qualification, final adversarial review and Fable remain the next evidence.
Authored unit bodies remain deferred through reviews to batched merge. Safari
iOS automation, independent optical/audio measurements and the broader source
and pressure matrix remain explicit acceptance limits.

### 10.320 — Apple 243 pressure admission delay and TV launcher failure

The exact Apple 243 phone candidate passes all 15 manual and 5 Auto changes,
with all twenty typed landing predicates satisfied and a 64.396 ms maximum
decoded-frame gap. Its separate 3 Mb/s extension fails with a native stall and
zero low-link landings. Joined low-stage media responses are HTTP 200, and no
cancellation counter increases before cleanup. The previous HTTP 410 failure
does not recur in this run; this does not establish which retained-reader branch
was exercised because ordinary control demand bodies remain unmeasured.

The first 360p proposal starts with 12.986 seconds of actual contiguous runway,
below the unchanged 16-second future-acquisition protection. It consequently
uses the observed acquisition anchor, completes its exact initial seek in 6.134
seconds and exhausts the original 12-second readiness bound. The incumbent is
then beyond the successor's loaded interval. No failed landing receives credit.

Source diagnosis finds that completed-transfer pressure is evaluated only on a
five-second tick, while the latest transfer overwrites prior arrivals. The prior
7.657 Mb/s sample is only the first mild observation; the next 2.925 Mb/s sample
is severe and starts recovery too late. A repair to process distinct current-owner
completed receipts promptly is in progress. Severity thresholds, mild two-body
authority, cooldowns and physical acquisition protection are retained; no new
buffer-only authority or client HTTP retry is proposed.

Two TV attempts close without a healthy native baseline. The second completes
four fresh costs but its private launcher reads the install receipt from the
wrong directory and never launches the SDK. That one-line path is corrected and
offline startup-input checks pass. This is a harness failure, not native playback
qualification. Phone and TV supervisors close 226 and 165 owned processes
respectively with zero residuals; the earlier TV attempt closes 188 with zero.

The shared host records four OOM-counter increments. The bounded kernel window
contains a killed process whose role and birth are unmeasured. No exact CQ victim
is established, and the phone's low-link failure is not attributed to that event.
Sampled allocation and free-memory observations are not continuous peak proofs.
Fresh exact-source phone/TV acceptance, final adversarial review and Fable remain
open. Unit bodies executed: zero.


### 10.321 — prompt completed-transfer pressure in Apple 244

Apple 244 processes each distinct valid completed incumbent transfer at arrival.
Its bounded receipt ledger binds item, attempt, viewer epoch, session, candidate
and canonical origin. Actual viewer/item boundaries retire older completions;
invalid, stale, duplicate and out-of-order bodies cannot reset or renew pressure.
Two distinct mild bodies remain necessary, and the existing severe threshold is
unchanged. Missing catalog costs retain valid body/advisory evidence but authorize
no urgent pressure action. A pressure-only evaluation skips ordinary upgrade and
viewer-boundary replanning and does not consume their five-second schedule.
Cooldown, switch budget, candidate fences and original acquisition bounds remain.

The preserved Apple 243 severe body was reported while presenting and not stalled,
with 16.784 seconds of actual contiguous runway and age 4 ms. The periodic tick
uses that exact body 3.794 seconds later. Native selection-to-offer delay is a
further 1.159 seconds: the first accepted control says staging, and the next
request starts 1.051 seconds later and returns offered. The one-second staging
cadence is client-owned. Prompt evidence handling removes scheduling latency;
it does not guarantee that the later acquisition still has sixteen seconds of
protection. No reconstructed runway or runtime pass is claimed.

The iOS app and regression targets compile on the committed timing repair;
unit bodies remain unrun. Separate phone and TV QA products retain their prior
instrumentation overlays. Exact final artifact binding, focused timing capture,
fresh full native acceptance and final adversarial/Fable reviews remain open.

### 10.322 — completed Apple 244 decoded-output qualification

The committed candidate `f0afcf0a930f0b7008ac3873517cfaa976c696e1`
completes the original 900-second campaign on both physical clients. Each run
measures four fresh production costs, then performs 15 manual changes, five Auto
changes and the separate 3 Mb/s downshift followed by recovery at 25 Mb/s. All
22 landings on each client satisfy the sixteen typed offer, acknowledgment,
owner, wire and decoded-frame checks. No failed or diagnostic landing is counted.

| Client | Full-series maximum decoded gap | Low-series maximum decoded gap | Owned processes closed | Residual processes |
| --- | --- | --- | --- | --- |
| iPhone, Apple 244 | 62.878 ms | 65.330 ms | 186 | 0 |
| Apple TV, Apple 244 | 64.774 ms | 68.824 ms | 181 | 0 |

Both original actors finish with zero errors and exit zero. The separately
verified media-proxy refusal writer, closed journals and normal cleanup support
zero HTTP 503 and 410 refusals within the actors' known-session HLS GET scope.
Successful HTTP response journals are capped; their 200/206 counts do not prove
complete response totals. Non-media API statuses remain unmeasured. No new OOM
counter increment occurs during these runs. Resource samples do not prove a
continuous peak or identify the victims of earlier host OOM events.

These are decoded-output results using the preserved QA measurement overlays,
not independent optical or audio continuity evidence. Safari iOS remains
deferred, and the broader source, pressure and platform matrix remains open.
The earlier focused phone diagnostic earns no full-series credit. Both SDK
wrappers and backends are closed, their transient server runtimes are cleaned
up, and neither physical device remains reserved by this project.

### 10.323 — adversarial findings and Apple 245 correction

Three independent reviewers inspect the complete accumulated Rust, Apple and
integration batch after the 244 campaigns close. They identify five actionable
issues: the foreground-capacity watcher can cancel a cached recovery preserved
by an accepted waiting report; clock startup can accept a positive unloaded gap
through a telemetry tolerance; a cadence-disposal source assertion is stale;
the history catalog contains a missing source anchor; and six corrective commit
prefixes have more than one catalog owner.

The correction keeps cached recovery authority tied to the current accepted
wait and current registered owner, rather than exempting every cached reader.
Hidden clock startup requires strictly contiguous loaded media; ordinary
telemetry retains its existing tolerance. The cadence assertion checks actual
cancellation order, and catalog rows retain one owner per corrective commit.
No preparation deadline, pressure threshold, application HTTP retry or feature
gate is added or relaxed.

Independent checks of the corrections require a same-intent waiting heartbeat
and a delayed older HTTP continuation to preserve the current bounded keeper.
New intent revisions, non-waiting demand and owner movement still revoke it.
Supplementary catalog rows preserve each additional live source/test obligation
without claiming the primary corrective commit a second time.

Apple 245 identifies the corrected native source. Its compilation, exact-source
device qualification and independent review of the corrections remain pending.
The passing 244 results qualify their recorded source only. Unit bodies executed
remain zero; affected fast-lane units are deferred to final reviews and the
designated batched-merge session. Fable readiness is not yet claimed.


### 10.324 — physical Apple 245 evidence and complete rescue budgeting

Fresh build245 captures retain the original fixed-link, 900-second campaign.
The phone completes15 manual changes,5 Auto changes and both3→25Mb/s low-link
landings. All22 landings pass sixteen typed joins, with17,858 decoded frames,
66.693ms maximum decoded gap, zero errors and211 owned processes closed with
zero residuals. Its observer is deliberately stopped after the actual full and
low verdicts; the SDK returns1 rather than an expected signal exit. The original
controller verdict stays false. Completed playback measurements and owned
cleanup are accepted separately; normal SDK exit and the CLI cancellation reason
remain unproven. This is not optical/audio continuity evidence.

The TV completes the same15manual/5Auto main series at83.323ms maximum gap, but
its active1080p incumbent genuinely stalls during the separate3Mb/s phase.
Its20 main-series landings satisfy all sixteen joins. The failed full campaign
closes214 owned processes with zero residuals. The first rescue selects720p
with23.027seconds of sampled runway and22.692seconds at preparation. That
candidate receives HTTP200 media but fails the six-second metadata bound.
The later360p candidate acquires without a future headstart and remains behind
the moving incumbent; its final loaded interval lacks3.400seconds of required
future coverage. The later480p candidate also fails. These failed observations
remain preserved; no pass or server-refusal absence is inferred from them.

The severe-pressure acquisition budget previously counted a first metadata
failure plus a protected second attempt:6+12+4seconds. A first attempt can
instead become metadata-ready and consume its full twelve-second overlap.
Apple246 therefore budgets both full overlaps plus the unchanged reserve:
12+12+4seconds. Under the measured23-second case, existing severe authority
selects the cheapest measured compatible lower candidate while the original
sixteen-second future-acquisition protection can still hold. Ample runway and
non-severe evidence retain ordinary fitting-rung selection. This selection
budget is not a guarantee against control, queue or network latency.

No pressure threshold, candidate fence, cooldown, upgrade clock, metadata or
overlap deadline, loaded-range proof or reserve changes. No HTTP retry, feature
switch or relaxed acceptance is added. The actual-trace selector regression is
authored but unrun. Compilation and fresh exact-source native qualification are
pending. The external Fable package remains bound to the earlier ca00c3ed8
source; this follow-up must be supplied as a separate review delta. Nothing is
merged, and unit bodies remain deferred to the batched merge coordinator.


### 10.325 — preserve Pause intent through publication

The exact Apple 246 phone campaign passes all fifteen manual and five Auto
landings, including all sixteen typed joins per landing, with a maximum decoded
frame gap of 66.7594 ms. Its separate low-link campaign fails with a native
stall and no low-link landing. The first 360p successor reaches metadata and
buffer readiness, then refuses commit at `clock-anchor`; it does not fail the
old metadata-readiness stage. The exact frozen rendezvous and clock-gate inputs
are missing from that observer. A separate QA-only trace is being prepared;
no larger budget or weaker clock/runway proof is justified by these facts.

Two TV 246 attempts fail before the first manual landing. The first records one
predecessor 503 `response_state_changed` and eight successor 410s. The second
records eight successor 410s. The latter's bounded owner trace rules out an
initial-open drain race: startup finishes before the quality tap. A later
`issueSeek`, entered by the post-publication transport continuation, advances
the viewer epoch and creates another session while the manual prepared wait is
pending. The captured trace does not identify the initiating transport intent
or establish an audio/HDMI cause. The failed acknowledgements and diagnostic
connection closure occur after the server sessions have been superseded.

Source inspection exposes an independent correctness bug in that continuation:
Pause publishes its held intent but then can dispatch a pending seek, retry a
failed item or admit repair. A quality tap's presentation pin can therefore
become an unsolicited create while paused. Apple 247 returns after retaining
Pause's publication floor, preserving the pending destination and selection.
Only a later Play proceeds through the existing ownership fences to dispatch
that destination or admit repair. There is no HTTP retry or session-failure
mask, and no feature switch or acceptance relaxation.

The controlled controller regression holds the actual intent publisher, pauses
before a coalesced seek can dispatch, and waits for the actual publication and
seek tasks to settle. Pause must produce no seek or create and preserve its
pending target; a subsequent published Play dispatches it exactly once. Its
unit body is authored but unrun under the owner's deferred-test instruction.

The earlier full-series phone pass does not qualify Apple 247. The new source,
exact native acceptance and external review delta remain pending. All failures
and original false transport receipts are preserved, and independent optical
and audio continuity remain unmeasured. Nothing is merged.


### 10.326 — preserve bounded cached witnesses during lock contention

Fable's external source review identifies a major cached-recovery cancellation
bug: nonblocking lifecycle, session, control or reader lock contention was read
as definite invalidity by the foreground watcher. The corrected probes distinguish
unknown from definite false. Only an already sealed, unexpired accepted witness
survives unknown; unknown cannot mint or renew one. Cancellation, fence liveness,
accepted/preparation deadlines and the owner tombstone remain lock-free revocations.
Owner-epoch rollover, desired-intent changes and attachment invalidation clear
the shared atomic accepted fence and revoke lock-free. Only render-state snapshot
changes such as Playing remain behind the busy sessions table and become
observable when it unlocks; until then only the existing witness survives,
bounded by the earlier accepted/preparation deadline. A definite accepted-state failure still
beats an unknown reader probe.
No asynchronous wait is introduced under the preparation registry lock.

Apple 248 also requires zero positive-gap tolerance when acquiring the physical
incumbent buffer-preference lease. Ordinary runway telemetry retains its existing
0.25-second tolerance. The new real-controller regression covers the gap refusal,
contiguous admission, restoration and later-owner preference preservation.
An injected-fetch cadence regression covers the existing 64-request bound using
valid many-fragment media and a small successful control, without changing policy.

Three real-lock server regressions hold the actual session or reader table across
multiple watcher ticks under live capacity pressure. They require the successor
and pending token to survive, forbid renewal under contention, then require a
new accepted Rendering snapshot to cancel even while the reader table is busy.
All five regression bodies are authored and unrun. Pinned Rust all-targets
compilation passed before integration; exact committed-source compilation remains
required. The full Fable dispositions are in the companion review record.

The owner clarified that main-only app builds/installations apply to mobile apps.
iPhone and Android qualification therefore await an authorized main landing;
Apple TV compilation and qualification proceed on this correction. The prior
phone 247 clock diagnostic was safely stopped before READY/native launch, with
all 159 owned process identities absent and no playback acceptance credit.
The low-link clock refusal remains undiagnosed; no weakened deadline, runway,
reserve, ownership condition or client HTTP retry is introduced. Nothing merges.


### 10.327 — separate lease membership from protected-window continuity

Fable's follow-up review of Apple 248 (`53e0ef051`) finds no blocker in F1,
F2 or the cadence request-bound regression, but identifies a lease admission
risk: zero tolerance also rejects a playhead a few milliseconds outside the
first loaded range. Apple 249 separates playhead membership tolerance from
inter-range gap tolerance. The physical incumbent lease keeps the ordinary
0.25-second membership allowance while refusing every positive gap between
ranges inside its protected window. Clock-startup admission retains its prior
zero tolerance for both checks; ordinary telemetry keeps both defaults.

Product diagnostics identify a lease refusal by bounded reason and log an
acquisition/restoration through the existing surface channel. The server
foreground watcher identifies preserved unknown authority without creating or
renewing a witness. These observations do not change admission or scoring.
The comment at the incumbent-wait call site and redundant tombstone check are
corrected; the accepted-fence and acquisition-URL contexts accompany the next
review package. No HTTP retry, gate, deadline or buffer reserve is added.

The previous exact Apple 248 TV observer campaign completes 15 manual changes,
five actual Auto changes and both low-link landings. All 22 landings satisfy
16 typed checks, with zero campaign errors and a 64.504 ms maximum decoded gap.
The existing phone 247 clock observer separately completes the same series at
61.052 ms; it does not qualify Apple 248 or 249 mobile source. A follow-up read-only projection of the preserved TV client-log journal finds
22 lease acquisitions (60 to 16 seconds) and 22 successful restorations. This
proves delivered acquisition/restoration observations, not all invocations or
zero refusals: the old source did not emit refusal telemetry. No capture proves
execution of the F1 contention branch, or the S2 rounding case on hardware. The original
SDK wrappers remain false after intentional completed-capture stop/exit 1;
completed decoded measurements are accepted separately from normal SDK exit.
Owned app absence is a census, not a campaign-bound proof of clean app exit.
Server process births are independently absent (TV 168, phone 187). Optical,
audio and menu continuity remain unmeasured; old failed captures remain failed.

New source compilation and TV regression qualification remain pending. Unit
bodies are deferred to the final batched candidate and must each pass once;
only failures rerun. Only mobile builds intended for physical installation and
those installs require committed main source. Simulator/test-only mobile and
non-mobile TV work are exempt. Physical new-source iOS qualification remains
pending until an authorized main build. Nothing is merged or authorized to merge.


### 10.328 — prefer the range actually containing the playhead

Source inspection of the S2 tolerance split finds one new false refusal:
at playhead 10 seconds, ranges [0, 9.9] and [10, 40] make tolerant first-match
membership choose the earlier range. With strict gap tolerance it then returns
zero runway, despite 30 seconds of actual current coverage. Apple 250 first
selects an interval actually containing the playhead and only then falls back
to tolerant membership for timebase rounding. Ordinary 0.25-second joining
and zero-tolerance clock admission retain their behavior. A gap behind the
playhead cannot hide current coverage; a positive gap ahead still refuses
the physical preference lease.

The actual-controller regression now covers both cases: current coverage
acquires the 16-second preference and restores 60 seconds, while a gap ahead
keeps the original preference. Prior 5 ms rounding, internal gap, touching,
restoration and later-owner cases remain. Bodies are authored, not executed.

The superseded Apple 249 campaign r4 stopped before READY/native launch after
three cost proofs. All 161 process births are absent; no unit, resource or
media failure is inferred. Its earlier r3 completed all four costs but refused
production-idle admission before SDK; all 175 births are absent. A later census
measures production Plurx running, without recording the original combined
assertion operands. All three contacted validation owners deny TV use. The
owner authorized closing idle production Plurx; the next reviewed harness
performs exact identity-revalidated closure at READY and persists the original
idle operands before the unchanged assertion, within the same 65-second cutoff.
It changes neither product code nor scoring, and does not prove why the
production process reappeared. No previous false or stopped receipt is rewritten.

Apple 249 compilation and exact-source proof remain valid for that historical
tree. Apple 250 compilation and physical TV qualification are pending. New
physical mobile builds/installations await authorized committed main source.
The final unit lane remains deferred to the batched integrated candidate;
nothing is merged or authorized to merge. Canonical acceptance remains partial.


### 10.329 — close the Apple250 re-review follow-ups

Fable re-reviewed exact Apple250 source and its TV evidence and found no blocker
in the correction delta. The TV250 observer completed 15 manual, five actual
Auto and two low-link transitions: 22 landings with 16 typed checks each, zero
reported errors and a 67.0887 ms maximum decoded gap. All 199 recorded backend
births are absent. Original SDK wrapper false/exit1 after intentional completed
stop remains preserved; completed decoded measurements are adjudicated separately.
This does not prove shipping-binary, optical, audio or menu continuity.

Apple251 addresses the two low-severity follow-ups without restarting hardware
or full review. R1 chooses the membership-qualified fallback with greatest upper
bound when no interval actually contains the clock. At playhead10 with ranges
[9.8,9.95] and [10.02,40], the future rounding-qualified range yields30 seconds;
it does not join a positive gap inside the protected window. The existing actual
controller regression covers this admission and restoration to60.

For P1, zero forward buffering means AVFoundation automatic, not a smaller
explicit budget. An automatic incumbent may take the same16-second lease only
when existing contiguous runway covers the unchanged overlap and reserve.
Cleanup restores zero only while the captured item still has the lease hint;
a later owner's preference remains untouched. Explicit positive preferences at
or below the protected reserve remain ineligible. Policy and actual-controller
regressions cover automatic acquisition/restoration, later ownership, insufficient
runway and a positive internal gap. No feature gate or HTTP retry is added.

S4 wording above now distinguishes lock-free atomic owner/intent/attachment
revocation from Playing snapshots hidden behind the sessions lock. The owner
has authorized final fast-lane units and merge directly; no batched merge session
exists. Each required test must pass once on the integrated candidate, with only
failures rerun. Compilation and final unit evidence are pending at this source
checkpoint. New physical mobile builds/installations remain main-only; no new
hardware campaign is requested or claimed for251.


The first final named-test pass finds two failures. The relay registration
regression exposes a production SQL binding bug: SQLite assigns named `$N`
slots by first appearance, while Hiqlite binds sequentially. Moving the `$1`
membership predicate before `$2` owner restores the original intended proof
without weakening membership, heartbeat, owner or expiry requirements. The
existing atomic-registration/rollback/expiry regression covers this correction.
The Pause regression's fixture uses unsupported legacy `direct` instead of
actual wire `direct_play`, entering transcode before the transport sequence.
Correcting that fixture and asserting no initial create isolates the intended
Pause/Play behavior; production Pause code is unchanged. The 60 successful
Apple methods remain retained; only failed cases are due for rerun, and the
38 server anchors have not executed yet. No full suite, review or hardware
campaign is restarted. Final source, per-test and fast-lane receipts belong
to the promotion record rather than a new hardware claim.


The resumed exact bd0 Rust run completes39 named cases:35 pass, four fail in
fixture setup. Two purpose tests supply a non-UUID incarnation to the real
eligible-route validator and never reach their target assertions; they now use
a valid canonical UUID. The manual-to-Auto fixture starts its incumbent at360p
and requires the ordinary720p cold-start control to be a real upgrade before
asserting the360p bootstrap ceiling. It no longer assumes an unmeasured1080p
software production proof, and still checks canonical identity, upgrade catalog,
audio authority and rolling-media refusal. Private-output control16 reserves
64MiB while an incumbent already occupies the shared retention budget; its test
budget now allows128MiB for coexistence. Ordinary completed caching remains zero
and the zero-output-budget refusal control is unchanged. These are test-only
repairs; production admission and authority stay unchanged. Retain35 passed Rust
cases and61 Apple passes; rerun only the four failed cases before final fast lane.

### 10.330 — Apple Auto on an original the title has never been encoded from (2026-10-17)

The shipping Apple build 252 (`89d790d2e`) ran the native 100/10/25/10/25/3/25
Mb/s link protocol on a real library title rather than the qualification
fixture: Agent Zero, a 1080p H.264 library title delivered as an original the server
costs at 28.8 Mb/s, on an iPhone 17 Pro Max and an iPad Pro behind the
shaping proxy. Both devices
passed 15 of 15 manual 720p/480p changes with no interruption. Auto on both
held the remux through the whole 10 Mb/s stage (8.69 Mb/s delivered, no
offer, no `auto_quality_recovery`), kept draining through the 25 Mb/s stage
(24.1 Mb/s delivered, below the title), stalled for 12.3 s, reopened the
same delivery at 1080p and failed with "The video took too long to prepare"
after the 15-second item readiness bound. Server placement, relay and the
one `control_rate_limited` 429 per device were not on the failing path.

Four Apple decision points were wrong, and issue #1153 corrects each at its
own site with a test that rejects the old line:

- **Declared rung costs were discarded.** `measuredCostCatalog` replaced
  every candidate's peak and average with a complete full-mux measurement
  or nothing. The qualified campaigns in §10.291 and §10.322 passed because
  they measured four whole-title outputs first; a library title has none,
  so every encode rung was uncosted and `autoRecoveryCandidate` had nothing
  it may choose for a link cause (§10.305). The catalog the server sends
  already declares a cost for every encode rung: `peak_bps` is
  `vbv_maxrate_bps` plus the audio budget
  (`crates/plurxd/src/transcode/manager/candidates.rs`, the encode
  candidate), and that is exactly the figure the continuous family
  publishes as `sustained_bps` — `continuous_sustained_bps` in
  `crates/plurxd/src/vodencode.rs` returns `vbv_maxrate_bps` for video and
  the configured rate for the soundtrack, "the same figure the candidate
  catalog advertises for the encode route" — which the web
  (`continuous-quality.js`, `sustained_bps ?? peak_bps`) and Android
  (`ContinuousEnrollment.kt`, `continuousLinkRate`) cost a rung by when no
  measurement exists (#985). The catalog's `average_bps` is the encoder's
  nominal target below it and is not a link cost on any client. For an
  original the catalog declares the source rate as `average_bps` and no
  peak. `autoCostedCatalog` keeps the declared figures and lets a unique
  complete measurement replace them, and `autoDeclaredCostBps` is the one
  cost every Auto path weighs a candidate by. The thirty-second cost
  refresh the client ran for the whole session was the symptom: at least
  one rung never acquired a measured cost. The refresh stays: a complete
  measurement is the exact cost and replaces the declared one, so the
  bounded fetch keeps looking for it while a rung is unmeasured.
- **The original was costed only by a fresh body, and pressure on it waited
  for the runway.** `autoDownsideCostBps` costed a remux or original from a
  body of its own session less than ten seconds old, and the tick admitted
  pressure on an uncosted incumbent only under ten seconds of runway. The
  declared source rate is the title's sustained cost whether or not a body
  has just completed, a body stands in only when the server declared no
  rate, and a severe link or two mild bodies is pressure whatever the
  runway. §10.321's "missing catalog costs authorize no urgent pressure
  action" described the unmeasured catalog this closes.
- **Completed-body evidence expired at ten seconds.** A 40 MB remux object
  takes 37 s to cross a 9 Mb/s link, so the link was proven for ten seconds
  in every thirty-seven, and at the stall there was no link evidence at
  all: the recovery found no cause and `retrySameDeliveryAfterStall`
  reopened the rung the link had just proved it could not carry — §10.305's
  held failing rung, in the Apple stall path. A body now stays evidence
  for max(10 s, the time it took to arrive) or until a newer body on the
  same item supersedes it, in the pressure classifier, the Auto tick and
  the stall path, which read the incumbent's link through one helper.
- **A stopped film clock was never sampled.** The surface presenter's
  evidence sampler is AVPlayer's periodic observer, which stops firing with
  the film clock; its last sample over a still-moving clock said
  `presenting`, and every `media_waiting` the 500 ms presenter clock raised
  was retired in the same reduce by that stale evidence — thirty-one
  raise/clear pairs a millisecond apart and no Buffering surface for twelve
  seconds. Once the observer has been silent for one interval the
  presenter's clock takes the same sample through the same sampler, so the
  stationary position reads as not presenting and the wait is kept. The
  evidence remains the position delta of surface contract §3.4; no
  transport status is read.

**Review round (PR #1156).** The adversarial review found that the first
cut costed only the downshift. The voluntary upgrade still admitted any
unmeasured original on `link > 0` through the bounded trial, and the
display picker prefers an original, so Auto would have climbed back into
the 28.8 Mb/s original about a minute after fleeing it, at 25 Mb/s; the
viewer-boundary re-plan did the same. Every path now costs through
`autoDeclaredCostBps`: a declared original needs the same 1.8× headroom
every costed rung needs to be fitting (`autoUpgradeCandidate`,
`autoBoundaryOriginalCandidate`), the staged successor must prove that
same headroom before it commits, and the bounded trial remains only for an
original the server declared no rate for. From an original, the encode
rung of the same geometry is a lower rung too — it costs less, which is
what a link cause is about — and `autoRecoveryCandidate` admits it when its
cost is known to be below the incumbent's, so a 25 Mb/s link keeps 1080p
on the 12 Mb/s encode rather than dropping to 720p. The pressure and stall
decisions are now functions of their evidence (`autoLinkPressureVerdict`,
`autoStallRecoveryVerdict`) and the presenter's clock beat is
`surfaceClockTick`, so the regressions exercise the decision a completed
body and a runway produce, and a controller whose film clock stopped,
rather than the text of the tick.

Not changed here, and recorded: a body still arrives only when it
completes, so a link that collapses mid-body is seen when that body ends;
the native protocol's 25 Mb/s "recovery" stage is below this title's rate
and cannot recover a remux, which the fixture's 1080p encode rung never
exposed; and after the failure view the harness's centre taps pressed Try
Again, which explains the later evidence rows on the iPad and nothing
before the failure.

**Apple 260 continuation, 2026-10-17.** The 100/10/25/10/25 Mb/s stages
step down to 720p without reported interruptions, but the later acquisition
campaign fails. The first six-second metadata timeout precedes the 3 Mb/s
cliff and occurs at 25 Mb/s; the second occurs after it. `item=unreported`
means there was no item error to report, not a decoder error. The
[remaining investigation](APPLE-AUTO-LOW-LINK-IMPLEMENTATION.md) preserves
the timeline, the installed-method label repair and its focused tests.
The shipping proxy harness is suspended after the iPad/server-picker and
TV/sign-in incident. Paul reports that neither screen can be escaped; this
is an open product bug. No new physical launch or passing acquisition
campaign is claimed. Harness commit `622141077` is confirmed pushed.


### 10.331 Firefox acceptance, session safety and isolated native startup — October 17

Exact `89d790d2e` completed its retained Firefox 158.0 campaign on `lab4` at
22:42 EDT: fifteen manual changes and five actual Auto transitions
(1080→720→1080→720→1080) at 100/10/25/10/25 Mb/s. All 5,906 tracked source
blobs match the baseline, including the qualification harness. The
[sanitized source-bound receipt](evidence/cq-firefox-20261017.json) preserves
executable, fixture, harness and browser hashes. Maximum mixed video and
callback gap is 99.36 ms; p95 video is 84.1 ms and callback 84.08 ms. Four
dropped frames remain recorded. One session and player serve the campaign,
with zero wait/reopen events, stalls or hitches. The earlier `lab3` campaign
remains invalid; no failed receipt is relabelled as a pass.

Owned browser CPUs and daemon/encoder CPUs were disjoint. All 880 supervisor
samples retain foreign activity; no exclusive CPU reservation is claimed.
The headless result proves the existing browser video oracle under unchanged
thresholds, without an independent display or audio-render oracle. The raw
private archive verifies all 18 retained files and has SHA-256
`991a0af00b532fe679ab733cbed700b1122614b1cfb8ebfc2d65df1538c85351`.
The old Firefox lab is removed after a zero-owned-process census; baseline
binary, ffprobe and fixture remain in a separate owned native lab.

The acquisition follow-up source repairs saved-session instance/generation ownership,
installed Auto candidate binding and stale named-successor rejection. The
selected six-suite iOS run passes 58 cases; the separate unsupported-PiP
attachment regression passes and eight shaping contracts pass. The PiP loop
was reproduced in a disposable simulator: repeated support publication
invalidated SwiftUI at 100% CPU before playback startup could run. Settling
same-layer unsupported attachment starts playback, but the first MP4 route
is direct and bypasses shaping. It provides no link-pressure or successor
acceptance. The preserved comparison baseline is `06235b181` plus that PiP
repair; controlled HLS baseline/candidate evidence remains pending.

Paul confirmed disabling authentication-free automation mode on October 17.
The physical sign-in incident's triggering request and the reported UI trap
remain unconfirmed. Physical proxy launches stay suspended; no new physical
pass, main merge or installation is claimed. The
[current Apple investigation](APPLE-AUTO-LOW-LINK-IMPLEMENTATION.md) owns
remaining evidence and promotion prerequisites.


**Integrated local evidence.** After current main integration, 64 selected
player cases, 15 authentication/home cases and one disposable iPad recovery
UI case pass; exact integrated iOS/tvOS builds and iOS Release compilation
also pass. Both TV recovery journeys pass, including native focus and saved-session Retry. The integrated player
result is `/tmp/cq-main-integrated-player.xcresult`; earlier passing evidence
and failures remain retained. The interim AAC/DTS HLS runs are invalid: a
diagnostic daemon restart dropped the bound FFprobe environment, and named
candidate creation refused the unavailable parser identity before successor
attachment. This is a lab failure, with no app-regression attribution. The
corrected lab must pass a named-candidate-bound normal create before a link
schedule. Physical incident request, valid HLS acquisition acceptance and
promotion remain unconfirmed.

Request traces distinguish upstream headers from body consumption:
`headers_at_ms` observes headers, while `first_byte_at_ms` and
`upstream_end_at_ms` observe consumption inside a backpressured pump rather
than raw network arrival. Downstream completion includes local shaping;
these timestamps alone cannot assign upstream production/network delay.

### 10.332 Apple 262 exact-source checks and bounded native evidence — October 18

**Pre-promotion checkpoint — 2026-10-18.** PR #1156 owns later exact
qualification, landing and installation receipts. Source/development facts
below remain scoped facts after landing; this checkpoint is not that receipt.

Tasks #1179/#1183 pass eight-job gates 5423/5433 on `f29ea145b` / Apple 263
and `9a2b6312` / Apple 264. Task #1186 merged `df4d51e36` after gate 5438 on
`7f21f7428`. Its unchanged production web source `5a7b41928` passes 104/104
structural captures: 300 existing DOM deltas, zero existing focus/request
drift and 26 new Meridian route/viewport captures. This is not media evidence.

Task #1187 merged `1452a6c6d`, tree `369959827`, after all eight development
jobs passed in run 5441/internal 5467 on `27da0cde`. Rust source `35f237c5`
passes 66 focused cases: 39 core, 21 contract and six daemon, covering 56 retained
failing case IDs plus ten compiled instances of four new test definitions.
Per-case logs/manifests, formatting, Clippy, catalog and normal hooks retain
source attribution. Source audits and schema refusal guards remain intact;
these focused/development passes are not qualification.

**Merged repair tasks.** Each of #1188–#1191 passed all eight first-attempt
Effort development gate jobs before merging:

| Task | Source-bound development record |
|---|---|
| #1188 · CI media transport | Tested `04672473`, gate 5444/internal 5470; merged `b5d286f00`, same tree `0cb0ac80`. Six archive regressions and the existing publication-contract regression pass; full actual-tar preservation passes. |
| #1189 · daemon/integration fixtures | Merged `200c534de`; exact source, focused outcomes and eight-job gate are retained by the task PR. |
| #1190 · broker admission clock | Merged `4cee6f0f6`; fixed-time admission boundary and original revoke regression pass without changing production wire guards. |
| #1191 · restore endpoint acquisition | Merged `ba9a08ecb`; five focused hiqlite cases pass on the intended base, with formatting/Clippy; pre-acquisition retries cannot conceal later failure. |
| #1192 · remaining daemon fixtures | Merged `ccb69ba02` (tree `4ccc473f3`); all eight first-attempt jobs passed in gate 5486/UI 5460 on `dbb6f27f`; 13 Mac/14 Linux focused passes and two CI contracts. |
| Source fixture body budget | PR #1156 owns subsequent task gate/merge and qualification/landing/install receipts |

**Terminal full qualification.** Run 5447/internal 5473 has all 41 jobs
terminal: 17 successful, six failed, 18 skipped; no qualification receipt. Its 48
named Rust failures comprise one core, one broker and 46 daemon. Source accounts
for 39 daemon cases (27 actor/12 HTTP). The failed Rust run takes 88 min 50 s; the
two following serial FFmpeg checks never run. Original run 5436/internal 5462
on `5a7b41928` remains failed: 39 named Rust failures, 20 Store-lane failures
and 3,440 announced daemon cases without outcomes at 60 minutes. Lane counts
are not a unique-failure union. Both old amd64 builds complete but their
second media export reaches 90 minutes, repeating another host's failure.

**Controlled transport evidence.** Two local exports reach 120-second
inactivity bounds; tar completes in 6.9 s/8.4 s. The matched explicit
attestation/metadata probe completes metadata. Both raw tars have SHA256
`af0309e6b83979db3bc3831f7868d954349abaa1aa811313edf4b307f26192cd`:
1,456,936,448 bytes, 38,755 members (4,607 directories/34,148 regular files),
1,428,110,983 expanded bytes and no links. Partial local output is not equal.
Reviewed validator `f212f2cd` validates full headers/payload/link graph/modes
before fresh atomic publication; actual extraction has zero preservation
deltas, manifest `59a9aabeb95abf0038c7fe114d6ea4d1a8375eb9313e0bc6a4963f70f8217543`.
Only second CI media output uses tar; binary/publication local exports,
producer, assembler, context and smoke assertions remain unchanged.

**Source fixture scheduling.** Mac compilation passes;
Linux 4eee020e4 passes pinned Rust 1.97.1 check, Clippy, compilation and all 40 cases (40 test threads, four-body limit; zero ignored). Mac initially passes 39/40; the one failed HDR-to-SDR
case passes separately on the same binary using existing `ffmpeg-full` with
`zscale`, absent from the original Homebrew FFmpeg. Both failed attempts
remain failed; no fresh 40/40 Mac result is inferred. A four-body permit is acquired
before Store/clock/proof setup and outside unchanged 120/330-second wrappers;
nested Receiver/Source transfers one permit through explicit shutdown.
Within-body concurrency, assertions, deadlines and production guards remain.
Same-binary `6989` experiments show concurrency sensitivity, not the historical
CI cause. RAII on panic does not guarantee four physical Stores or complete
asynchronous cleanup. The check-job envelope is 120 minutes; passing full-suite
duration remains unmeasured. Store/WAL limits are unchanged by that hunk.

Probe limits: the earlier two-CPU attempt expires before export; isolated
source omits `.git` and uses another provenance URN. Internal BuildKit cause
is unconfirmed. Monitoring and bounded cleanup have separate deadlines; the
original Python optimization environment is unknown, with later explicit-zero
revalidation. None of these results supplies a full package/runtime smoke pass.

The physical quality and focused 79-unit checkpoint remains
`ef33cc71cf89da900883d7ad5d2af5336aecffbc`, tree
`0e84329578724a069103cd93fac873b38e651afe`, Apple **262**, with main
`efaf89152` integrated. Eight quality/authentication source modules remain
byte-identical; the later 264 changes concern native navigation ownership and
its inventories. These observations are not relabelled as physical 264 output.

**Apple 264 follow-up.** The first full preflight found a stale continuation
name, two omitted native journeys and Meridian input registrations. Their
focused contracts pass without weakening assertions. The unchanged native
panel journey then exposed account reset clearing the persistent layout
capability: its still-visible opener was absent from the return order, so
Back selected library content. A bounded trace ruled out late physical input.
Reset now preserves the layout capability while removing account actions,
orders, routes, presentations and focus authority. The hosting controller
follows only the current explicit opener request. The new reset regression
fails before the correction and passes after; existing reset security still
passes. Four unique focused native cases pass across their retained source
checkpoints. The unchanged native Back/source/primary journey passes 1/1 in
133.884 s on clean `3534fec33`; final task `9a2b6312` changes only its history
mapping. All temporary probes are removed; failed/partial and passing bundles
remain archived with explicit provenance. The owned simulator is deleted.
This validates navigation behavior, not independent display/audio continuity.

**Exact local evidence.** The final combined unit result is **79/79**:
64 playback/binding/coordinator/PiP cases and 15 authentication/Home cases.
Three recovery UI journeys pass across focused reruns: one iPad and two TV
journeys, including native focus and saved-session Retry. The first iPad
attempt could not compile because its target omitted the shared navigation
helper; registration fixes it. The first TV bundle preserves a passing
saved-session case and a new case whose obsolete TabBar assertion failed
after Home was visibly focused. Its corrected semantic selector passes on a
focused rerun. Whole bundles preserve both failures and screenshots.

Integrated iOS/tvOS and iOS Release compilation pass. Paperwork is 14/14
against main `efaf89152`; formatting/Clippy/catalog lint and 95 served-script
syntax checks pass. The explicit committed-source archive and final
`cq262-focused-units.xcresult` have verified private SHA256 manifests. These
results remain development evidence rather than a passed promotion gate.

**Causal simulator comparison.** A valid bound-FFprobe setup proves normal
named-candidate creation before shaping. Baseline `06235b181` plus the PiP
startup repair reproduces a six-second voluntary-original preparation
failure with about 60 s of healthy 144p runway. Abandonment then reports
unnamed Auto, a new original is accepted with `automatic=false`, its next
preparation fails, fallback retires the healthy incumbent, HLS requests
receive HTTP 410, and playback fails. Fixed source `3a701ff14` retains named
144p through 90 s at 3 Mb/s and 79 s at 25 Mb/s, with zero stalls in 239
probes. The acquisition timeout's producer/network cause remains separate;
the reproduced fallback seam and its retention repair are established.
Earlier direct and missing-bound-FFprobe trials remain invalid.

**Physical scopes.** Apple 262 on the iPad reaches film position 598,677 ms in 294 SDK probes
through 1080p → 720p → 360p, zero reported stalls and zero black observations.
A 104 ms surface pair is still unclassified; independent display continuity
is unmeasured, so an uninterrupted-output verdict remains open. The shared-AAC
TV run reaches film position 488,356 ms in 240 probes through 1080p → 720p → 360p,
90 s at 3 Mb/s and recovery: zero sampled access stalls/black intervals, no unnamed
controls or HTTP 410s. Two 111 ms preparing indicators occur while presenting
at rate 1. The Info panel reports Transcode · 360p and 640×360; frame/audio/tap
continuity explicitly reads Not measured. The separate DTS-source E-AC-3 → AAC
VOD boundary is rejected as `prepared_output_unsupported` and remains a
distinct product finding, outside the first shared-AAC continuity family. Safari iOS awaits user
Web Inspector/Remote Automation settings after the XCTest automation gate;
it is neither skipped nor accepted.

Firefox retains its exact `89d790d2e` browser-video scope from §10.331. The
original physical sign-out request and reported navigation trap remain
unconfirmed. The [current investigation](APPLE-AUTO-LOW-LINK-IMPLEMENTATION.md)
owns the remaining physical classifications and promotion evidence.
