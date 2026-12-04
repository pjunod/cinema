# SYNTHETIC Dolby Vision CM4+ test vectors — not Dolby Vision 2

**Every `SYNTHETIC-*` file here is synthetic.** Each RPU carries stand-in
L15, L18, an extended L11 (8 bytes) and an unknown level (200) with invented
payloads that start with the ASCII tag `SYN`. They are not Dolby Vision 2,
carry no real CM4+ metadata, and say nothing about how a display renders
those levels. They exist to prove that plurx keeps extension levels it has no
reading for, block by block, on every delivery route.

| File | What it is |
|---|---|
| `source-p7-fel.mp4` | DV Profile 7 FEL, 64×64, 6 frames: the user's own libdovi-authored fixture (curator `mkv-64p-hevc-dv-p7-fel.mkv`), remuxed to fragmented MP4 by `scripts/generate-dv-synthetic-vectors --refresh-p7-source` |
| `SYNTHETIC-cm4plus-p81.mp4` | `../dv-runtime/authored.mp4` (DV 8.1) with the synthetic blocks in every RPU |
| `SYNTHETIC-cm4plus-p7-fel.mp4` | `source-p7-fel.mp4` with the synthetic blocks in every RPU |
| `*.manifest.json` | Per frame (decode order): every extension block of the rewritten RPU — DM version, level, payload hex, whether plurx has a typed reading |
| `SHA256SUMS` | Hashes of the vectors and manifests |

Regenerate with `scripts/generate-dv-synthetic-vectors`; `--check` proves the
checked-in files reproduce byte for byte. The generator is
`crates/plurx-core/examples/dv_synthetic_vectors.rs`; the payload rule is
`plurx_core::transcode::dv_ext_blocks::synthetic::payload`.

Effort: E-DDE96D15D6 (DV2 groundwork, E-865667E236).
