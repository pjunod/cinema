# Dolby Vision Level 5 as a caption placement hint on Apple

**Status:** open — design only, nothing built (P69, effort E-ABBC02BC14). It
follows P55, the Apple caption placement that landed in #2552. The slices in
§7 are the build order. An adversarial review on 2026-12-19 found 11 issues,
and all of them are addressed in this revision (§9).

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
- **Never weaker than the detector.** The detector keeps running all the time.
  A run that claims no bar, or a smaller bar than the detector's stable one,
  is not followed. A stable detector bar larger than the hint's is a
  contradiction (§6.3). Level 5 in real masters is often zero, or copied from
  another cut, so a hint that could suppress the detector would make
  placement worse than today.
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

- The pass switches from its bare Annex B pipe to the timestamped listing and
  payload pair that `transcode/vod_hdr10plus.rs::metadata_span_reads` already
  uses for HDR10+. The listing gives every picture's PTS, and the payload
  gives the RPU bytes, both without decoding. Both the levels record and the
  timeline come from the same RPUs.
- `plurx_dv_levels_v1` keeps its shape and meaning. The timeline is a second
  output of the job.
- A title whose levels record has no Level 5 gets no timeline (§4.1, `404`).

### 3.2 Reading Level 5 from each RPU

Move the Level 5 read out of `dv_m7_scoring.rs::active_offsets` into a shared
parser. The M7 scorer keeps its stricter wrapper unchanged. The hint uses
these rules:

- **Where Level 5 comes from.** Read it from the display-management data
  whenever `vdr_dm_metadata_present_flag` is set. `use_prev_vdr_rpu_flag` does
  not matter here: it reuses *mapping* (composer) data by `prev_vdr_rpu_id`,
  not DM data. The M7 scorer refuses it for its own reasons.
