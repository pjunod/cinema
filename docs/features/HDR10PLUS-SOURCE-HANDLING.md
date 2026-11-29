# HDR10+ source media: what happens today, and the plan

**Effort:** `E-3EDECE2CA6` · **Owner:** Claude · **Updated:** 2026-11-28 · **Backlog:** D08

The goal: a title whose only dynamic metadata is HDR10+ (SMPTE ST 2094-40)
reaches an HDR10+ display with that metadata on every delivery route,
including re-encodes. Generating HDR10+ from Dolby Vision is a separate,
undecided question (D08).

## What happens today

Established by reading the code at `main` and by a synthetic reproduction: a
48-frame HDR10+ HEVC stream made with the x265 CLI (`--dhdr10-info`), run
through plurx's exact FFmpeg arguments with FFmpeg 9.1. **Real titles and real
devices are not yet checked.**

| Stage | Today | Where |
|---|---|---|
| Scan | **Not detected** before the fix below. HDR10+ is per-frame SEI, and FFprobe's stream read lists no record for it, so every HDR10+ title was labelled "HDR10". | `scan/probe.rs` `detect_hdr_format` |
| Client capability | No client can say its display uses HDR10+; `DeviceHdr.hdr10plus` is always null. Android folds `HDR10_PLUS` into PQ. | `playback/hdr_devices.rs`, `CapsPolicy.kt` |
| Route choice | HDR10+ routes exactly like HDR10. | `playback::decide` |
| Direct play | The file's bytes reach the client unchanged. | `http/stream.rs` |
| Copy, HLS copy, remux | **Kept, bit-exact**: 48 of 48 SEI NAL units, same hash. `filter_units=remove_types=32-34` removes parameter sets, not SEI. | `transcode/mod.rs` `hevc_copy_bsf_for_copy_retaining` |
| Re-encode | **Dropped on every frame** by libx265 (`hdr10=1:repeat-headers=1`) and by VideoToolbox. The client gets static HDR10. | `transcode/encoder.rs` |
| Playback info | Shows the scan label. It never says that dynamic metadata was lost. | `web/detail/dynamic-range.js`, `MediaFacts.kt`, `PlayerView.swift` |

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

## Still to do

1. Real titles: confirm detection and route survival with the deployed
   FFmpeg on real HDR10+ files. This includes whether any real encode omits
   the record on its first frame.
2. Re-encode: carry each frame's ST 2094-40 across, re-timed to the output
   frames, into libx265. For encoders that cannot carry it, say so in
   Playback info. Reimplement from the specification; take nothing from CB1.
3. A client capability for an HDR10+ display, and a Playback info line that
   says whether HDR10+ reached the display.
4. Device checks on a real HDR10+ display.
