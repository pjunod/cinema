# Tone-map neutral gate — every GPU graph correctly exposed, Hable stays the reference

**Status:** built — noirr/plurx#2715 landed 2026-12-20 and runs on every
fleet node; Metal bound to every rule 2026-12-21; lab6's SDR spelling and
NVENC/OpenCL are still unmeasured · **Effort:** E-176B05E734 (decision
A-FCF38806) · **Written:** 2026-12-19 against `main` @ `984ca64c6`
· **Code:** `crates/plurxd-media/src/pipeprobe.rs`,
`crates/plurxd-media/src/pipeprobe/neutral.rs`,
`crates/plurx-core/src/transcode/pipeline.rs`

## The problem

Safari viewers on media1 saw dark, crushed SDR. media1, lab3 and lab4 (Intel)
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
| lab3 (Iris Xe, QSV) · `vpp_qsv` | −1.20 st | −1.32…−2.35 st | −12.1 lv | −0.34…+0.05 st |
| lab3 · CPU chain one stop under (control) | −1.05 st | −1.10…−1.56 st | −3.1 lv | −0.79…−0.30 st |
| lab3 · libplacebo BT.2390 (all three spellings) | +0.07 st | −0.06…+0.11 st | −5.1 lv | +0.11…+0.34 st |
| lab6 (Phoenix, VA-API) · CPU one stop under | −0.97 st | −1.01…−0.99 st | −5.5 lv | −0.75…−0.31 st |
| lab6 · `libplacebo_vaapi` BT.2390 | +0.20 st | −0.07…+0.06 st | −1.6 lv | +0.04…+0.34 st |

Every output kept U/V at 128 ± 0.1 and was tagged BT.709. Adding the 4K
fixture's mastering-display metadata to the neutral clip left `vpp_qsv`
unchanged (−1.82 / −1.20 stops on the panel means), so the metadata is not
the cause.

Under the old 2-level whole-frame rule BT.2390 would fail too (+3.9 levels
on lab3, +4.7 on lab6), and lab6 would lose the graph that looks right on the
tablet. The 2-level limit was calibrated Hable against Hable.

Throughput, the 4K HDR10 boot fixture looped to 288 frames, 1080p out:

| Node · graph | fps |
|---|---|
| lab3 · CPU chain → `h264_qsv` | 7.6 |
| lab3 · `Libplacebo` (system-memory round trip) | 0.95× CPU on the 36-frame probe (fails the 1.2× bar) |
| lab3 · `LibplaceboVaapi` → `h264_vaapi` | 13.4 |
| lab3 · `LibplaceboVaapi` → hwmap → `h264_qsv` | 19.0 |
| lab3 · `scale_vaapi` prescale + `LibplaceboVaapi` → hwmap → `h264_qsv` | **28.2** |
| lab6 · CPU chain → `h264_vaapi` | 29.3 |
| lab6 · `LibplaceboVaapi` (incumbent) | 62.8 |
| lab6 · `scale_vaapi` prescale + `LibplaceboVaapi` | 76.7 |

The new graph also carries heavy SDR sessions on those nodes (any 4K HEVC
source). 4K SDR HEVC (`testsrc2`, 144 frames) to 1080p on lab3:

| lab3 · graph, 4K SDR HEVC | 8-bit fps | 10-bit fps |
|---|---|---|
| `vpp_qsv` scale (before) | 42.4 | 37.3 |
| libplacebo on Vulkan → hwmap → `h264_qsv` | 12.2 | 13.2 |
| `scale_vaapi` + libplacebo → hwmap → `h264_qsv` | 22.4 | 24.2 |
| **`scale_vaapi=…:format=nv12` → hwmap → `h264_qsv`** | **44.4** | **38.3** |
| CPU scale → `libx264` | 24.6 | — |

The VA-API scale alone matched `vpp_qsv` at SSIM 0.9998 with the same mean
luma, and a subtitle burn on it ran 38.4 fps. SDR has nothing to tone-map,
so that is the graph's SDR spelling. It was not measured on lab6, where the
fleet refused a claim; `scale_vaapi` itself already runs there in the HDR
prescale.

OpenCL is not available in the Linux containers (no platform). media1 was
not measured before the change: the fleet refused a claim there.

