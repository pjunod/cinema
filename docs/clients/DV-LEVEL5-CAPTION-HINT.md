# Dolby Vision Level 5 as a caption placement hint on Apple

**Status:** open — design only, nothing built (P69, effort E-ABBC02BC14). It
follows P55, the Apple caption placement that landed in #2552. The slices in
§7 are the build order.

## 1. Problem

Apple generated captions move into the letterbox when
`CaptionBarMonitor` (`clients/apple/Sources/CaptionBars.swift`) sees stable
bars. It samples luma in decoded frames, needs symmetric bars that hold for
250 ms, and withdraws immediately on a smaller margin, a discontinuity or a
change to the video rect. The detector is conservative by design, so it has
three blind spots:

- **Late placement after a cut.** The first 250 ms of every new letterboxed
  shot keep captions inside the picture.
- **Dark scenes.** A night scene that fades to black at the bar edge looks
  ambiguous, and the detector gives up the bar.
- **Variable aspect.** For IMAX-style expansions the detector can only react.
  It withdraws on the first wider frame it decodes, which is one display tick
  late at best.

A Dolby Vision RPU can carry an ext-metadata Level 5 block. That block gives
the active-area offsets of every picture (left, top, right and bottom, in
coded pixels). This is the information the detector is trying to infer, and
it is exact to the frame. AVPlayer decodes the RPU itself and gives the app
none of it, so the client cannot read Level 5 during playback.

## 2. Decision

The server extracts a Level 5 timeline from the source once, stores it next to
the file's other probe facts, and serves it as a small sidecar keyed to source
time. The Apple client uses it as a **preferred, additive hint**. The luma
detector stays as both fallback and cross-check:

- **No timeline** (not Dolby Vision, no Level 5, not prepared yet, a fetch
  error, or a refused geometry): placement behaves exactly as it does today.
- **Timeline present and the decoded frame agrees:** captions follow Level 5
  frame-accurately, with no 250 ms delay after a cut and no dark-scene
  ambiguity.
- **Timeline contradicted by the picture:** the client stops trusting it for
  the rest of the item and falls back to the detector. Contradiction means
  bright content where Level 5 claims a bar (§6.2). Level 5 is often wrong in
  real masters: it is copied from another cut, or left at zero while the
  picture is letterboxed.

Two alternatives were rejected:

- **Timed metadata in HLS** (ID3 or `EXT-X-DATERANGE`). The server emits no
  timed metadata today. That approach would tie the hint to HLS sessions only,
  leaving out `stream.mp4` and direct play. It would also repeat the data in
  every session instead of preparing it once per file.
- **Replacing the detector.** Level 5 is absent from most HDR10 and SDR files,
  and it is wrong in enough Dolby Vision files that the client must keep a way
  to check it against the picture.

## 3. Server: extracting the timeline

### 3.1 Reading the RPUs

Read the RPUs with the existing whole-title RPU read,
`transcode/hdr10plus_scan.rs::rpu_reads`. It stream-copies the Dolby Vision
stream through `hevc_mp4toannexb,filter_units=pass_types=62` and writes a
`framecrc` listing that gives every source picture's PTS. Nothing is decoded.
That module already pairs pictures with their RPUs.

For each picture's RPU, parse the Level 5 block with a **shared** function
moved out of `dv_m7_scoring.rs::active_offsets`. The M7 scorer keeps calling
the shared function. Its refusals (oversized or malformed NALs, duplicate
Level 5 blocks) stay the same. Two cases get new meanings:

- `use_prev_vdr_rpu_flag`: the picture inherits the previous picture's
  offsets. That is what the flag means. The M7 scorer refuses such RPUs for a
  different reason (it needs fresh coefficients), and that refusal stays in
  the scorer.
- No DM metadata, or no Level 5 block: the picture's area is *unknown*, not
  "full raster". The M7 scorer's `[0; 4]` default is right for scoring and
  wrong for a hint. An unknown area makes the client fall back to the
  detector.

For a dual-track source (Profile 7 with the enhancement layer on a second
track), read the RPUs from the track that carries them. This is the same
pairing rule FEL composition uses (P56). P57 covers the source shapes that are
not probed today; those files simply get no timeline.

### 3.2 Compressing it into runs

Store the timeline as runs, not per-picture rows:
`{start_ms, end_ms, area}` in source milliseconds. `area` is one of:

- `{top, bottom, left, right}` as fractions of the coded height and width,
  rounded to 1/10000; or
