# DV processing helpers — build and execution boundary

**Status:** built and reviewed helper mechanisms; serving integration, real-film
quality, sustained performance and physical DV acceptance remain open.

These tools reconstruct accepted P7 FEL pictures, stream timestamped RGB to an
encoder and attach adapted P8.1 metadata to that encoder's unchanged pictures.
They do not activate a playback route or establish that a worker can keep up.
The implementation and remaining work are tracked in
[DV_HDR_PROCESSING_STATUS.md](DV_HDR_PROCESSING_STATUS.md).

## Build the actual tools

Sources live in [`tools/dv_processing`](../../tools/dv_processing/). Build on
Linux with a C11 compiler, pkg-config and the following dependency installations:

| Dependency | Source used by the controls | Required configuration |
|---|---|---|
| FFmpeg | `bf1b838f2ab88b4f8fd83443325c782ea0e0f7fa` | Static avcodec/avformat/avutil; HEVC decoder/parser; dovi_split, hevc_mp4toannexb and extract_extradata BSFs; Matroska/HEVC/MOV demuxers; Matroska/NUT/MP4 muxers; file protocol. No network, automatic dependency discovery, programs, avfilter or hardware decoder. |
| libplacebo | release `v7.387.0`, API 387 — the release the native player's reconstruction builds ([upstream.lock](../../clients/linux-player/packaging/upstream.lock)) | Vulkan, glslang, dovi and xxhash enabled; libdovi integration, OpenGL, D3D11, demos and tests disabled. |
| glslang | release `16.6.0` (tag commit `e1b562a8bed273a02f30b59b66a5d499793cede5`), with SPIRV-Tools `ef96ed763b43b59b33b31b362f09a02b729fa1c9` and SPIRV-Headers `496543121ce6419f23d6fa5d7194ba66c36212d2` from its `known_good.json` | Static, position independent, optimizer enabled; embedded in libplacebo. Built from source because Debian bookworm's glslang 12 cannot map a Vulkan 1.4 device's target, so its optimizer rejected the renderer's shaders. |
| libdovi | dovi_tool 2.3.3 `d1abe0e27ff2c7ab3339614d06db9f8a058af6b2` with plurx's vendored, patched `dolby_vision` 3.4.0 ([prepare-dovi-source.sh](../../tools/dv_processing/prepare-dovi-source.sh), [PLURX-PATCH.md](../../vendor/dolby_vision/PLURX-PATCH.md)) | Static `dolby_vision` C API with the reviewed DoViBaker `libdovi/rpu_parser.h` (`ffba39830b694ddca0bf5f73dcf1b462713bb7f4`). |

The [renderer source fetcher](../../tools/dv_processing/fetch_renderer_sources.py),
[FFmpeg source lock](../../tools/dv_quality/backends/decoded-layers/source-lock.json)
and the parser preparation script record archive identities;
[build-dependencies.sh](../../tools/dv_processing/build-dependencies.sh) pins
the C header.
Do not mix system FFmpeg headers with these static libraries. Reuse the existing
source-only dependency build described in the
[combined controls guide](DV_HDR_COMBINED_CONTROLS.md); enable the additional
NUT/MOV/MP4 components above before installing that FFmpeg prefix. Retained
prefixes were used for the controls. The separate Docker helper stages below
now provide the clean pinned dependency build and installed bundle. Packaging
checks do not establish real-film quality, Vulkan device acceptance or speed.

```sh
sh tools/dv_processing/build.sh \
  /absolute/ffmpeg-prefix \
  /absolute/placebo-prefix/lib/aarch64-linux-gnu/pkgconfig \
  /absolute/dovi-prefix \
  /absolute/output-bin
```

Use the installed pkg-config directory for the build architecture. The libdovi
prefix contains `include/libdovi/rpu_parser.h` and `lib/libdovi.a`. The script
builds with `-std=c11 -Wall -Wextra -Werror`. At runtime the dynamic loader must
find the exact libplacebo build and Vulkan driver; the controls used explicit
`LD_LIBRARY_PATH`, `VK_ICD_FILENAMES` and a private `XDG_RUNTIME_DIR`.

