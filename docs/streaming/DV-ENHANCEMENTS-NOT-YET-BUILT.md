# Dolby Vision enhancements that are possible but not yet built

**Status:** open · **Updated:** 2026-12-22 · **Backlog:** P30 in the
[project backlog](../features/PROJECT-BACKLOG.md)

These came up during the HDR10-E "never plays" investigation of 2026-10-18
(PR on `fix/hdr10e-all-resolutions`). That PR makes HDR10-E work at every
resolution: GPU decode, GPU colour conversion, no 720p cap, no speed gate.
It also adds the FEL / RPU / DYN indicator. The items below are separate
work that nobody has designed or built yet. Each entry says what it would
give the viewer, what exists today, and what building it involves.

## 1. HDR10+ dynamic metadata from Dolby Vision (HDR10-E output)

**Built** (effort `E-3EDECE2CA6`, 2026-12-06), for displays that report no
peak. A display with a known peak gets the display-targeted per-shot mapping
(#1271) instead. See
[HDR10PLUS-SOURCE-HANDLING.md](../features/HDR10PLUS-SOURCE-HANDLING.md). The
creative trims (L2/L8) are covered by
[DISPLAY-TARGETED-DV-BUILD.md](DISPLAY-TARGETED-DV-BUILD.md). An `HDR10+`
grade in playlists (`SUPPLEMENTAL-CODECS`) was proposed here and not built.

## 2. Dolby Vision → SDR using the RPU's own trims

**What the viewer gets:** on an SDR display, the colourist's SDR grade (the
L2/L8 trims at 100 nits) instead of a generic HDR→SDR tone map.

**What exists:** `DvDestination` has only `Hdr10` and `Profile81`. SDR
clients get the ordinary tone-mapped path.

**Building it:** add an SDR destination: reconstruct, then apply the
L1/L2/L8 trim for a 100-nit target through libplacebo's DV display mapping
in the helper, with a BT.709 export. Same pipeline and qualification as
HDR10-E. This is where "DV metadata at render time" pays off most.

**Planned:** phase 3 of [DISPLAY-TARGETED-DV-BUILD.md](DISPLAY-TARGETED-DV-BUILD.md).

## 3. FEL vs MEL known at scan time

**Built.** The complete-title scan stores the enhancement layer's kind
(`TitleElKind` in `scan/dv_title.rs`). A title settled as MEL runs as base
plus RPU (`DvProcessingMode::for_source`, #2373). A title that has not been
scanned, or whose layer kind is inconsistent, still starts as FEL.

## 4. Profile 5 through the helper

**Today:** HDR10 intent for P5 still needs the ffmpeg DV renderer proof
(`dovi_p5_render`, `require_dovi_renderer`), even though the helper does the
reconstruction itself. Nodes without that proof deliver P5 as SDR.

**Building it:** let a P5 source reach HDR10 output whenever the helper is
installed and the Developer setting is on, without the ffmpeg-renderer
requirement.

## 5. Processed output on every route

- **Continuous adaptive route (Android Auto ABR):** there is no processed
  rendition, so the indicator says "not on the continuous route yet".
  Needs processed renditions in the continuous family.
- **Multiple processed rungs:** today one processed rendition at the
  selected height. An ABR ladder of processed rungs would let Auto move
  between them.
- **Burned-in subtitles:** the reconstructed graph refuses `-filter_complex`.
  Needs the subtitle overlay drawn in the helper (PQ-correct, on the GPU)
  or after the YCbCr export.
- **Live HLS recovery:** the rolling engine has no processing graph, so a
  recovery degrades to the ordinary rendition.
- **High frame rates:** a processed window holds at most 64 pictures (the
  helper's coded-window bound). A 2 s segment at 50/60 fps is 100/120
  pictures, so high-frame-rate DV (phone video, sports) needs shorter
  processed segments or a larger helper window.

## 6. Dolby Vision profiles not handled

- **P8.4 (HLG base) and P8.2 (SDR base):** refused by the preflight.
  P8.4 → HLG-E or HDR10-E is the useful case (broadcast and phone content).
- **P7 dual-layer passthrough:** no client in the fleet decodes dual-layer,
  so plurx converts. Only worth building if a dual-layer client appears.

## 7. Pipeline performance beyond this PR

- **Persistent per-playback helper:** each window is a fresh helper and
  encoder process, with a keyframe seek and preroll decode (34 of 82
  decoded frames on a 2 s P8 window). Keeping one helper per playback
  removes the preroll and the process/Vulkan start-up.
- **Zero-copy encode:** frames still leave the GPU as 25 MB of YCbCr per 4K
  frame and are uploaded again for VA-API. Exporting the Vulkan image as a
  dmabuf straight into the VA-API encoder (or Vulkan Video encode) removes
  both copies.
- **NVIDIA:** GPU decode in the helper is VA-API only. NVDEC/CUDA → Vulkan
  interop would give the same zero-copy decode on NVIDIA nodes.
- **FEL upload:** the FEL path still uploads both layers as float planes
  when decoding in software; GPU decode maps them in place.

## 8. Quality evidence (acceptance, not a feature)

The P01/P02 milestone M5 still lacks a matched-bitrate comparison of HDR10-E
against the HDR10 base, and of FEL→P8.1 against the base conversion, on
held-out titles. Without it, "better" is a claim about mechanics, not about
the picture.
