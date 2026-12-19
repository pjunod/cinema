# Tone-map neutral gate — every GPU graph correctly exposed, Hable stays the reference

**Status:** in review — PR 1 (zero-copy VA-API libplacebo graph for QSV) and
PR 2 (universal neutral gate) · **Effort:** E-176B05E734 (decision
A-FCF38806) · **Written:** 2026-12-19 against `main` @ `984ca64c6`
· **Code:** `crates/plurxd-media/src/pipeprobe.rs`,
`crates/plurxd-media/src/pipeprobe/neutral.rs`,
`crates/plurx-core/src/transcode/pipeline.rs`

## The problem

Safari viewers on nynuc saw dark, crushed SDR. nynuc, nuc3 and nuc4 (Intel)
tone-map HDR10 with `vpp_qsv=…:tonemap=1`, a driver curve with no peak or
operator controls. On a real title (MOTU, 23:18) its mean luma was 21.7
against 31.5 for the CPU Hable chain and 28.7 for libplacebo BT.2390.

It passed the boot probe because the universal check is the motion
fixture's whole-frame mean Y/U/V within 24 levels — enough to catch a gray
or clipped picture, not an exposure error. The strict neutral PQ check (the
512 × 128 lossless 1,179-nit clip, within 2 levels of the CPU chain) ran
only for `VtToneMapMetal`.

## Measured (2026-12-19, exact production graphs in the `plurxd` containers)

Neutral clip at the 128-px rung, compared with the CPU chain on the same
node and encoder. Stops are BT.1886 (γ 2.4) display light of the panel or
bin mean.

| Node · graph | Midtones | Shadows (bins 2–4) | Near-black bin | Highlights |
|---|---|---|---|---|
| nuc3 (Iris Xe, QSV) · `vpp_qsv` | −1.20 st | −1.32…−2.35 st | −12.1 lv | −0.34…+0.05 st |
| nuc3 · CPU chain one stop under (control) | −1.05 st | −1.10…−1.56 st | −3.1 lv | −0.79…−0.30 st |
| nuc3 · libplacebo BT.2390 (all three spellings) | +0.07 st | −0.06…+0.11 st | −5.1 lv | +0.11…+0.34 st |
| m6 (Phoenix, VA-API) · CPU one stop under | −0.97 st | −1.01…−0.99 st | −5.5 lv | −0.75…−0.31 st |
| m6 · `libplacebo_vaapi` BT.2390 | +0.20 st | −0.07…+0.06 st | −1.6 lv | +0.04…+0.34 st |

Every output kept U/V at 128 ± 0.1 and was tagged BT.709. Adding the 4K
fixture's mastering-display metadata to the neutral clip left `vpp_qsv`
unchanged (−1.82 / −1.20 stops on the panel means), so the metadata is not
the cause.

Under the old 2-level whole-frame rule BT.2390 would fail too (+3.9 levels
on nuc3, +4.7 on m6), and m6 would lose the graph that looks right on the
tablet. The 2-level limit was calibrated Hable against Hable.

Throughput, the 4K HDR10 boot fixture looped to 288 frames, 1080p out:

| Node · graph | fps |
|---|---|
| nuc3 · CPU chain → `h264_qsv` | 7.6 |
| nuc3 · `Libplacebo` (system-memory round trip) | 0.95× CPU on the 36-frame probe (fails the 1.2× bar) |
| nuc3 · `LibplaceboVaapi` → `h264_vaapi` | 13.4 |
| nuc3 · `LibplaceboVaapi` → hwmap → `h264_qsv` | 19.0 |
| nuc3 · `scale_vaapi` prescale + `LibplaceboVaapi` → hwmap → `h264_qsv` | **28.2** |
| m6 · CPU chain → `h264_vaapi` | 29.3 |
| m6 · `LibplaceboVaapi` (incumbent) | 62.8 |
| m6 · `scale_vaapi` prescale + `LibplaceboVaapi` | 76.7 |

OpenCL is not available in the Linux containers (no platform). nynuc was
not measured: the fleet refused a claim there for lack of memory headroom.
Raw results and scripts: `/Volumes/Untitled/agent/claude/neutral-gate-20261219/`.

## Decision: Hable stays the reference; the gate measures exposure, not one curve

Options weighed (Fable reviewed, fresh context, twice):