The helper build defaults to `CFLAGS="-O2 -fno-math-errno"`; callers may supply their own compiler
flags for diagnostics. Do not use fast-math flags: finite-value checks and exact
rounding are part of the processing contract.

## Build the installed Linux bundle

The helper bundle is application source: the [Dockerfile](../../Dockerfile)
compiles it from the build context in its `dv-processing-helpers` stage, so
the bundle always matches the daemon built beside it. Its dependencies are a
published, digest-pinned image built by `dv-processing-dependencies` in
`docker/Dockerfile.media-runtime`; [MEDIA-RUNTIME.md](../ci/MEDIA-RUNTIME.md) says who
owns what and how a dependency change is published. That image uses the source
pins above, Rust 1.97.1, Debian snapshot
`20260928T000000Z`, and hash-pinned Python build tools. The
[`build-dependencies.sh`](../../tools/dv_processing/build-dependencies.sh) and
[`build-bundle.sh`](../../tools/dv_processing/build-bundle.sh) scripts also run
on Linux with those dependencies installed. Build jobs are bounded to 1–4,
with a default of 2.

```bash
# Compile and verify only the helper bundle on either shipped Linux architecture.
docker build --platform linux/arm64 --target dv-processing-helpers .
docker build --platform linux/amd64 --target dv-processing-helpers .
```

**How to read it:** the manifest check must report schema 1, libplacebo API 387
and positive FFmpeg ABI majors. The build first refuses a dependency image
that was built from other inputs than this tree. The `runtime` stage then
installs the bundle at `/usr/lib/plurx/dv-processing` and requires every helper
to load there and exit with its usage status, with Mesa provider definitions
installed. Neither step runs GPU rendering, media encode or the daemon
suite. Jellyfin FFmpeg 8 remains the production encoder.

The bundle has a private libplacebo directory and an exact source, tool,
parser and library hash manifest. Only renderer subprocesses receive its
`LD_LIBRARY_PATH`; ordinary Vulkan ICD discovery remains unchanged. The snapshot installs the portable Mesa Vulkan providers; no selected GPU or
machine-specific ICD override is baked into the bundle.

`sources/` retains the public dependency archives, libdovi header and locked
Cargo dependencies, static FFmpeg libraries, helper source and build scripts.
`licenses/` retains the upstream and linked Rust crate notices. To rebuild the
bundle from its accompanying source directory, install the documented Linux
build dependencies and hash-pinned `build-requirements.txt`, then set
`PLURX_DV_VENDOR` to an absolute directory holding the vendored `dolby_vision`
and `bitvec_helpers` (they are in `sources/dovi-source.tar.gz`) before
running `build-dependencies.sh` with a new absolute prefix. Run
`build-bundle.sh` with that prefix and a new absolute output directory. The
scripts verify every downloaded archive or header; a mismatch refuses the
build.

## Streaming interface

```text
segment_decode_render SOURCE OUTPUT_DIR VIDEO_INDEX MAX_FRAMES BL_W BL_H EL_W EL_H DEBUG OUTPUT_POLICY [NUT_OUTPUT [START END MAX_PREROLL]] [--held-source-origin N/D]
```

`SOURCE` is a held descriptor for the original timestamped movie when `START`,
`END` and `MAX_PREROLL` are supplied; the older finite-input form remains available
for controls. `OUTPUT_DIR` is a private generation directory. `VIDEO_INDEX` is the absolute stream index.
The accepted output policy is `bt2020-pq-master-clip`: a BT.2020/PQ master-domain
representation, not a target display or a claim that creative trims were applied.

With `NUT_OUTPUT`, the renderer writes RGB48LE NUT packets directly to that held
pipe descriptor, flushing every picture. It keeps one GPU context and a bounded
BL/EL pairing window. The synchronous pipe supplies backpressure; no intermediate
RGB file is created. The consumer must run concurrently and the daemon must own
both children, the shared source fence and their summed resource admission.
Without `NUT_OUTPUT`, the diagnostic path writes `reconstructed.rgb48le` under
a 512 MiB scratch bound. `mux_rgb` exists for replaying that finite raw path.

