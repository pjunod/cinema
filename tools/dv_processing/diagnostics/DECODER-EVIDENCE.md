# FEL decoder surface evidence

Run the existing `segment_decode_render` command with
`PLURX_DV_DECODER_EVIDENCE=1` in a fresh private output directory. Use the
normal `PLURX_DV_DECODE_DEVICE` setting for a VA-API comparison and omit it
for the software control. Keep `decoder-evidence.jsonl` alongside the normal
renderer observations and the exit status. A window run retains one receipt
in its first output directory for the lifetime of the decoder contexts.

The receipt has one row for each attempted decoder worker (`bl` and, when
used, `el`). `peak_live_surfaces` counts concurrent FFmpeg VA-API pool
checkouts through the last buffer reference, including decoder references and
references retained for pairing and export. `tracking_dropped` marks a lower
bound when a checkout could not be observed. `surface_evidence` is
`observed` when the observer tracked checkouts, or `partial` when it also
missed some. A VA-API decoder that returned frames without a recorded peak
reports `unavailable`. A worker with no returned VA-API frames and no
tracked or missed checkouts reports `not_observed`. Both statuses leave the
peak as JSON `null`. `max_fixed_pool_size` reports the largest fixed pool
size seen at checkout. Pool observations measure FFmpeg references and
pool capacity. GPU memory residency, bytes and driver-internal allocations
require backend-specific evidence.

`allocation_calls` covers calls into FFmpeg's VA-API buffer allocator.
`slow_allocations` counts allocator calls taking at least 1 ms and
`max_allocation_us` reports the maximum duration. These timings include
call overhead and scheduling delay. `allocation_errors` counts all failed
calls, and `fixed_pool_enomem` counts `ENOMEM` with a fixed pool. Compare those
values with the peak and fixed pool size to investigate allocation stalls.
The worker's renderer or decode time and ordinary codec `EAGAIN` do not count
as surface allocation stalls.

`device_reason` reports an unavailable device or missing HEVC Main10
support before either decoder starts. `format_fallbacks` counts negotiations
where VA-API was requested but disappeared from the offered formats.
`vaapi_frames` and `software_frames` show what each decoder actually returned.
An import failure that keeps VA-API decode and copies through host memory is
reported separately as `vaapi-host-copy` in the normal renderer observations.
A decoder refusal can write a partial receipt with `outcome` set to `refused`.
An interrupted process or an error outside the decoder may leave an empty or
missing receipt. Use the exit status for output acceptance.

## Hardware measurement still required

Capture identical bounded windows on the qualified Linux VA-API backends and
use the software run to check output and pairing. Include 2160p FEL, an unknown
or larger reference budget, a worst-case pairing skew, and a format or device
fallback. Record the build, driver, coded level, observed frame counts and
whether any surface checkouts went untracked. Compare the observed peaks and
stalls with the existing 16-picture pairing window plus four extra frames and
with the proposal's 8-reference comparison point at 2160p (16 when unknown).
The reference count and the extra frames cover different consumers. Keep
native NVDEC results separate and use backend-native telemetry for its internal
decode surfaces. The FEL receipt covers the VA-API helper path.

The synthetic regression in `test_decoder_evidence.c` uses in-memory FFmpeg
buffers to exercise reference lifetime across clones, independent BL and EL
peaks, fixed-pool errors, the timing threshold and fallback selection. It
requires neither a decoder device nor licensed sample media.

With the helper's FFmpeg and libplacebo development packages on
`PKG_CONFIG_PATH`, build and run from the repository root using a private
scratch directory set in `TMPDIR`.

```sh
cc -std=c11 -Wall -Wextra -Werror -Wno-unused-function \
  $(pkg-config --cflags libavcodec libavutil libplacebo) \
  tools/dv_processing/test_decoder_evidence.c \
  -o "$TMPDIR/test_decoder_evidence" \
  $(pkg-config --libs libavcodec libavutil)
"$TMPDIR/test_decoder_evidence"
```
