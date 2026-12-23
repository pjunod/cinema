# HDR10+ source media: what happens today, and the plan

**Effort:** `E-3EDECE2CA6` · **Owner:** Claude · **Updated:** 2026-11-29 · **Backlog:** D08

The goal: a title whose only dynamic metadata is HDR10+ (SMPTE ST 2094-40)
reaches an HDR10+ display with that metadata on every delivery route,
including re-encodes. Generating HDR10+ from Dolby Vision is the second half: the
owner decided go on 2026-11-29 (D08), built below as task 4.

## What happens today

Established by reading the code at `main` and by a synthetic reproduction: a
48-frame HDR10+ HEVC stream made with the x265 CLI (`--dhdr10-info`), run
through plurx's exact FFmpeg arguments with FFmpeg 9.1. **Real titles and real
devices are not yet checked.**

| Stage | Today | Where |
|---|---|---|
| Scan | **Not detected** before the fix below. HDR10+ is per-frame SEI, and FFprobe's stream read lists no record for it, so every HDR10+ title was labelled "HDR10". | `scan/probe.rs` `detect_hdr_format` |
| Client capability | No client could say its display uses HDR10+; `DeviceHdr.hdr10plus` was always null. Android now sends `display.hdr10plus`; see task 3. | `playback/hdr_devices.rs`, `CapsPolicy.kt` |
| Route choice | HDR10+ routes exactly like HDR10. | `playback::decide` |
| Direct play | The file's bytes reach the client unchanged. | `http/stream.rs` |
| Copy, HLS copy, remux | **Kept, bit-exact**: 48 of 48 SEI NAL units, same hash. `filter_units=remove_types=32-34` removes parameter sets, not SEI. | `transcode/mod.rs` `hevc_copy_bsf_for_copy_retaining` |
| Re-encode | **Dropped on every frame** by every encoder: no FFmpeg encoder wrapper (upstream or jellyfin-ffmpeg) forwards ST 2094-40 frame side data, whatever the x265 build. The client got static HDR10. VOD re-encodes now carry it; see task 2. | `transcode/encoder.rs`, `libavcodec/libx265.c` |
| Playback info | Showed only the scan label, never that dynamic metadata was lost. Now has an `HDR10+ metadata` row; see task 3. | `web/detail/dynamic-range.js`, `MediaFacts.kt`, `PlayerView.swift` |

## Built: detection (task 1)

- The scan's bounded first-frame read now also runs for a plain-HDR10 HEVC or
  AV1 stream. When that frame carries an ST 2094-40 record, the label becomes
  "HDR10+". The coarse `hdr` type stays `hdr10`, so routing is unchanged.
- The match names ST 2094-40 exactly. FFmpeg's frame name is
  "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)" and its packet name is
  "HDR10+ Dynamic Metadata (SMPTE 2094-40)". CUVA HDR Vivid, which shares the
  words "Dynamic Metadata", is no longer mistaken for HDR10+.
- Rows already in the catalogue are relabelled by the HDR10+ first-frame walk
  (`catalogue:hdr10plus-frames`). It is a sibling of the unsignalled-transfer
  walk, with the same lease, cursor, fence and per-digest completion stamp.

## Built: authored HDR10+ in Dolby Vision hybrids (E-A5CB6B03B7 AC-3)

A Dolby Vision file is labelled from its Dolby Vision record, so the HDR10+
relabel above never reached a hybrid: a Profile 7, or 8 with compatibility 1
or 6, whose HDR10 base also carries HDR10+ of its own. Such a title read as
having no HDR10+, which had three effects. Its HDR10 copies reported none. Its
re-encodes dropped the metadata. And generation (task 4) wrote plurx's own
messages over the title's own.

- **The fact:** `store::hdr10plus_authored` is an additive extension in the
  `hdr10plus_generated` pattern. `hdr10plus_authored_r1` holds one row per
  file, fenced to the `size` and `mtime` it was read for, with its own marker
  and no schema version bump. File reads project the row for the file's
  current identity as `MediaFile::hdr10plus_authored`. A replaced file reads
  `None` until it is checked again. The Dolby Vision label is unchanged.
- **The check:** a walk (`catalogue:hdr10plus-authored`) gives each Dolby
  Vision title with an HDR10 base the scanner's bounded first-frame read. It
  records positive and negative answers (`scan::probe::first_frame_carries_hdr10plus`,
  the same ST 2094-40 test as the relabel). A title whose frame cannot be read
  records nothing and is held back on that node for an hour.