Both modes write exact rational `timing.tsv` from decoder-observed PTS and
duration; those observations alone do not prove arbitrary stored-container
durations or served interval coverage. They also write fresh, accepted per-picture
`rpus/frame-NNN.nal` files. JSON observations remain on stdout and errors on
stderr; media is on the separate NUT descriptor. A nonzero exit, missing terminal
completion, missing frame or consumer failure invalidates the whole generation,
even when a partial media file or metadata files exist.

The current envelope is 1–64 pictures, BL at most 3840×2160, equal or half-size
EL, bounded HEVC packets and at most 16 queued pictures per layer. Streaming
removes the total RGB scratch bound; it does not remove frame/raster/source
bounds. Window mode seeks the original held source, decodes dependency preroll,
and emits only source PTS in `[START, END)`. Both endpoints are nonnegative `N/D`
with denominator at most `INT32_MAX`; the span is at most three seconds and
`MAX_PREROLL` is 0–512 paired pictures. Window mode also accepts `EL_W=EL_H=0`
to discover equal or half-size EL from the first actual decoded frame before GPU
initialization. The decoder pixel ceiling remains bounded by BL geometry. The three-second envelope admits the
normal 48-picture 24000/1001 entry, whose exact duration is 2.002 seconds.

Window reads share a 128 MiB aggregate budget across probing, seeks and decode;
a seek does not reset it. The file itself may be larger. IO staging is 64 KiB,
individual FFmpeg allocations are limited to 64 MiB, packets to 16 MiB, and
packet count to 4096. These bounds do not establish a total GPU/decoder-memory
budget. The daemon still owns deadlines, resource admission and cancellation.

The input access-unit trace is captured before both decoders. Each emitted
picture must match exactly one coded picture and its fresh RPU. The helper
exports original timestamps and coded access-unit/RPU hashes. Full decoded
BL/EL and RGB hashes are optional diagnostics: set `PLURX_DV_FRAME_HASHES=1`
(or the existing 64×64 debug mode) to emit them. They do not provide an
independent post-encode playback check, so production skips their pixel scans.
A later paired PTS at or beyond `END` proves the requested boundary. Its RPU
belongs to a later window and is not interpreted for this one. Unsupported
metadata there therefore refuses the later window, while the completed earlier
window remains usable. Preroll and every emitted picture still require valid
metadata and matching layer timestamps.
Natural EOF requires the final observed picture to reach `END` and agree in both
directions with the declared video extent within one source tick. Unknown or
inconsistent extent refuses. These observations establish source membership;
the serving layer must separately verify its output frame grid and packaging.
NUT preserves source PTS here but does not serialize explicit packet durations;
`timing.tsv` remains the separate duration record.

### Real P7 curves share the validated public mapper

The [shared metadata validator](../../tools/dv_processing/dv_metadata.h) admits
actual decoder-attached `AVDOVIMetadata` for both base/RPU and paired FEL.
The same BL frame must carry a fresh raw RPU; production independently binds
that original NAL hash, PTS and duration to the coded AU. Decoder metadata alone
never supplies a missing current RPU. Existing raw-parser refusals for reused
RPUs, normalization, filtering, partitions, representation and active area stay
in force. The same validation runs on preroll and emitted pictures, regardless
of hardware import or host copies.

Each component has 2–9 strictly ordered ten-bit pivots, at most 8 pieces,
polynomial orders 1–2 or MMR orders 1–3. Fixed coefficients have 23 fractional
bits and the public API's binary32 projection; exact preservation of every
fixed-point LSB is not claimed. Bounded section offsets, extension arrays,
coefficient ranges, rational matrices/offsets and finite projected transforms
are checked before `pl_map_dovi_metadata`. Signalled pivot clamps and source
matrices are preserved. FEL also requires decoded NLQ/colors to agree exactly
with its fresh parsed raw metadata.