- **No DM metadata in an RPU:** that picture's area is *unknown*.
- **DM present without a Level 5 block, or a Level 5 block that is all
  zeros:** *unknown*. A zero block cannot be told apart from metadata that was
  left unset, and the M7 scorer's `[0; 4]` default is the wrong answer for a
  hint.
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
{start, end, area}
```

- `start` and `end` are integer PTS in the source stream's time base, which is
  stored once. This avoids millisecond rounding at frame boundaries (a
  23.976 fps frame lasts 41.708 ms).
- `area` is `{top, bottom, left, right}` as fractions of the display height
  and width, rounded to 1/10000, or `null` for unknown.

Adjacent pictures with equal areas merge into one run. The last run ends at
the last picture's PTS plus its duration. A typical film has tens of runs. A
film that changes aspect shot by shot has a few thousand, about 100 KB of
JSON before compression.

### 3.5 Storage and lifecycle

The timeline is stored as a durable node-local file under the data directory,
keyed by `(file_id, source_size, source_mtime)`. It is not kept in a
size-pruned cache such as the PGS overlay cache
(`crates/plurxd-media-core/src/pgs_overlay.rs`, which prunes by size), and it
is not a graft in the probe JSON, which every browse read carries. It must
never feed `DvTitleStats`, which is hashed into display-target identity (see
the `scan/dv_levels.rs` header).

- A new source generation makes the old file stale, and the levels job runs
  again under its usual dedupe key.
- A GET that misses, with no queued or running job for that generation,
  enqueues the levels job (the same dedupe key, so it cannot pile up) and
  answers `202`.
- A missing file whose levels record says Level 5 is present counts as a miss.
  This covers loss after a restore and keeps the endpoint answerable.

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
- `404` with a typed code when the file is not Dolby Vision
  (`not_dolby_vision`), has no usable Level 5 (`no_active_area`, which
  includes every run unknown or all-zero), or the levels job degraded to
  `unreadable` (`unreadable`).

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

Run times are source-stream PTS on **the same source timeline as the
`pgs-v1` overlay cue times**, the timeline whose value at player-local zero is
the session's `media_origin_ms`.

`rpu_reads` currently passes `ReportedOrigin(0)` and gets raw source
timestamps. The levels pass must use the same source clock as the producers
that define `media_origin_ms`. Slice 1 has to prove this with a fixture whose
video stream starts at a nonzero time. The fixture checks that the first and
**last** runs line up with PGS cue times and with `media_origin_ms` for both a
copy session and a transcode. Checking the last run as well catches a read
whose `-t` with `-copyts` cuts the tail.

Files with a nonzero video origin are already a known hazard (backlog: "Disk
conversion, preserve nonzero video origin"). The timeline must not add a
second offset convention.

## 5. Geometry guard

Every plurx delivery today shows the source's full displayed raster, scaled
uniformly: no production transcode path crops or pads. There is no new
decision field for this. On each sampled frame, the client compares the pixel
buffer's display size and aspect with `frame`, reusing the checks
`CaptionBars.measure` already makes (clean rect, aspect within 0.01). On a
mismatch, the hint is not applied for that frame. If a future pipeline crops,
the same comparison catches it.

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
`AVSynchronizedLayer` (`PlayerSurface.applyCaptionWindow`). The hint uses the
same mechanism, so boundaries are frame-synchronous, not driven by display
ticks:

- For each cue, compute its frame for each distinct hinted bottom inset that
  overlaps the cue's interval, plus the detector-driven frame. Each cue lasts
  seconds, so there are few distinct insets per cue.
- Add a discrete `CAKeyframeAnimation` on the cue layer's position, with
  `beginTime` in item time and keytimes at the run boundaries. A boundary in
  ticks converts to item time exactly, as `start · num / den − baseMs`.
- Bring **expansions** (the bar shrinks) forward by half a frame, so the
  first wider frame never shows a caption in the old bar. A **contraction**
  (the bar grows) waits until at least 1 s of its run remains, so a one-shot
  letterbox insert does not make captions jump down and back.
- While the timeline is untrusted or not yet confirmed, these animations are
  not installed, and placement is the detector's `setCaptionInset` path,
  exactly as today. A change in trust re-runs `applyCaptionWindow` for the
  current window.

### 6.3 Trust and the cross-check

The hint starts unconfirmed for each item:

1. **Confirmation.** The monitor samples decoded frames as it does now. In a
   run that claims a bar, it probes inside the claimed band, starting at least
   1% of the picture height away from the boundary so that soft matte edges
   and small offset errors don't count. It uses the detector's **bright**
   rule: at least 8 of 32 probes above `black + 18` (BGRA: `min(b, g, r) > 18`)
   in a row. If the band has no bright row for 0.5 s of sampled frames, the
   hint is confirmed and the animations are installed. A dark picture inside
   the band supports the hint.
2. **Contradiction** marks the timeline distrusted for the rest of the item
   and removes the animations. It is either of these:
   - bright rows inside a claimed band, sustained for 0.5 s; or
   - a stable detector bar (the 250 ms rule) larger than the hint's bottom for
     0.5 s.

   Forced or burned-in text inside the bar counts as bright. Captions then
   stay out of a bar that already holds text, which is also what the detector
   does.
3. **Probe unavailable.** If `measure` cannot read the frame (an unsupported
   pixel format, a clean-rect or aspect mismatch, or too small), the hint is
   not confirmed. Placement stays with the detector, which likewise reads
   nothing from such frames.
4. **Unknown runs** fall back to the detector for their span. The detector
   has kept running throughout, so its 250 ms evidence is already there.

`reset()` no longer writes an inset of 0 when the hint is confirmed. After a
seek or a change of video rect, it recomputes from the run at the new time,
while the detector restarts its own evidence. If the hint is not confirmed,
`reset()` behaves as it does today.

### 6.4 Fetching

Fetch the timeline when the item binds, through the file context and the
existing authenticated loader, with `If-None-Match`. Cache it in memory per
file for the life of the player, and cancel the request with the item. A
`202` or an error means detector-only placement for that item, and the
client asks again on the next bind.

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
| S1 | Shared Level 5 parser; timestamped levels pass; runs; durable store and re-queue on miss | Unit tests on RPUs built in-test from the published RPU syntax, with no third-party vectors: DM present with `use_prev` set, DM absent, missing block, zero block, duplicates. A B-frame (reordered) fixture. A 1088-coded conformance-window fixture. A nonzero-origin fixture tying the first and last runs to PGS cue times and `media_origin_ms`. A check that `plurx_dv_levels_v1` is unchanged on existing fixtures. |
| S2 | Endpoint with 200/202/304/404, cluster mirrors, resource kind, receiver `202`, `docs/API.md` | HTTP tests for each status, ETag and 304; enqueue-on-miss dedupe; mirror parity tests beside the overlay ones. |
| S3 | `CaptionInsets`, timeline fetch, trust and cross-check, synchronized-layer scheduling, shared-playback base, Playback Info row | `CaptionPlacementTests` additions with an injected timeline: animation keytimes equal run boundaries (half-frame lead on expansion), the 1 s contraction rule, confirmation and both kinds of contradiction, zero and unknown runs leaving the detector in charge, a probe-unavailable frame, `reset()` recomputing from the hint, and the detector path unchanged when there is no timeline. |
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
| 11 | `reset()` dropping captions | §6.3 |