- `null` for unknown.

Adjacent pictures with the same area merge into one run. The end of the last
run is the last picture's PTS plus its duration. A typical feature film has
tens of runs. A film that changes aspect per shot has a few thousand, about
100 KB of JSON uncompressed, and the format gzips well.

Fractions instead of pixels keep the timeline valid for every delivery that
scales the full coded raster: remux, copy, HDR10 or SDR conversion, and
downscaled transcodes. If plurx ever crops, the session decision must say so,
and the client then ignores the timeline (§5).

### 3.3 Where it is stored and when it runs

The timeline is a new background job beside `DvLevelsScan`
(`crates/plurxd-media-core/src/source_probe/levels_work.rs`):

- **Job:** `JobPayload::DvActiveAreaScan {file_id, source_size, source_mtime}`.
  It dedupes on the same key, uses the same source-budget claim, Yield and
  Retry settlements, and degrades to `unreadable` after the attempt limit.
- **Discovery:** a page scan for Dolby Vision files with no current timeline.
- **Storage:** an on-disk cache entry keyed by `(file_id, size, mtime)`, in
  the shape of the PGS overlay cache
  (`crates/plurxd-http/src/pgs_overlay.rs`). It is not a graft in the probe
  JSON, because the file probe should not carry a few thousand runs. It also
  must never feed `DvTitleStats`, which is hashed into display-target
  identity (see the `scan/dv_levels.rs` header).
- **Cost:** one stream-copy read of the video track, the same read the HDR10+
  scan does. It is I/O-bound and does no decoding.

## 4. Transport

### 4.1 Endpoint

`GET /api/v1/files/{id}/dv/active-area.json` (bearer):

```json
{
  "format": "dv-active-area-v1",
  "generation": "<content hash>",
  "coded": {"width": 3840, "height": 2160},
  "runs": [
    {"start_ms": 0, "end_ms": 81250, "area": {"top": 0.1204, "bottom": 0.1204, "left": 0, "right": 0}},
    {"start_ms": 81250, "end_ms": 96500, "area": {"top": 0, "bottom": 0, "left": 0, "right": 0}},
    {"start_ms": 96500, "end_ms": 97000, "area": null}
  ]
}
```

- `200` with the timeline; `ETag` is `generation`, so a client can revalidate
  cheaply.
- `202` while the scan is queued or running, with the same body shape as the
  PGS overlay's preparing response (`docs/API.md`). The client does not wait;
  it plays on the detector and may ask again on the next item.
- `404` with a typed code when the file is not Dolby Vision, carries no
  Level 5 anywhere, or the scan degraded to `unreadable`. A file whose RPUs
  have no Level 5 at all gets `404 no_active_area` instead of a timeline that
  is `null` everywhere.

### 4.2 Wiring

The endpoint needs the same wiring as `subs/{index}/overlay.json`:

- the route and its class lists in `crates/plurxd-http/src/http/mod.rs`;
- the cluster mirrors in `shared_source_assets.rs` and
  `shared_receiver_assets.rs`;
- a row in `docs/API.md`;
- the Apple resource allowlist in
  `clients/apple/Sources/PlaybackFileContext.swift` (`path(_:)` and the
  query validator).

### 4.3 Time base

Runs use the **same source timeline as the `pgs-v1` overlay manifest**, the
timeline whose value at player-local zero is the session's `media_origin_ms`.
The client maps run times to item time with the inverse it already uses for
PGS cues (`PGSOverlayWindow.itemTimeMs(sourceTimeMs:baseMs:)`):
`item_ms = source_ms - baseMs`.