Rust independently validates each original raw RPU with `DvFelMetadata`, reusing
base curve validation plus the fresh P7/FEL and unchanged nonbinding NLQ guards.
The daemon checks rendered polynomial/MMR counts against that parse; completed
HDR10 graphs describe conditional methods and per-frame receipts list only
methods actually signalled. Synthetic scalar predicates and P8.1 authoring stay
narrow; no helper JSON claim supplies missing source authority.

The pinned [public mapper](https://code.videolan.org/videolan/libplacebo/-/blob/v7.387.0/src/include/libplacebo/utils/libav_internal.h)
and [public shader](https://code.videolan.org/videolan/libplacebo/-/blob/v7.387.0/src/shaders/colorspace.c)
normalize and reshape BL, add the paired EL's LINEAR_DZ residual, then apply
color transforms. Every BL and EL plane is sampled bilinearly at its own siting
(EL luma co-sited horizontally, centred vertically), from UNORM16 storage holding
each 10-bit code as code << 6. The resampled EL code is rounded to an integer
before dequantization: NLQ offset is in EL codes, slope is S/2^23 and threshold
T/2^23, the residual is sign(rr)·((|rr|−½)·slope+threshold) bounded by
`vdr_in_max`, and the exact neutral code contributes zero. This is the native
player's reconstruction, release for release and parameter for parameter;
[the sampling record](DM-PRECISION-STATUS.md#reconstruction-sampling--one-master-for-the-server-and-the-player) has the pixel proof. This
composition has no clamp, so under `pq-bilinear-*` the
[`vdr_in_max` admission](../../tools/dv_processing/nlq_clipping.h) must still
prove clipping cannot bind for any ten-bit EL code, including its rounding
reserve. The measured 512/2048/0/1048576 parameter family satisfies that same
contract; no source-specific override is introduced. The `pq-ccm001-*`
identities compose with [`fel_compose.h`](../../tools/dv_processing/fel_compose.h),
which clamps at `vdr_in_max` as ETSI GS CCM 001 clause 5.4.3.2 specifies, so
they admit any limit inside the field bounds (`nlq_clip_is_bounded`); see
[the composition plan](FEL-REFERENCE-COMPOSITION-PLAN.md), milestone 5.4.

Direct synthetic texture controls without decoder frames retain their original
manual identity projection. The [metadata-only fixture](../../tools/dv_processing/controls/p7_mapping_fixture.h)
and [CPU contracts](../../tools/dv_processing/test_decoded_metadata.c) cover the
observed 8-piece polynomial/third-order MMR shape, coefficient projection, scalar
samples, clamp endpoints, NLQ and malformed metadata. They are authored, unrun
pending completed-delta review. Public-source mapping and synthetic arithmetic
do not establish real-title visual accuracy or independent decoded A/V sync.

### Three clocks share one observed common origin

The [display-target build ledger](DISPLAY-TARGETED-DV-BUILD.md) records the
2026-10-22 positive-origin correction and its pending qualification. The
[core contract](../../crates/plurx-core/src/transcode/dv_processing.rs),
[held-probe reader](../../crates/plurxd/src/transcode/source_preparation.rs)
and [runtime](../../crates/plurxd/src/dv_runtime.rs) keep three clocks:

| Clock | Contract |
|---|---|
| Original source | Coded, decoded BL/EL/RPU, NUT and receipt picture keys retain original PTS and durations. |
| Film global | Compare `source PTS - O` to the zero-based frame grid within one original source tick. |
| Generation output | Existing AAC preroll and generation-local encoder timing remain in force. |

`O` is the exact selected video's `start_pts × time_base`, validated against
an observed held FORMAT origin. Producer-default zero is distinct from observed
zero. Missing, negative, overflowing or differing origins explicitly refuse the
bounded route; the selected-video clock never replaces the soundtrack clock.
The same held source fence owns the probe and every window, and source drift
continues to invalidate publication. The observation digest binds the common
origin, its held FORMAT/selected-video probe provenance, selected stream,
epoch and absolute window bounds along with original coded-picture keys and
hashes.

For film boundary `b`, the requested absolute endpoint is
`O + max(0, b - source_tick)`. Seek uses that absolute endpoint in the selected
stream's time base, preserving all three-second/frame/byte/preroll limits.
Production windows append `--held-source-origin N/D` after any existing
mode/export/title arguments. The argument comes only from the typed held common
origin already checked in Rust. The helper requires an exact nonnegative value
representable in its actual selected stream's tick clock, and requires the
absolute window to begin at or after that origin. Its completion reports
`observed_held_format_and_selected_video_probe`; Rust requires that exact
provenance and rational equality with the frozen origin, including when zero.
A missing or contradictory held probe still refuses before helper execution.

Partial demux timing is not source-epoch authority. Diagnostic308 observed both
FORMAT and selected-stream start times missing after bounded discovery; four
reordered packet reads later changed the stream start to0.208 seconds, while
the held probe's common origin remained0.125 seconds. Early versus deferred
discard produced identical results. Reading until nonmissing, taking the first
packet/minimum sample, increasing budgets or defaulting to zero cannot replace
the held observation. Original packet/frame PTS and DTS are never rewritten.

The declared-duration EOF endpoint is `frozen_origin_ticks + AVStream.duration`,
with checked addition and the existing one-tick comparison. A Matroska
`DURATION` tag remains an absolute endpoint. Neither path uses a mutable partial
`AVStream.start_time`. The old CLI without the held-origin option exists only
for private controls with actually observed zero; missing or nonzero legacy
origins refuse. Its `observed_stream_start_time` provenance cannot satisfy a
production receipt.

For an observed common origin of 1/8 second at 24000/1001 fps, film window 0
maps the original first 48 source keys to output frames 0–47. Window 1 starts
at source 2.126 seconds and window 360 at 720.844 seconds, each including the
existing 1 ms membership allowance. The soundtrack retains `-itsoffset
-0.125000`, so audio starting 10 ms after the video keeps that relationship.
Argument regressions establish clock handling; the physical harness checks
encoded cadence/geometry and final AAC codec/rate/channels, and does not
independently measure decoded audio/video synchronization.

The authored regressions are
`common_source_origin_preserves_absolute_keys_across_film_windows`,
`common_source_origin_bounds_are_absolute_exact_and_seek_stable`,
`dv_origin_requires_matching_observed_held_format_and_selected_video` and
`renderer_receipt_requires_exact_observed_held_common_origin`. Execution and
native acceptance are recorded separately in the build ledger. The held CLI
and strict provenance regressions are
`held_origin_window_arguments_bind_the_exact_epoch_before_absolute_bounds` and
`renderer_receipt_requires_exact_observed_held_common_origin`. The CPU-only
[`test_held_source_origin.py`](../../tools/dv_processing/controls/test_held_source_origin.py)
control includes the actual helper and checks frozen origins against missing
and changing demux starts, exact tick representation, bounds, overflow, legacy
refusal and declared-duration EOF arithmetic. These new controls are authored;
execution awaits independent review and native qualification.

The encoder must preserve the input time base (`-enc_time_base -1` in the
exercised FFmpeg path), source PTS and color interpretation. RGB is full-range
BT.2020/PQ; the encoder control explicitly converts to limited BT.2020 NCL,
center-sited YUV420P10 before Main10 encoding. Applying an additional DV reshape
to these reconstructed pixels would apply that operation twice.

For P8.1, run `author_p81` on the encoded video with this same generation's
timing and RPUs. Its [authoring contract](../../tools/dv_processing/AUTHORING.md)
describes the exact association, unchanged coded base, metadata adaptation,
explicit Matroska presentation durations and final MP4/HLS verification still
required. Its output is an intermediate, not a served session.

## Focused validation and limits

```sh
cc -std=c11 -Wall -Wextra -Werror \
  tools/dv_processing/test_nut_timing.c -o /tmp/test-nut-timing
/tmp/test-nut-timing
python3 tools/dv_processing/test_stream.py \
  --helper /absolute/output-bin/segment_decode_render \
  --source tools/dv_quality/backends/combined/source.mkv \
  --output /absolute/new-control-directory
```

The streaming command requires FFmpeg/ffprobe with libx265 and zscale on PATH
and the runtime loader/driver environment above. It compares actual raw and
pipe-rendered bytes, checks encoded exact PTS/RPU association and checks the
actual SIGPIPE result after the consumer closes. `--upper-source` optionally
adds the separately generated 3840×2160 BL/1920×1080 EL one-picture control;
a general 4K movie is not a substitute for that synthetic input.

Validation retained for this change:

- The frozen renderer passed 28 focused guard/mux controls. A nearest-neighbor
  tie bug originally produced a 1197-code error; a deterministic positive
  1/64 reference-pixel bias corrected it. All 80 sampled 4K points, including
  40 tie points, then agreed within one RGB code at the unchanged bound.
- A separate spatial chroma control compared all 49,152 pixels within one code.
  This defined the earlier point-sampling policy, not normative Dolby interpolation.
  It was replaced on 2026-11-12 by the native player's bilinear contract
  ([the sampling record](DM-PRECISION-STATUS.md#reconstruction-sampling--one-master-for-the-server-and-the-player)); the two bullets above
  describe the retired renderer.
- Actual streaming controls passed raw/pipe byte equality, reordered encode
  with exact source PTS, closed-consumer refusal and one real 4K encoded picture.
- Review added checked NUT clock scaling, including the complete interval end;
  focused integer-boundary tests and the final small pipe controls passed.
- P8.1 authoring passed source-bound reordered six-picture and one-picture 4K
  controls, including unchanged encoded base bytes and decoded HDR10 pixels.

The controls used software Vulkan and a two-CPU/two-GiB container limit.
Those are experiment caps, not measured consumption or production concurrency
budgets. These correctness checks do not establish real-time playback, physical DV
rendering or independent Dolby conformance. The later [matched resource
comparison](DV_HDR_PROCESSING_STATUS.md#16-first-matched-real-source-resource-comparison)
records one real-source FEL/base/ordinary window with the same NVENC recipe.
The production default Jellyfin FFmpeg 8 runtime still needs end-to-end acceptance;
the exercised encoder was the retained FFmpeg 5.1.9/libx265 3.5 control runtime.

Only focused controls run on this task. The full suite runs once on the completed,
frozen effort branch; Windows validation is waived for this effort. No merge
coordinator handoff is authorized.

## Master-domain metadata policy

The accepted reconstruction subset is fresh P7 FEL with the documented identity
reshape and source matrix, 10-bit BL/EL and 12-bit reconstructed signal. The
renderer applies the FEL residual and source color conversion. It does not apply
Dolby display trims, crop the picture, or certify a Dolby display mapping.

L2 trims, L3 statistics offsets, opaque L4 anchors, a valid nonempty L5 active
rectangle and short L8 trims (length 10) may accompany this master reconstruction.
Their original values remain in the exported RPU. The P8.1 author verifies exact
preservation of these fields while removing the mapping already baked into the
new base pictures. HDR10 output cannot carry those Dolby display instructions;
its effective report must keep creative-trim application false. Longer L8 forms
and the other unsupported metadata forms still refuse.

The pinned renderer omits `vdr_in_max` clipping. Admission therefore proves that
clipping cannot bind for **any** supported 10-bit EL code, using the maximum
LINEAR_DZ residual at the farthest endpoint. The decision uses integer arithmetic
and reserves 2^-16 rounding headroom for the binary32 shader. A limit of 0.125
with offset 512, slope 2048/2^23 and zero threshold passes; a limit that actually
clips the same residual refuses. The focused arithmetic regression is:

```sh
python3 tools/dv_processing/test_metadata.py
```

This is a supported-subset policy, not a claim that every P7 movie, or every
Dolby Vision profile, can use the helper. Unsupported input retains the ordinary
playback fallback.

The focused retained-metadata graph replay uses generated 64×64 BL/EL controls,
not copied movie content. It covers a nonzero-start original-source window,
pre-GPU metadata refusal, inconsistent EOF extent, actual P8.1 RPU roundtrip,
unchanged encoded base and unchanged DV-disabled decoded pixels:

```sh
sh tools/dv_processing/controls/replay.sh \
  /absolute/new-scratch /absolute/accepted-dependencies /absolute/pinned-dovi-source
```

The same replay runs `run_window_boundary.py`: 48 valid pictures followed by
18 pictures with an invalid active-area RPU. Both FEL and base-only processing
must emit and decode all 48 pictures in `[0, 2)` and refuse `[2, 2.75)`. The
boundary picture remains subject to paired timestamp and duration checks.

The dependency root contains `ffmpeg-prefix`, `prefix`, `include` and `lib` as
above. This focused ARM64 control recipe uses the retained image
`sha256:96951921bc396f9fb96e579d9c15b83abe8b488390f8a7851c3754b2d96114c9`,
Rust 1.97.1 and the committed public fixture-generator lockfile. Its separate
software encoder is FFmpeg 5.1.9/x265 3.5. The recipe refuses an existing scratch
directory and copies only control inputs and helper sources into the new one.
It is not a clean deployment bootstrap or a substitute for native worker checks.

## One-fragment P8.1 packaging

The author accepts an optional final `fmp4` argument. It writes one init and one
fragment, retaining absolute timestamps and the adapted per-frame RPU. This
mode requires a keyframe-led, non-reordered, uniform contiguous frame grid.
After the header establishes the output clock, every PTS and duration must
rescale exactly, spacing must be positive and smaller than `INT_MAX`, and the
complete endpoint must fit `INT64_MAX`. An init-only file left by refusal must
never be published. The serving layer owns explicit source-to-output mapping.

The sample entry is `hev1`, because encoded base packets retain in-band parameter
sets. Retagging these samples as `hvc1` would misdescribe them. Device acceptance
and final HLS publication remain integration checks; this helper alone does not
prove them. The focused replay includes the actual author's output-clock guard
with endpoint, nonunit input clock and timestamp-spacing boundaries.

The `gpu_runtime` trace records the selected Vulkan device and driver UUIDs,
API/driver versions, vendor/device IDs and device type from the actual physical
device. The worker binds this observation separately from helper/library hashes;
a configured GPU name or an available driver is insufficient. Diagnostic digest
mode must preserve every output byte and all required source/timing observations.

## Base-only Dolby Vision processing

Append `base-rpu` to the window invocation and supply zero for both EL dimensions
to process one decoded base layer. This mode accepts the supported fresh
P5/compatibility-0, P8/compatibility-1 and P7/compatibility-6 inputs, using the
public libplacebo AVFrame uploader and Dolby metadata mapper. Polynomial and
MMR reshaping and the source RPU color transform are applied once. There is no
EL decode or residual contribution; the corresponding observations explicitly
report no FEL/NLQ. Unsupported metadata, reuse, profiles and timing still refuse.

The `accepted_source_base` event binds each decoded base picture to its actual
RPU, profile, source geometry and timestamp. `base_processing_complete` records
one decoded layer. This is a separate operation set for the daemon selector;
a FEL receipt must never be reused for base-only processing.

Thirteen focused controls cover five mapping families, P7 with omitted FEL,
unsupported or missing metadata, frame bounds, declared EL refusal and explicit
diagnostic mode. Replay them with the same dependency prefixes:

```sh
sh tools/dv_processing/controls/replay_base.sh \
  /absolute/new-base-controls /absolute/dependency-root /absolute/dovi-source
python3 tools/dv_processing/test_metadata.py
```

The generator uses the pinned Rust 1.97.1 toolchain and public dependencies; the
replay reuses the tiny encoded fixtures and compiles the actual helper. A separate
scalar RGB48 comparison exceeds its declared four-code tolerance: P5 reaches six codes
and the two P8 controls reach 27. That failure is retained. A later comparison
after the same Main10 encode finds identical P5 YUV and at most one chroma code
of difference for P8; this diagnostic does not turn the earlier bound into a
pass or establish general visual improvement.

Finite RGB48 packing now shares one conversion function. It preserves the
previous clamping and rounding, including signed-zero behavior. Its focused
regression compares the actual shared function with the previous expression
over 1,830,864 finite inputs and four rounding modes. Decoder thread counts
remain one per layer; the separately measured four-thread experiment requires
explicitly increased worker admission and is not a production default.