- **One question:** `playback::is_hdr10plus` answers "does the title carry
  HDR10+ of its own" from the label or the authored fact, and every carriage,
  generation and reporting rule asks it. A hybrid's HDR10 copies report
  `copied`, its HDR10 re-encodes carry its messages, and it is never generated
  for:
  - `hdr10plus_copy_serving::eligible` and `vodencode::generates_hdr10plus`
    refuse it;
  - generation candidates require a negative check for the current identity,
    so a title not yet checked waits.
- **Dolby Vision deliveries:** HDR10+ stays an attribute of an `hdr10`
  delivery (`playback::delivery_counts_hdr10plus`). A delivery that keeps
  Dolby Vision reports no HDR10+, even though its bytes still carry the
  hybrid's messages.
- **Not covered:** shared (Source) titles. `SourcePlayableFile` is a frozen
  wire vocabulary and does not carry the fact.

## Built: re-encode carriage (task 2)

Design decision: plurx writes the metadata itself after the encoder (ask
`A-4B2704D9`). The alternatives were x265's whole-title `dhdr10-info` JSON
(libx265 only, re-serialised) and a patched FFmpeg shipped for all playback.

- **What is carried:** each source picture's ST 2094-40 T.35 payload, byte
  for byte, never re-serialised. Recognition is the T.35 registration the
  standard states (country 0xB5, provider 0x003C, oriented code 0x0001,
  application 4). `fmp4/hdr10plus.rs`.
- **Where:** VOD encodings of the HDR10 passthrough grade over an HEVC or
  AV1 source labelled HDR10+ (AV1 keeps the same T.35 bytes in a metadata
  OBU; the encoded output is HEVC) (`vodencode::carries_hdr10plus`). The recipe hashes
  a carriage tag into its identity only when carrying, so carrying and
  non-carrying segments never share a URI and every other identity is
  unchanged.
- **Source read:** per 30 s film span, prefetched, two stream-copy reads with
  the producer's own input clock (`-copyts -itsoffset <origin>`): a
  `framecrc` listing of every picture and of the SEI-only packets, then the
  SEI-only bytes, cut apart by the listed sizes. Nothing is decoded. Measured
  on Matroska and MP4: MP4 and NUT stream copies shift timestamps, `framecrc`
  keeps them exactly, negative film times included.
  `transcode/vod_hdr10plus.rs`.
- **Re-timing:** the VOD graph is `trim` then `fps` onto the frame grid. Each
  encoded picture takes the payload of the source picture FFmpeg's `fps`
  filter shows (nearest-rounded, latest at or before, leading repeat after
  the trim). A source picture without a payload gives its encoded picture
  none; nothing is invented.
- **Writing:** `vodgen` inserts the payload as a prefix SEI before each
  encoded picture's first slice, after the grid check, removing any message
  the encoder wrote. A refusal fails the generation rather than publish a
  segment its identity misdescribes.
- **Evidence:** an end-to-end test re-encodes a real 24 fps HDR10+ source onto
  a 24000/1001 grid through the real publisher. Every published frame
  carries the payload of the picture FFmpeg's filter chose, as FFprobe
  decodes it.