The extractor must use the same clock as the producers that define
`media_origin_ms`. `rpu_reads` currently passes `ReportedOrigin(0)`, so its
PTS values are raw source timestamps. Slice 1 has to show, with a fixture
whose video stream starts at a nonzero time, that run times line up with PGS
cue times and with `media_origin_ms` for both a copy session and a transcode.
That fixture is the regression test for this invariant. Files with a nonzero
video origin are already a known hazard (backlog: "Disk conversion, preserve
nonzero video origin"). The timeline must not add a second offset convention.

## 5. Geometry guard

The client applies a timeline only when the session's picture is the source's
full coded raster, scaled uniformly. Today every plurx delivery satisfies
this, because no production path crops. The session decision gains an
additive `picture_crop: false`, which old servers do not send and the client
then treats as false. Any future cropping transcode must set it to true, and
the client then ignores the timeline. The same check rejects a timeline whose
`coded` aspect differs from the item's presentation size by more than
rounding.

## 6. Apple client

### 6.1 Seam

`PlayerSurface.setCaptionInset(_:)` takes one symmetric fraction today, and
`layoutCaptions` insets the video rect by that fraction top and bottom.
`CaptionPlacement.layout` only reads the bottom edge of `video`. The change
is:

- Replace the scalar with `CaptionInsets {top, bottom}`. The detector keeps
  producing equal values. Level 5 can give unequal ones; only `bottom`
  matters to placement, and `top` is kept for top-positioned cues later.
- `CaptionBarMonitor` becomes the single arbiter. It owns the optional
  timeline for the bound item, and on each display tick it decides between
  the hint and the detector. There is still one writer of the inset. No
  second monitor or watchdog is added.

### 6.2 Arbitration on each tick

For the item time stamped on the decoded frame (the monitor already reads
`itemTimeForDisplay`):

1. Look up the run that contains that time. No timeline, an unknown area, a
   distrusted timeline, or a failed geometry guard: use the detector as today.
2. **Cross-check.** Sample the claimed bottom bar band with the same luma
   probe `CaptionBars.measure` uses. If the band has non-black content
   (luma above the black threshold the detector already uses) for 3
   consecutive sampled frames, mark the timeline distrusted for this item and
   record a diagnostic (§6.4). A dark picture inside the claimed bar is
   consistent with Level 5 and does not count against it. This is exactly
   the case where the hint beats the detector.
3. **Expansion** (the next run's bottom offset is smaller): apply it on the
   frame whose display time crosses the run boundary. Captions must never sit
   over picture, so withdrawal is immediate and needs no hysteresis.
4. **Contraction** (the bar grows): move the captions into the bar only when
   at least 1 s of the run remains. A one-shot letterbox insert would
   otherwise make captions jump down and back up. While waiting, keep the
   current inset.

Seeks and `timeJumpedNotification` need no special handling for the hint.
Lookup is by time and keeps no state, so the first frame after a seek is
already correct. The detector's state still resets as it does today.

### 6.3 Fetching

Fetch the timeline when the item binds. Use the file context and the existing
authenticated resource loader, with `If-None-Match`, and cache it in memory
per file for the life of the player. Requests are cancelled with the item.
`202` and errors give the detector-only behaviour, and the client does not
retry for that item.

### 6.4 Diagnostics

Playback Info gets one reporter row (P52 style, no switch): *Caption
placement: Level 5 / detector / Level 5 distrusted*. The distrust event also
goes into the existing playback diagnostics. Unreliable Level 5 in a real
master is then visible, not silent.

### 6.5 Settings

None. This is an internal correctness improvement to an existing feature, so
under the Developer-tab rule it gets no toggle.

## 7. Slices

| Slice | Content | Verification |
|---|---|---|
| S1 | Shared Level 5 parser (inheriting, unknown); run compression; `DvActiveAreaScan` job and cache | Unit tests on RPUs built from the published RPU syntax in-test (no third-party vectors), including inheritance, a missing block and duplicates; a nonzero-origin fixture tying run times to PGS cue times and `media_origin_ms` |
| S2 | Endpoint, cluster mirrors, `docs/API.md`, `picture_crop` | HTTP tests for 200/202/404 and ETag; mirror parity tests beside the overlay ones |
| S3 | Apple `CaptionInsets`, timeline fetch, arbitration, Playback Info row | `CaptionPlacementTests` additions with an injected timeline: frame-exact withdrawal at a run boundary, a 1 s contraction rule, distrust after contradiction, unaffected detector path, seek lookup |
| S4 | Real Dolby Vision verification | The simulator decodes no Dolby Vision frames. Run on a physical device with a Profile 8.1 title that has known Level 5 changes, together with E-9DF17D04C0. Record captions against the frame at each boundary, and a deliberately wrong Level 5 file that triggers distrust |

S1 and S2 are server-only and can land in either order. S3 needs S2's
response shape and can be written against a fixture. S4 needs device
authorization.

## 8. Out of scope

- Linux embedded PGS and BT.2020/PQ palette authoring: P55.
- Server-side HDR subtitle burn: P54.
- Using Level 5 for PGS bitmap repositioning. Authored image coordinates stay
  the default, as P55 decided.
- Web and Android clients. The sidecar is client-neutral. Adopting it there
  is a separate decision once the Apple path is proven.
