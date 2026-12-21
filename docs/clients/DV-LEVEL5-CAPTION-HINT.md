# Dolby Vision Level 5 as a caption placement hint on Apple

**Status:** open — building and qualifying. The levels pass (S1, #2730), active-area endpoint and sharing
mirror (S2, #2775), and source-clock origin correction (#2776) are on main.
This slice adds the Apple consumer (S3). The Profile 8.1 fixtures are ready
for S4 qualification on real decoded Dolby Vision frames with E-9DF17D04C0.
P69 (E-ABBC02BC14) follows the P55 Apple caption placement in #2552. The
slices in §7 give the build order. Section 9 records the adversarial reviews
and their resolutions.

## 1. Problem

Apple generated captions move into the letterbox when `CaptionBarMonitor`
(`clients/apple/Sources/CaptionBars.swift`) sees stable bars. It samples luma
in decoded frames, needs symmetric bars that hold for 250 ms, and withdraws
on a smaller margin, a discontinuity or a change to the video rect. It is
conservative by design, so it has three blind spots:

- **Late placement after a cut.** For the first 250 ms of every new
  letterboxed shot, captions stay inside the picture.
- **Dark scenes.** A night scene that fades to black at the bar edge is
  ambiguous, so the detector gives up the bar.
- **Late withdrawal on aspect changes.** On an IMAX-style expansion, the
  detector reacts only after it decodes and analyses a wider frame. That takes
  at least one display tick, so captions can sit over picture for a moment.

A Dolby Vision RPU can carry an ext-metadata Level 5 block: the active-area
offsets of the picture. That is exactly what the detector infers, and it can
be known ahead of time. AVPlayer decodes the RPU itself and gives the app none
of it, so the client cannot read Level 5 during playback.

## 2. Decision

The server extracts a Level 5 timeline from the source, stores it durably per
source generation, and serves it as a small sidecar keyed to source time. The
Apple client uses it only as a **hint**. A hint can make placement earlier,
but it never overrides what the picture shows:

- **Earlier placement.** When the hint claims a bar, and the decoded picture
  confirms that the claimed band holds no bright content (§6.3), captions use
  the bar from the run's first frame. They don't wait 250 ms, and a dark scene
  doesn't make them give up the bar.
- **Earlier withdrawal.** When the hint says the picture expands at a known
  time, captions leave the bar on that frame. The change is scheduled on the
  synchronized caption layer, not reacted to (§6.2).
- **Never over picture, never worse for long.** The detector keeps running
  all the time. A run that claims no bar, or a smaller bar than the detector's
  stable one, can only put captions in their default position inside the
  picture. A stable detector bar larger than the hint's is a contradiction,
  and the timeline is dropped for the item within about 0.75 s (§6.3).
  Level 5 in real masters is often zero, or copied from another cut, so the
  picture always keeps the last word.
- **No hint** (not Dolby Vision, no usable Level 5, not prepared yet, a fetch
  error, or a frame-geometry mismatch): behaviour is exactly as it is today.

Two alternatives were rejected:

- **Timed metadata in HLS** (ID3 or `EXT-X-DATERANGE`). The server emits no
  timed metadata today. That approach would tie the hint to HLS only, leaving
  out `stream.mp4` and direct play, and it would repeat the work in every
  session.
- **Replacing the detector.** Level 5 is absent from most files and
  unreliable in enough Dolby Vision files that the picture has to stay the
  authority.

## 3. Server: extracting the timeline

### 3.1 One read, inside the levels pass

The Dolby Vision levels pass (`DvLevelsScan`,
`crates/plurxd-media-core/src/source_probe/levels_work.rs`) already
stream-copies every RPU of each Dolby Vision title once. Today it keeps only
which levels occur. The timeline is built **in that same pass**, not in
another full read:

- The pass keeps **one ffmpeg process and one read of the source**. A `tee`
  muxer gives that process two outputs of the same stream copy: the Annex B
  payload on stdout, which the levels fold reads as before, and a `framecrc`
  listing on descriptor 7, which gives every packet's PTS, duration and
  size. It runs with `-copyts`, so the PTS are raw source PTS (§4.3).
  Neither output decodes anything.
  - Do not reuse `metadata_span_reads` as it is: it starts two separate reads
    of the input.
  - The listing's packet sizes cut the payload apart, as the HDR10+ reader
    does.
- `plurx_dv_levels_v1` keeps its shape and meaning. A test checks that the
  record is identical to today's on existing fixtures in everything but its
  `parser` field: the same `levels`, `rpus` and `unparsed` counts. The timeline is a second output of the job.
- **Backfill.** Bump the levels job's parser version so that titles already
  scanned get a timeline. Each Dolby Vision title in the library is then read
  once more. The cost is one stream-copy read per title, I/O-bound, under the
  usual background source budget. It is not done per GET.

### 3.2 Reading Level 5 from each RPU

Move the Level 5 read out of `dv_m7_scoring.rs::active_offsets` into a shared
parser. The M7 scorer keeps its stricter wrapper unchanged. The hint uses
these rules:

- **Where Level 5 comes from.** Read it from the display-management data
  whenever `vdr_dm_metadata_present_flag` is set. `use_prev_vdr_rpu_flag` does
  not matter here: it reuses *mapping* (composer) data by `prev_vdr_rpu_id`,
  not DM data. The M7 scorer refuses it for its own reasons.
- **No DM metadata in an RPU:** that picture's area is *unknown*.
- **DM present without a Level 5 block:** *unknown*. The M7 scorer's `[0; 4]`
  default is the wrong answer for a hint.
- **A Level 5 block that is all zeros:** stored as a zero area ("no bar").
  A zero block cannot be told apart from metadata that was left unset, so the
  client uses a zero area only to *withdraw* captions, never to keep them
  out of a bar the detector has confirmed (§6.2, §6.3). A title whose Level 5
  is zero or unknown everywhere gets `no_active_area`.
- **Malformed, oversized or duplicate Level 5 blocks:** unknown, and the
  diagnostics count them.
- **Order.** Parse in decode order, the order the RPUs arrive in, and give
  each picture its result. Only then sort pictures by PTS to build runs. A
  B-frame fixture tests this (§7).

### 3.3 Which raster the offsets refer to

Level 5 offsets count pixels from the edges of the **displayed** picture. The
denominator is therefore the probed display width and height (after any HEVC
conformance-window crop), not a padded coded size such as 1920×1088. A
fixture coded at 1088 lines with a conformance window tests this.

### 3.4 Runs

Store the timeline as runs:

```text
{start, end, step, area}
```

- `start` and `end` are integer raw source PTS in the source stream's time
  base, which is stored once. This avoids millisecond rounding at frame
  boundaries (a 23.976 fps frame lasts 41.708 ms).
- The body also stores `origin_us`, the container's format start time in
  microseconds from the probe document (`format.start_time`). A run's time
  on the source timeline of §4.3 is `start * num / den` seconds minus the
  origin.
- `step` is the smallest PTS step between consecutive pictures in the run. It
  is the frame duration the client needs for the expansion lead (§6.2), and
  it stays correct for variable frame rate.
- `area` is `{top, bottom, left, right}` as fractions of the display height
  and width, rounded to 1/10000, or `null` for unknown.

Adjacent pictures with equal areas merge into one run. The last run ends at
the last picture's PTS plus its duration. A typical film has tens of runs. A
film that changes aspect shot by shot has a few thousand, about 100 KB of
JSON before compression.

### 3.5 Storage and lifecycle

The outcome is a **replicated per-file table**, `dv_active_area`, keyed by
file id and stamped with the source size and mtime it was read from
(`crates/plurx-core/src/store/dv_active_area.rs`). The levels job writes its
row in its existing token-fenced publication, in the same transaction and
under the same conditions as the `plurx_dv_levels_v1` graft, so the row
lands exactly when the levels record does. It is not a node-local file
(another node would miss it, and a restore would lose it), not a
size-pruned cache such as the PGS overlay cache
(`crates/plurxd-media-core/src/pgs_overlay.rs`), and not a graft in the probe
JSON, which about 96 playback and detail paths parse whole. It must never
feed `DvTitleStats`, which is hashed into display-target identity (see the
`scan/dv_levels.rs` header).

- **Every job writes a durable outcome** for its generation:
  - `timeline`, with the runs;
  - `no_active_area`, when the title's Level 5 is zero or unknown
    everywhere;
  - `unreadable`, when the levels record is unreadable (no RPU, nothing
    parsable, or the read degraded after its attempt limit);
  - `too_variable`, when the timeline's JSON is over 256 KiB;
  - `refused`, when the levels were read but the packet listing, the
    timing, the frame size or the container origin cannot yield a
    trustworthy timeline. The levels record still stands. The refusal
    holds for this source, probe document and FFmpeg build; the warning
    log names the file and the reason. A changed source is read again.

  The endpoint answers from that outcome, so a title with no usable Level 5
  gets a stable `404`. It is never re-enqueued on every GET.
- A **miss** means there is no row, or the row's size or mtime differs from
  the file's. That happens for a new or changed source, or a title scanned
  before the backfill. A miss enqueues the levels job under its usual dedupe
  key (one per source generation), so requests cannot pile up, and answers
  `202`.
- A new source generation's publication replaces the old row. Removing a
  file deletes its row by trigger, together with its other per-file data,
  so no orphans are left.

## 4. Transport

### 4.1 Endpoint

`GET /api/v1/files/{id}/dv/active-area.json` (bearer):

```json
{
  "format": "dv-active-area-v1",
  "generation": "<content hash>",
  "frame": {"width": 3840, "height": 2160},
  "time_base": {"num": 1, "den": 24000},
  "runs": [
    {"start": 0, "end": 1950000, "area": {"top": 0.1204, "bottom": 0.1204, "left": 0, "right": 0}},
    {"start": 1950000, "end": 2316000, "area": null}
  ]
}
```

- `200` with the timeline. `ETag` is the generation, and `If-None-Match`
  gets `304`. The overlay handler sends an ETag but never answers `304`
  (`crates/plurxd-http/src/http/pgs_overlay.rs`), so this is new work in S2.
- `202` while the levels job is queued or running, or after a miss enqueued
  it (§3.5).
- `404` with a typed code read from the durable outcome: `no_active_area`
  (not Dolby Vision, or Level 5 zero or unknown everywhere), `unreadable`,
  `too_variable` or `refused` (§3.5).

### 4.2 Wiring

The endpoint mirrors the wiring of `subs/{index}/overlay.json`:

- The route and its class lists in `crates/plurxd-http/src/http/mod.rs`.
- The cluster mirrors in `crates/plurxd-http/src/http/shared_source_assets.rs`
  and `shared_receiver_assets.rs`, plus resource-kind parsing in
  `crates/plurx-core/src/sharing_resources.rs`. The receiver's asset client
  (`crates/plurxd-app/src/sharing_asset_client.rs`) must handle a `202` from
  the source.
- A row in `docs/API.md` with the error-code table.
- The Apple resource allowlist in
  `clients/apple/Sources/PlaybackFileContext.swift`: `path(_:)`, the query
  validator and `sharedAssetIndexIsCanonical`.

### 4.3 Time base

Run times are stored as **raw source-stream PTS** with the container's
format start (`origin_us`, §3.4) beside them. The endpoint serves them on
**the same source timeline as the `pgs-v1` overlay cue times**, `raw −
origin`, the timeline whose value at player-local zero is the session's
`media_origin_ms` (`copyrange/census.rs::project_media_origin_ms` subtracts
the same format start).

Raw PTS are stored because FFmpeg's own rebasing depends on what a command
maps. Without `-copyts`, and with `-copyts -start_at_zero`, it rebases MPEG-TS
on the start of the *mapped* streams: a video-only read of a TS whose audio
leads the video starts at 0, not at the video's offset from the container
start. A stored clock that is wrong would need another parser bump and a
library re-read to fix. A wrong conversion is fixed in the endpoint.

Slice 1 proves the stored clock with MKV and MPEG-TS fixtures whose audio
leads a delayed video: the first listed picture minus the origin is the
video's own start on the container clock, and the last one ends where the
video does (a read that cuts the tail fails). Slice 2, which serves the
conversion, proves end to end that the first and last runs line up with PGS
cue times and with `media_origin_ms` for both a copy session and a
transcode.

Files with a nonzero video origin are already a known hazard (backlog: "Disk
conversion, preserve nonzero video origin"). The timeline must not add a
second offset convention.

## 5. Geometry guard

Every plurx delivery today shows the source's full displayed raster, scaled
uniformly: no production transcode path crops or pads. There is no new
decision field for this. On each sampled frame, the client compares the pixel
buffer's display **aspect** with `frame`'s aspect, within 0.01, and checks
that the clean rect covers the whole buffer. These are the checks
`CaptionBars.measure` already makes. Size is not compared, because a
downscaled transcode is still the full raster. If they do not match, the hint
is not confirmed and any installed hint animations are removed. A future
cropping pipeline changes the aspect or the clean rect and is caught the same
way.

## 6. Apple client

### 6.1 Where things live

- `CaptionBarMonitor` stays the single arbiter of placement. It keeps running
  the detector, and it additionally owns the item's timeline, its trust state
  and the cross-check. No second monitor or watchdog is added.
- `PlayerSurface` replaces the scalar `captionInset` with
  `CaptionInsets {top, bottom}`. Only `bottom` affects placement today,
  because `CaptionPlacement.layout` reads only the bottom edge of `video`.
- The base for mapping times is `CaptionRenderWindow.baseMs`, the source time
  at item zero, **without** the subtitle offset. That offset delays cues; it
  does not move the picture. Shared playback has its own bases, so S3 has to
  thread the correct source base through `SharedPlayerController` and
  `SharedCaptionReadSession`. The latter uses `baseMs: 0` today, and that is
  wrong for a source timeline unless the shared stream starts at source zero.

### 6.2 Scheduling run boundaries on the synchronized layer

Cue visibility is already scheduled in item time on the caption
`AVSynchronizedLayer` (`PlayerSurface.applyCaptionWindow`). Each cue's
visibility animation uses `fillMode .removed`, so the layer's model values
show through outside it. The hint uses the same mechanism, so boundaries are
frame-synchronous, not driven by display ticks.

- **Model position stays the detector's.** `layoutCaptions` keeps writing
  each cue layer's model frame from the detector inset, as it does today.
  Anywhere no hint animation runs, the detector is in charge.
- **One animation per hinted run, clipped to the cue.** For each run with a
  known area that overlaps a cue's interval, add a discrete animation on the
  cue layer's position covering only that overlap, with `fillMode .removed`.
  Its value is the frame `CaptionPlacement.layout` gives for that run's
  bottom inset. Unknown runs get no animation, so the model (detector)
  position shows through.
- **Zero runs** get an animation at inset 0, which is inside the picture.
  Withdrawing is always safe, because it is today's default position.
- **Rebuilt on every layout pass.** The values are absolute layer coordinates,
  so they are rebuilt inside `layoutCaptions` from the same
  `CaptionPlacement.layout` results whenever the video rect, safe area,
  Playback Info clearance or Dynamic Type changes.
- **Installed and removed separately.** Hint animations are added and removed
  on the existing caption nodes by separate `installHintAnimations` and
  `removeHintAnimations` steps, never by re-running `applyCaptionWindow`.
  That function returns early for an unchanged window, and rebuilding the
  synchronized layer partway through a cue would make it flash.
- **Timing.** A boundary in ticks converts to item time exactly, as
  `start · num / den − baseMs`.
  - An **expansion** (the next run's bar is smaller) starts half the run's
    `step` early, so the first wider frame never shows a caption in the old
    bar. The outgoing run's animation ends at the same moment, so two
    position animations never overlap.
  - A **contraction** (the bar grows) gets an animation only for runs with at
    least 1 s left at the time the cue starts showing, so a one-shot letterbox
    insert does not make captions jump down and back.

### 6.3 Trust and the cross-check

The caption monitor requests uncompressed video-output formats supported by
its luma reader, including 10-bit YCbCr with wide color allowed. AVFoundation
can otherwise deliver lossless-compressed Dolby Vision buffers that the CPU
probe cannot sample. The analysis output is attached only while local
generated captions are shown. The player layer keeps its own rendering path.

The hint starts unconfirmed for each item and each (file, generation), and
no hint animations are installed. A rebind of the same item to the same
generation keeps its confirmation; a new item, a new file key or a new
generation starts over:

1. **Confirmation** needs two things in a run that claims a bar, within the
   same 0.5 s of sampled frames:
   - **Picture inside the claimed area.** At least one sampled frame has a
     bright row inside the claimed active area, within 5% of the picture
     height of the band edge.
   - **No picture in the band.** No sampled frame has a bright row inside
     the claimed band. Probing starts at least 1% of the height away from the
     boundary, so soft matte edges and small offset errors do not count.

   "Bright" is the detector's own rule: at least 8 of 32 probes above
   `black + 18` (BGRA: `min(b, g, r) > 18`). A black opening, such as studio
   logos, confirms nothing, because it has no picture inside the claimed
   area. Once confirmed, `installHintAnimations` runs.
2. **Contradiction** marks the generation distrusted for the life of the
   player, per (file, generation), in the player's timeline cache, and
   `removeHintAnimations` runs. A new item for the same file (a reopen seek,
   a quality switch, a repair, a prepared handoff) does not re-trust it; only
   a different generation is judged afresh. It is either of these:
   - bright rows inside a claimed band in at least 75% of the readable
     claimed-bar frames of the last 0.5 s of item time. Unknown and zero
     runs and unreadable frames neither add nor clear evidence, and a gap
     over 0.15 s only ages the window, so flickering picture in the band
     (fades, strobes, subtitles drawn into the matte) still counts; or
   - a stable detector bar (the 250 ms rule) larger than the hint's bottom by
     more than 1% of the picture height, zero runs included, for 0.5 s. The
     margin allows for the detector's row quantisation (`h / 192`) and for a
     correct Level 5 that sits a few rows inside the matte.

   The second rule means a wrong zero or too-small Level 5 costs at most about
   0.75 s with captions in their default position inside the picture. Captions
   never sit over picture. Forced or burned-in text inside the bar counts as
   bright, so captions stay out of a bar that already holds text, which is
   also what the detector does.

   Confirmation stays strict and contiguous (any band picture restarts it):
   a wrong confirmation puts captions over picture, a missed one only costs
   the detector's normal placement, so the asymmetry favours the leaky
   window for distrust only.
3. **Probe unavailable.** If `measure` cannot read the frame (an unsupported
   pixel format, a clean-rect or aspect mismatch, or too small), the hint is
   not confirmed. If it was confirmed, it is suspended: the animations are
   removed until frames are readable again. The detector likewise reads
   nothing from such frames.
4. **The detector never stops.** It keeps running while the hint is
   confirmed, so its 250 ms evidence is ready in unknown spans and after any
   distrust.

`reset()` still writes an inset of 0 after a seek or a change of video rect,
as it does today. Where a hint animation covers the new time it overrides the
model position, so a confirmed hint loses nothing. Elsewhere, the 0 keeps a
stale detector inset from showing in an unknown span while the detector
rebuilds its evidence.

### 6.4 Fetching

Fetch the timeline when the item binds, through the file context and the
existing authenticated loader, with `If-None-Match`. Cache it in memory per
file for the life of the player, and cancel the request with the item.

A bind adopts the cached copy at once and the request only revalidates it,
so the rebind after every seek keeps a confirmed hint. A `304` or an error
keeps the cached copy; a `200` replaces it, and trust starts over only when
its generation differs. A `202`, or an error with nothing cached, means
detector-only placement for that item, and the client asks again on the next
bind. A typed `404` is cached per file for the player and not asked again.

The client accepts a body up to the server's 256 KiB stored limit plus
32 KiB for the generation and envelope.

A hint needs a proved mapping from item time to source time. Direct play
and whole-title VOD start at source zero. In shared bounded playback, B
reports the origin committed by the Source muxer. Local rolling and prepared
responses can carry a requested start as their numeric `media_origin_ms`.
Those sessions use the luma detector for caption placement and keep using
the reported origin to align their cues.

### 6.5 Diagnostics and settings

- Playback Info gets one reporter row (P52 style): *Caption placement:
  Level 5 confirmed / detector / Level 5 distrusted*. Distrust events and the
  server's count of malformed Level 5 blocks go into the existing playback
  diagnostics.
- There is no switch. This is an internal correctness improvement to an
  existing feature (AGENTS.md, Developer tab rule).

## 7. Slices

| Slice | Content | Verification |
|---|---|---|
| S1 | Shared Level 5 parser; single-process timestamped levels pass; runs with `step`; durable outcomes (timeline and negative); parser-version backfill | Unit tests on RPUs built in-test from the published RPU syntax, with no third-party vectors: DM present with `use_prev` set, DM absent, missing block, zero block, duplicates. A B-frame (reordered) fixture. A 1088-coded conformance-window fixture. Nonzero-origin MKV and MPEG-TS fixtures pinning the stored raw clock and origin (§4.3). A check that `plurx_dv_levels_v1` is unchanged on existing fixtures. |
| S2 | Endpoint with 200/202/304/404, cluster mirrors, resource kind, receiver `202`, `docs/API.md` | HTTP tests for each status, ETag and 304; enqueue-on-miss dedupe; mirror parity tests beside the overlay ones. A nonzero-origin fixture tying the first and last served runs to PGS cue times and `media_origin_ms` for a copy session and a transcode (§4.3). |
| S3 | `CaptionInsets`, timeline fetch, trust and cross-check, synchronized-layer scheduling, shared-playback base, Playback Info row | `CaptionPlacementTests` additions with an injected timeline: animation keytimes equal run boundaries (half-frame lead on expansion), the 1 s contraction rule, confirmation and both kinds of contradiction, unknown runs leaving the detector in charge, zero runs withdrawing and then distrusting against a larger detector bar, a probe-unavailable frame, `reset()` recomputing from the hint, and the detector path unchanged when there is no timeline. |
| S4 | Real Dolby Vision verification | The simulator decodes no Dolby Vision frames. On a physical device, with E-9DF17D04C0: a Profile 8.1 title with known Level 5 changes (captions checked against the frame at each boundary), and a title with deliberately wrong Level 5 that must end up distrusted. |

S1 comes first: S2 serves what it stores. S3 can be written against a fixture
of S2's response. S4 needs device authorization.

## 8. Out of scope

- Linux embedded PGS and BT.2020/PQ palette authoring: P55.
- Server-side HDR subtitle burn: P54.
- Using Level 5 to move PGS bitmaps. Authored image coordinates stay the
  default, as P55 decided.
- Web and Android clients. The sidecar is client-neutral, and adopting it
  there is a later decision once the Apple path is proven.
- Dolby Vision sources not probed today (dual-track, AV1, ISO: P57). They get
  no timeline until P57 covers them.

## 9. Review record

An adversarial review on 2026-12-19, of the first draft at `9b5a61af5`, found
11 issues. Each one and where it is resolved:

| # | Finding | Resolution |
|---|---|---|
| 1 | A zero or too-small Level 5 suppressed the detector | §2, §3.2, §6.3: hint only places or withdraws earlier; zero means unknown; a larger detector bar is a contradiction |
| 2 | `use_prev_vdr_rpu_flag` misread; decode order | §3.2 |
| 3 | Monitor ticks cannot be frame-accurate | §6.2: scheduled on the synchronized layer |
| 4 | Millisecond rounding at run boundaries | §3.4: ticks and time base; §6.2: half-frame lead |
| 5 | Cross-check undefined or too sensitive | §6.3: bright rule, 1% margin, 0.5 s, probe-unavailable rule |
| 6 | A second whole-title read; cache eviction | §3.1, §3.5 |
| 7 | Wrong paths; missing wiring; no 304 | §3.5, §4.1, §4.2 |
| 8 | Client time base; tail cut | §4.3, §6.1 |
| 9 | Raster denominator | §3.3 |
| 10 | `picture_crop` protected nothing | §5: dropped, replaced by a per-frame check |
| 11 | `reset()` dropping captions | §6.3: per-run animations override the 0 in hinted spans; `reset()` keeps writing 0 (third round, nit 4) |

A re-review of the revision at `bf6c13d00` confirmed 1, 2, 4, 5, 7, 8, 9
and 11, and raised these:

| # | Finding | Resolution |
|---|---|---|
| 10b | Comparing size rejected downscaled transcodes | §5: compare aspect only |
| A | A whole-cue position animation hid the detector, and its absolute values went stale on relayout | §6.2: one animation per known run with `fillMode .removed`, rebuilt in `layoutCaptions` |
| B | Re-running `applyCaptionWindow` on a trust change does nothing | §6.2: separate install and remove steps |
| C | `metadata_span_reads` is two reads | §3.1: one process with two outputs; levels record byte-identical |
| D | Enqueue-on-miss could stall or loop; backfill unstated | §3.1 backfill by parser bump; §3.5 durable outcomes, including the negative ones |
| E | No frame duration for the half-frame lead | §3.4 `step` |
| F | A black opening confirmed a wrong hint | §6.3: confirmation needs picture inside the claimed area |

A third check of `1d66560cd` confirmed 10b and A–F and found no blocker or
major issue. Its four nits are applied: the levels record is identical except
for `parser` (§3.1); expansion animations hand over without overlap (§6.2);
the larger-bar contradiction has a 1% margin (§6.3); and `reset()` keeps
writing 0 (§6.3).

During S1 the storage of §3.5 changed (owner-reviewable decision
A-241442F7):

| Decision | Change |
|---|---|
| A-241442F7 | §3.5: the outcome is a replicated per-file table written in the levels job's fenced publication, not a node-local file |
| A-4F64626B | §3.4, §4.3: runs are stored as raw source PTS (`-copyts`) with the container start as `origin_us`; the endpoint serves `raw − origin`, and the end-to-end PGS and `media_origin_ms` fixture moves to S2 |
| A-15C075D3 | §3.5: a fifth outcome, `refused`, keeps the levels record when the listing, timing, frame size or origin cannot yield a timeline |

The S3 adversarial review (2026-12-20) took three decisions while the owner
was away, for review:

| Decision | Change |
|---|---|
| D1 | §6.3: distrust lasts for the player's life per (file, generation) in the timeline cache, not per player item |
| D2 | §6.3: the band contradiction is a leaky 75% window over the last 0.5 s of readable claimed-bar frames, not a contiguous 0.5 s; confirmation stays contiguous |
| D3 | §6.4: a hint only with a proved media origin (direct, whole-title VOD, or Shared Source's committed mux origin) |