**Rolling fMP4 re-encodes** (split and takeover sessions with a layout)
carry it too (`hdr10plus_rolling::RollingCarriedHdr10Plus`):
- The re-encode seeks with an input `-ss` and copies no timestamps, so
  FFmpeg subtracts the file's start time and the seek from every timestamp,
  and the MP4 muxer makes the output constant-rate on the stream's frame
  rate (or the `fps` filter's).
- `RollingReencodeClock` undoes that shift. It measures what the muxer adds
  (the B-frame shift of an MP4 without an edit list) on the first fragment
  rather than assuming it, and gives each output picture the message of the
  source picture the rate grid shows there. A picture off the grid stops it
  for good, and the stream goes on as plain HDR10.
- The source is read ahead in 30 s spans on its raw timeline. A read that
  would hold the first segment past 8 s, or a later one past 5 s, stops
  the writer rather than the stream. The start waits for the first
  published segment and claims carriage only then.
- Playback info is computed at the start. If a writer stops later (a gap,
  a late read, or a stall reopen, which runs FFmpeg's own HLS muxer), the
  rest of the stream is plain HDR10 while the start's row still says
  carried; an idempotent re-create reads the writer's state now and says
  not carried.
- Evidence: real re-encodes of the tagged fixture, after a keyframe seek
  and a mid-GOP seek, map every output picture to the source picture it
  shows, through real source reads. A 29.97 fps re-encode stays on its grid.

Not carried, and why:

| Route | Today | Why |
|---|---|---|
| Rolling MPEG-TS lanes, retries, pre-transcode cache parts; FFmpeg's own HLS muxer | Not carried, by owner decision (2026-11-29, ask A-876DA2BD) | plurx never parses the TS or the legacy muxer's output it serves. |
| Live TV | Not carried, by owner decision | Broadcast transport streams, with no title scan. |
| Tone-mapped, SDR or Dolby Vision processed output | Not carried, by design | The metadata describes the source picture, not the changed one. |

## Built: capability and Playback info (task 3)

- **Capability:** `display.hdr10plus` (optional boolean, diagnostic only).
  Android sends it from the display's HDR types (`HdrType.HDR10_PLUS`).
  Browsers and Apple have no API that says, so they omit it; the Linux player
  omits it too. `DeviceHdr.hdr10plus` now reports it.
- **Row:** `HDR10+ metadata` in NOW DECODING, server-written like the Dolby
  Vision rows (`playback/hdr10plus_rows.rs`, contract field
  `hdr10plus_metadata`). Two sub-rows:
  - **Delivered:** copied from the file, carried into the re-encode, or "Not
    carried" with the reason (a route that cannot carry it, or SDR).
  - **For the display:** the display reports HDR10+, it does not, or the
    player cannot ask. It never claims the metadata reaches a display that
    was not sent it.
- **Shown on:** web, Android and Apple. A prepared copy successor shows
  "Copied". Omitted for a prepared re-encode successor and for a re-encode
  whose owner is another node, neither of which can yet say whether it
  carries the metadata, and for direct play (no session).
- **Not measured:** no platform reports the display's actual output mode, so
  "For the display" is the client's capability claim, not proof.

## Built: HDR10+ generated from Dolby Vision (task 4)

For a Dolby Vision title delivered as HDR10 to a display that reported no
peak (AC-4..AC-6), plurx writes ST 2094-40 the title never carried, so an
HDR10+ display tone-maps each shot from that shot's own statistics.

- **Spec:** written from SMPTE ST 2094-40:2020 (`hdr10plus_gen.rs`).
  ApplicationVersion 1, one window, the nine percentiles at 1, 5, 10, 25, 50,
  75, 90, 95 and 99 (computed at 99.98 %) with the fixed V1/V2 placeholders,
  MaxSCL per component and the mean maxRGB of ST 2084-linearised levels,
  FractionBrightPixels 0 ("not calculated", §8.6), no Bezier curve, and a
  targeted display luminance of 0. FFmpeg's own parser reads a generated
  message back field for field.
- **Shots:** from the RPUs' `scene_refresh_flag`, pooled to at least 24
  pictures as the Dolby Vision refit pools its scenes. Where the flag does not
  mark cuts (median run under 24, the refit's degenerate test), a change of
  Level 1 marks them.
- **Statistics:** from the base-layer picture the display receives, decoded
  to full-range 10-bit R'G'B' and subsampled by nearest neighbour to at least
  half the width, so each kept pixel is real. A filtered downscale would
  average small highlights away.
- **Scan:** a durable `hdr10plus_generation` job per title (Profile 7, or 8
  with compatibility 1 or 6, not already HDR10+), run by the source-probe
  lane below every other occupant, under the node's background source-read
  admission so playback goes first. A read that delivers nothing for its
  stall time, counting only time the scan was let run, leaves the disk alone
  for a while (Activity's Disks tab, "Retry now"). Progress is kept on the
  node (each finished 600 s RPU span, then the pixel read's finished shots
  about every ten minutes of film), and each kept step ends the scan's turn:
  title scans, F+ fits, DV levels and audio equivalence get the node's heavy
  background read first, playback qualification retires the scan outright,
  and the scan resumes where it stopped. Results live
  in the replicated `hdr10plus_generated_r1` table, fenced to the file
  identity and scan version. A read that fails is retried after 15 minutes,
  doubling to a day; once its attempts are spent the failure is recorded with
  its reason and the title is not scanned again until the file or the scan
  version changes.
- **Serving:** VOD re-encodes of the HDR10 passthrough grade (the base layer)
  for a display with no known peak write the pinned scan's message on every
  picture of its shot, with the same post-encode insertion as carried HDR10+.
  The scan's version and digest are hashed into the rendition identity.
  Sessions with a known peak are unchanged (AC-6), and a title with HDR10+
  of its own carries that instead.
- **Playback info:** "Generated by plurx from the title's pictures, one set
  per Dolby Vision shot; the file has none".

- **Strip copies** (the usual route for a Dolby Vision title on a non-DV
  client): a session for a display with no known peak pins the current scan
  (`hdr10plus_copy_serving.rs`). The cluster queue worker builds a second
  stripped copy carrying it: discovery enqueues the copy's identity, and the
  worker passes the store to the attested builder, with the F+ refit's
  machinery: the exact source packet origin, the rewrite placed on that
  clock, and raw-fragment proofs. A VOD copy generation lands like a fitted
  one, so each candidate row is rewritten on its own clock and must
  reproduce the index's sizes. The viewer-demand path
  (`CopyIndexDemand::local`) still refuses it, so until the worker has built
  it the session gets the plain strip copy and waits on nothing. The shared
  v3 index and the plain cluster cache skip it, because they write no
  post-muxer rewrite.

**Rolling copies** (Linux, where the picture clock runs). A rolling copy
restarts its timestamps at zero in every FFmpeg process, so the copy alone
does not say which source picture a sample is. For an eligible stripped
copy on a display with no known peak, from a Matroska or MP4 source (a
transport stream's timestamp jumps would pass through `-copyts`):
- The process also writes FFmpeg's record of every picture it copies (the
  Dolby Vision resume path's picture clock), and the first fragment is
  proved against it picture by picture, by hash.
- The translation that proof measures holds for the whole process, so each
  later sample maps back to its source presentation time
  (`CopiedPictureClock::source_pts`). It is measured on presentation times,
  so an open-GOP opening, whose leading pictures Matroska reports at one
  decode time, still binds.
- Each sample gets its shot's message before the segmenter, for as long as
  the fragments follow one another on the process's decode clock.
- Anything unproved stops it for good (`hdr10plus_rolling`), and the copy
  goes on as plain HDR10. The start waits for the first published segment
  and says "generated" only if it carries it. Such a copy is never
  retained, because its recipe names no HDR10+.
- Evidence: the copy of real closed- and open-GOP sources after a seek, with
  audio, maps every sample to FFmpeg's own record, and every sample carries
  its own picture's shot message across cuts.

**Shared-library relays.** A peer plurx server relays a title from this
Source (`copyrange`, `source_actor/growing.rs`). A receiver that did not
affirm Dolby Vision gets the stripped HDR10 copy. When its viewer reported
no peak (the shared Start carries the viewer's caps), the Source:
- names the scan in the copy's recipe, so Analysis, gap fills and range
  reuse never take these bytes for the plain copy's, and the range is never
  offered to Analysis;
- writes each sample's shot message into both twins of every pair before
  they are verified (`ObservedCopyMux::with_hdr10plus`), timed from that
  pair's own packet clock, the copy's exact source timeline. That clock
  counts the MP4 track's ticks (1/16000 for a Matroska source), so each
  picture's time is read there and then taken to the scan's 1/1000. The same
  message in the same sample keeps the twins size-equal, as the Dolby Vision
  conversion does;
- gives a leading picture that FFmpeg restamped after an open-GOP seek the
  message of the time it is shown at, which near a cut can be the next
  shot's: the clock no longer holds the picture's own time;
- fails the copy if a pair cannot be timed: `hdr10plus_scan_time_base` (a scan
  tick that is no whole number of the track's), `hdr10plus_no_video_track`, or
  `hdr10plus_write_refused` (a reordered picture on no tick of the scan). No
  byte of a refused pair is served.

The HDR10+ message travels inside the shared samples. The shared Start
response keeps its existing shape and the HDR10+ Playback info row remains
available on local playback. The qualifier uses the same scan, recipe and
sample timing as the Source when it rehearses a generated copy.

**Live TV** needs none: its sources are broadcast transport streams with no
title scan, and its split path refuses Dolby Vision.

Not yet: device checks on a real HDR10+ display (AC-5), including whether a
target luminance of 0 behaves on real TVs. A rolling copy that fails before it
publishes and retries hands over to FFmpeg's own HLS muxer, which plurx
never parses; that retry carries plain HDR10, and the start, which claims
only a published segment, says so.

The processed (libplacebo) grade never needs generated HDR10+. It renders
for a reported peak only; a display with no supported peak gets the master
grade (`display_target_policy`), which is the stripped copy or re-encode
above. A known-peak session keeps its processed picture unchanged (AC-6).

## Still to do

1. Real titles: confirm detection and route survival with the deployed
   FFmpeg on real HDR10+ files. This includes whether any real encode omits
   the record on its first frame.
2. Re-encode: the routes in the table above. Where a route cannot carry
   it, Playback info must say so.
3. The row for direct play, prepared re-encode successors and remote-owner
   re-encodes.
4. Device checks on a real HDR10+ display.