**After deployment (2026-12-21, each node's boot report).** `vpp_qsv` was
rejected on every Intel node and `libplacebo_vaapi` selected:

| Node | `vpp_qsv` rejected for | `libplacebo_vaapi` midtones · near-black | Speed against CPU |
|---|---|---|---|
| media1 (Arc) | tint in highlights bin 2, 2.4 levels (first rule broken; its exposure is not logged) | +0.20 st · −1.5 lv | 1.95× |
| lab3 (Iris Xe) | midtones −1.21 st | +0.07 st · −5.0 lv | 2.12× |
| lab4 (Iris Xe) | midtones −1.21 st | +0.07 st · −5.0 lv | 2.44× |
| lab6 (Phoenix) | not a candidate | +0.20 st · −1.6 lv | 1.87× |

**Metal (2026-12-21, M5 Max, the shipped macOS FFmpeg 8.1.3 runtime).**
`real_neutral_peak_gate_rejects_old_metal_units`, three runs, same picture
each time: midtones +0.00 st, shadows +0.01…+0.02 st, near-black +0.1 lv,
highlights −0.01…0.00 st, worst chroma 1.0 lv, worst panel mean 0.95 lv
against the 2-level limit. The old peak units are still refused. So Metal
lost its whole-frame exception and takes every rule. Other Apple GPUs run
the same shader but were not measured; a rejection there would fall to the
CPU chain and say why in the boot report.

Raw results and scripts: `/Volumes/Untitled/agent/claude/neutral-gate-20261219/`.

## Decision: Hable stays the reference; the gate measures exposure, not one curve

Options weighed (Fable reviewed, fresh context, twice):

- **(A) keep Hable and widen one whole-frame tolerance per operator.**
  Rejected: a whole-frame mean lets a crushed bottom and a lifted top
  cancel, and a tolerance wide enough for BT.2390 admits `vpp_qsv`.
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
| Highlights | peak bins | ±1/2 stop | shoulders differ by design (BT.2390 +0.34); catches peak-unit errors and a blown lower ramp. A clip to white in the top bins is under half a stop from either shoulder, so it is not caught |
| Claim of the CPU curve | graphs whose terms name the CPU's Hable (CUDA, OpenCL, Metal) | each panel's mean Y/U/V within 2 levels | a graph that claims the identical picture must deliver it |

The midtone ramp is narrow (20–21 nits), so its panel mean is the
measurement; its bins only add edge noise. The neutral clip is blind to
gamut, matrix and desaturation errors on coloured content; the motion
check's 24 levels and the census cover those.

**Never ship the gate alone.** On Intel the next candidate after `vpp_qsv`
was `Libplacebo`, which fails the speed bar there, so the gate alone would
trade "dark" for "stutters": the CPU chain runs 4K HDR at about 8 fps on
Iris Xe. The same PR therefore adds the graph Intel nodes fall to:

- `LibplaceboVaapi` pairs with the QSV encoder: VA-API decode, libplacebo on
  Vulkan, and a zero-copy `hwmap=derive_device=qsv` into the encoder
  (`Pipeline::encoder_handoff`, shared by the session builder and the boot
  probe so both run one graph).
- Every source is scaled on the VA-API block first, on both encoders. HDR is
  scaled at P010 (`scale_vaapi=…:format=p010`) before libplacebo maps it;
  SDR is the VA-API scale alone (`scale_vaapi=…:format=nv12`). One spelling
  for one renderer name; it changes lab6's incumbent strings, and plan
  identity keys on it (`renderer_prescale`, distinct for HDR and SDR) so
  older libplacebo-scaled renditions are not served under it.
  `scale_vaapi` runs at its default quality mode, as measured.

QSV candidate order: `VppQsv` → `LibplaceboVaapi` → `Libplacebo` →
`TonemapOpencl` → CPU. `LibplaceboSoftware`, where it is a candidate, takes
the gate too; it was not in the measured set.

## What changes on each node

| Node | Before | After |
|---|---|---|
| lab3, lab4 (Iris Xe, QSV) | `vpp_qsv` (a stop dark) | `libplacebo_vaapi` → QSV: HDR BT.2390 at ~28 fps from 4K; SDR on the VA-API scale at ~44 fps |
| media1 (Arc, QSV) | `vpp_qsv` | `libplacebo_vaapi` → QSV, confirmed by its boot report |
| lab6 (AMD, VA-API) | `libplacebo_vaapi` | `libplacebo_vaapi` with the VA-API scale (HDR measured; SDR spelling unmeasured there, and the boot probe runs only HDR: check one 8-bit and one 10-bit 4K SDR HEVC session against the old spelling, ask on E-176B05E734) |
| Apple Silicon (Metal) | Metal, 2-level whole-frame neutral rule | Metal, every rule of the gate (measured on an M5 Max) |
| NVENC (CUDA), OpenCL nodes | broad motion check only | the full gate; **unqualified against it** (no fleet node to measure), and falls through if it fails |

Dark `vpp_qsv` renditions already in the shared cache stay under the
`vpp_qsv` renderer key and are never served for the new graph; they age out
with the cache.

## Known limits

- The neutral fixture is 512 × 128. NVDEC's HEVC minimum height may be above
  128 (from memory, not verified); if so, `tonemap_cuda` would fail the
  neutral decode on NVIDIA nodes for a reason unrelated to the picture. No
  fleet node is NVIDIA. A taller v2 fixture is the fix when one appears.
- The stored census key (`pipeprobe/report.rs` `CensusKey`) is FFmpeg
  version, encoder family and GPU, not the graph strings, so census results
  stored before this change describe the earlier spellings until re-run.