- **(A) per-operator tolerances.** Rejected: it encodes the symptom per graph.
- **(B) adopt BT.2390 as the reference and re-tune CUDA, OpenCL and Metal.**
  Rejected for this fix: it is ruling R2 (the house operator,
  [STARTUP-AND-TONE-MAP-BUILD-HANDOFF.md](STARTUP-AND-TONE-MAP-BUILD-HANDOFF.md)
  §2), which belongs to the owner with stills in front of him, and it moves
  the CPU chain and recipe identity on every node.
- **(A′, chosen) operator-independent exposure rules for every GPU graph,
  plus the strict rule for graphs that claim the CPU's curve.** A graph more
  than a stop dark is a defect, not an operator choice; the house operator
  stays open.

The rules (`pipeprobe/neutral.rs`). Each panel is split into four column
bins, inset 8 px from the frame edges, so a crushed bottom cannot hide
behind a lifted top:

| Rule | Applies to | Limit | Why this number |
|---|---|---|---|
| Neutral stays neutral | every bin | U, V within 2 levels | any tint on neutral input is a matrix or gamut fault |
| Midtone exposure | midtone panel mean | ±1/3 stop | BT.2390 ≤ 0.22; one stop under ≥ 0.88 |
| Shadow exposure | shadow bins 2–4 (2.5–10 nits) | ±1/3 stop | BT.2390 ≤ 0.11; `vpp_qsv` ≥ 1.32 |
| Black | shadow bin 1 (0–2.5 nits) | ±8 levels | a few code levels where toes and encoders differ (BT.2390 −5.1 on QSV); `vpp_qsv` −12.1 |
| Highlights | peak bins | ±1/2 stop | shoulders differ by design (BT.2390 +0.34); catches clipping and peak-unit errors |
| Claim of the CPU curve | graphs whose terms name the CPU's Hable (Metal, CUDA, OpenCL) | each panel's mean Y/U/V within 2 levels | the contract that caught Metal's 203-nit white and peak-unit errors |

The midtone ramp is narrow (20–21 nits), so its panel mean is the
measurement; its bins only add edge noise. The neutral clip is blind to
gamut, matrix and desaturation errors on coloured content; the motion
check's 24 levels and the census cover those.

**Never ship the gate alone.** On Intel the next candidate after `vpp_qsv`
was `Libplacebo`, which fails the speed bar there, so the gate alone would
trade "dark" for "stutters": the CPU chain runs 4K HDR at about 8 fps on
Iris Xe. PR 1 therefore adds the graph Intel nodes fall to:

- `LibplaceboVaapi` pairs with the QSV encoder: VA-API decode, libplacebo on
  Vulkan, and a zero-copy `hwmap=derive_device=qsv` into the encoder
  (`Pipeline::encoder_handoff`, shared by the session builder and the boot
  probe so both run one graph).
- HDR is prescaled on the VA-API block (`scale_vaapi=…:format=p010`) before
  libplacebo maps it, on both encoders. One spelling for one renderer name;
  it changes m6's incumbent string, and plan identity keys on it
  (`renderer_prescale`) so older libplacebo-scaled renditions are not served
  under it. `mode=hq` was not measured and is not used.

QSV candidate order is unchanged in spirit: `VppQsv` → `LibplaceboVaapi` →
`Libplacebo` → `TonemapOpencl` → CPU. PR 1 alone changes no selection,
because `VppQsv` still passes the old gate first.

## What changes on each node after both land

| Node | Before | After |
|---|---|---|
| nuc3, nuc4 (Iris Xe, QSV) | `vpp_qsv` (a stop dark) | `libplacebo_vaapi` → QSV, BT.2390, ~28 fps at 4K |
| nynuc (Arc, QSV) | `vpp_qsv` | expected `libplacebo_vaapi` → QSV (unmeasured; if it fails there the boot report says why and the node uses the CPU chain) |
| m6 (AMD, VA-API) | `libplacebo_vaapi` | `libplacebo_vaapi` with the VA-API prescale |
| Apple Silicon (Metal) | Metal, 2-level whole-frame neutral rule | Metal, 2-level per-panel rule plus the exposure rules; re-measure on hardware before PR 2 merges |
| NVENC (CUDA), OpenCL nodes | broad motion check only | the full gate; **unqualified against it** (no fleet node to measure), and falls through if it fails |

Dark `vpp_qsv` renditions already in the shared cache stay under the
`vpp_qsv` renderer key and are never served for the new graph; they age out
with the cache.
