# Encoder handoff — what the FEL route moves, and how to compare a device-resident one

This directory holds the offline harness for §5.6 of the Hades comparison proposal: hand composed frames to the encoder on the GPU. The proposal lists it as a high-priority experiment and states that no end-to-end gain is established. Nothing here changes a live encoder recipe or policy. The experiment design is Astra's: the same node, codec, grade, segment and bitrate for both arms, measuring p95 frame time, first-segment latency, sustained speed, peak memory, simultaneous streams and pixel equivalence. Subtitle-burn transfers are measured separately.

Three quantities are kept apart throughout. Do not read one as another.

| Quantity | What it is | Where it comes from |
|---|---|---|
| Logical payload | Frame bytes × frame rate. 3840×2160 yuv420p10le at 24 fps is 24,883,200 B per frame, 597,196,800 B/s: the proposal's "about 597 MB/s". Ten of every sixteen bits carry signal, so the packed payload is 15,552,000 B per frame | `handoff_model.py`, computed |
| Modelled copies | Bytes each stage of a route moves per frame, read from the source below. Each stage is marked `traced` or `assumed` | `handoff_model.py`, a model |
| Measured traffic | Counters captured on a node during a run, each naming its source | run records, `handoff_metrics.py`. The model never fills a measured value |

## Current route — traced from source

The production streaming window, from `crates/plurxd-media-core/src/dv_segment.rs` ("Owned FEL helper -> timestamped NUT -> existing encoder"):

1. **Decode.** VA-API surfaces on the admitted render node are mapped into the renderer without a host copy (`segment_decode_render.c`, around `PLURX_DV_DECODE_DEVICE`).
2. **Compose and convert on the GPU.** libplacebo composes the FEL into a 16-bit RGBA texture. `yuv420p10.h` converts it to BT.2020 NCL limited-range 10-bit 4:2:0 in three R16 planes: one compute pass, or one fragment pass per plane.
3. **Download.** `pl_tex_download` copies the three planes into one of two host-mapped buffers when the device offers them, without waiting (`dv_yuv10_init`, `dv_yuv10_export_color`). Otherwise it copies into malloc'd buffers.
4. **Pipe.** A writer thread waits on that buffer, then writes the frame into the encoder's fd3 as one NUT packet (`segment_decode_render.c`, `writer_main` and `write_frame`). The kernel copies it in, and ffmpeg copies it out.
5. **Repack.** The encoder's filter is `setparams=...,format=p010le,settb=...,setpts=...` (`crates/plurx-core/src/transcode/vod.rs`, `vod_completed_reconstructed_pipe_args`). It moves the ten significant bits to the top of each sample and interleaves Cb and Cr. That is a CPU read and write of the whole frame.
6. **Upload.** On VA-API, `hwupload=extra_hw_frames=4` copies into a VA surface. On NVENC, the encoder copies system-memory p010le into its input surface.

Per frame, that is one device-to-host crossing, one host-to-device crossing and four host copies of 24.9 MB at 4K. A device that lacks host-mapped buffers adds one more host copy (`assumed`: libplacebo internals).

The finite qualification route is different and heavier (`fel-finite-rgb48`). It downloads RGBA32F (133 MB at 4K), packs it to rgb48 on the CPU, then passes it through two temporary files and the NUT mux before the encoder converts it. It is not the streaming window.

### Subtitle burn is a separate route

The reconstructed recipe refuses a subtitle burn (`vod_completed_reconstructed_pipe_args` returns "unsupported reconstructed VOD recipe" when `subtitle_burn` is set). Burn never rides on the FEL pipe today. On Linux, a burn composites with ffmpeg's `overlay` in system memory and uploads after the composite (`crates/plurx-core/src/transcode/mod.rs`, the bitmap overlay graph). Its traffic is therefore a download, an overlay read and write, and an upload. It is modelled as `burn-cpu-overlay`. `handoff_metrics` refuses a burn run on a FEL route and refuses to compare burn runs with FEL runs.

## What runs here

| File | Purpose |
|---|---|
| `handoff_model.py` | Routes and stages: the two production streaming routes, the finite route, two device-resident candidates and the burn route. Gives the logical payload and modelled copies per frame and per second |
| `handoff_metrics.py` | Validates run records and computes Astra's metrics. `compare()` refuses arms whose controls differ and claims a gain only under the rule below |
| `handoff_equivalence.py` | Frame-by-frame pixel equivalence. Either side may be yuv420p10le or p010le. Bit-exact by default, with per-frame SHA-256 and the first difference located. Also a CLI |
| `handoff_stages.py` | Reads the window helper's `frame_stages.tsv` and says where each frame's wall time went: decode, GPU submission, GPU completion or the encoder pipe, with composition's GPU pass times. It names the stage that sets the pace |
| `handoff_bench.py` | Offline measurement of the two host-side stages (pipe and `format=p010le` repack), each verified against an independent unpacking |
| `results/host-stage-offline-20261212.json` | Historical 4K24 evidence with reference conversion inside the timer. Excluded from speed claims |

Tests: `python3 -m unittest tests.operations.test_encoder_handoff` (also part of `make operations-check`). The repack test needs `ffmpeg` and is skipped without it.

### Metric definitions

- **Frame time**: interval between consecutive frame completions within a stream. The first interval is startup and is excluded. The nearest-rank p50, p95 and p99 are pooled over all streams.
- **First-segment latency**: time from stream start to the first segment being available, per stream. The maximum and median are reported.
- **Sustained speed**: steady-state frames per second divided by the source rate, per stream. The slowest stream is reported.
- **Peak memory**: host RSS high-water mark, as a maximum and as a sum over concurrent streams. GPU memory is reported where the node gives it, and as `unmeasured` otherwise. A device-resident handoff moves encoder surfaces into GPU memory, so host memory alone could show a gain that is only a relocation.
- **Simultaneous streams**: the largest number of overlapping post-warmup streams. Comparisons require a common steady window containing at least one complete interval per stream. Frame times and speeds use those shared intervals. Without that window, individual run summaries report whole-stream figures and zero simultaneous real-time streams. At a fixed load, every stream must hold at least 1.0× in the common window to count toward real-time playback. Compare each stream count separately when sweeping capacity.

### Gain rule

Use `plurx-encoder-handoff-run/2` records as described in `handoff_metrics.py`. Give each independent capture a unique `run_id`. Capture every completion and two ordered lists of canonical SHA-256 digests per stream, `input_sha256` at encoder input and `output_sha256` after decoding. Compute digests from saved samples outside the measured interval. Use the same source window for every stream, including all repeats.

Call `compare(baseline_runs, candidate_runs, {"input": input_report, "output": output_report})`. Generate each report with `handoff_equivalence.compare_streams` on the respective baseline and candidate frames. Both reports must match the raster and complete frame count with zero tolerance and identical hashes at every index for every stream in every capture. Missing or partial evidence cannot establish a gain.

Use one matched encoder pair at a time, either streaming NVENC against CUDA with `hevc_nvenc` or streaming VA-API against DMA-BUF with `hevc_vaapi`. Keep burn-only comparisons separate. Match the stream count, node, codec, encoder, grade, segment length, bitrate, raster, rate, source hash and window. Each metric requires at least three independent runs per arm and every candidate must beat every baseline on that metric. Check the metric name before interpreting a gain. A lower host RSS alone says nothing about total memory or speed.

## Stage attribution on a node

Every window the helper runs writes its own `frame_stages.tsv` in its private evidence directory, with frames numbered from 0 in that window; in a multi-window run the first window's file sits next to `stages.tsv`. Like `stages.tsv`, it is diagnostic only and nothing reads it back to decide anything. Each `frame` row gives five wall-clock spans in microseconds:

| Span | Thread | Meaning |
|---|---|---|
| `between` | render | Decode, pairing and bookkeeping since the previous frame's handoff. The first frame starts at GPU readiness |
| `submit` | render | GPU submission up to the export handoff: map or upload, compose, render, export and the download request |
| `handoff` | render | Waiting for the writer to finish the frame before. This is backpressure |
| `gpu_wait` | writer | Waiting for this frame's download to complete |
| `write` | writer | The blocking NUT write into the encoder's pipe. This is the encoder's consumption rate |

In `pq-ccm001-*` windows, which compose the layers with `fel_compose.h`, a closing `gpu` row gives composition's four GPU pass totals over that window and how many timer queries the GPU answered. Other output policies do not compose and write no `gpu` row. The two threads overlap, so the slower one sets the pace. `handoff_stages.attribute()` excludes the first frame and reports each span's median, p95 and total. A render thread whose median handoff is at least 10% of its cycle is paced by the writer. The pacing stage is then the larger of `gpu_wait` and `write`; otherwise it is the larger of `between` and `submit`. These are spans inside one process. They do not measure bus traffic or encoder internals, and a large `write` says the encoder side (repack, upload, encode) is slower without saying which part.

## Historical host-stage runs

The archived 4K24 synthetic measurements predate the timing correction. Python reference conversion ran inside the timed loop and could block FFmpeg. Discard those throughput and latency numbers for decisions. The current harness prepares references before launching FFmpeg. By default the pipe checks the first and last frame and the repack checks frames 0, 1 and the last. Selected sample comparisons still contribute to wall time.

The repack already includes input and output pipes. Adding its timing to the separate pipe experiment double-counts transfers. Neither experiment measures GPU crossings, encoding or end-to-end gain.

## Feasible device-resident path

Each candidate needs a proof on the node before any prototype work.

1. **VA-API nodes (`device-vaapi-dmabuf`).** The helper already creates a VA-API device and maps decoded surfaces into Vulkan. The reverse direction would allocate VA P010 surfaces and export each as DRM PRIME (Y as R16, CbCr as RG16). libplacebo would import them as renderable or storable textures, and the existing converter would write `code << 6` straight into them. libavcodec's `hevc_vaapi` would then encode them inside the helper, under the same recipe the daemon admits today (Main10, `async_depth 1`, `bf 0`, one level, the radeonsi compression policy). The helper would emit HEVC packets on fd3 instead of raw frames, and the existing ffmpeg would keep the audio and the fMP4 mux with `-c:v copy`. Per frame, only the bitstream leaves the GPU: about 5 MB/s at 40 Mb/s, against 597 MB/s logical.
2. **NVIDIA nodes (`device-nvenc-cuda`).** Exportable Vulkan memory would be imported into CUDA and passed to NVENC as a CUDA input, with one copy that stays on the device. The same in-process, packets-on-fd3 shape would apply.
3. **What it changes.** Encoder argv validation in `dv_segment.rs` would split in two: the helper's encoder recipe, and a copy-only muxer. Encoder cancellation and thread admission would move with the encoder into the helper. This is an architecture change to the producer and needs its own reviewed design. It is not a recipe tweak, and it is not proposed until a baseline shows the transfer limits a metric.

## What the lab runs established

On lab3 (Intel iGPU, VA-API, pinned Jellyfin encoder, synthetic 4K FEL window), the `fel-streaming-vaapi` baseline ran three or more repeats with one and two streams, on December 13 and again on December 19 (UTC receipt dates) with `frame_stages.tsv`. In all 18 streams of the December 19 runs the producer was paced by the encoder pipe. The helper needed about 12–20 ms per frame and then waited 33–250 ms on the NUT write. Fed from a file, the encoder side cost about 10 ms per frame to read, 6 ms to repack, 31 ms to `hwupload` (CPU) and 65 ms to encode (waiting on the hardware at `-async_depth 1`). So the stages a device-resident handoff removes are a large share of the frame time but not most of it. The receipts are in the Hades comparison handoff, `section-5.6/hardware-20261213` and `section-5.6/hardware-20261219`. These are bounds from a shared, loaded host, not a gain claim.

## Evidence still needed

1. **NVENC baseline and an unloaded host.** Record `fel-streaming-nvenc` at 4K24 the same way, and repeat the VA-API split on a host without competing load. Measure PCIe rx/tx on discrete GPUs. On integrated GPUs there is no PCIe crossing, and memory-bandwidth counters stand in for it. The lab runs used `pq-bilinear-yuv420p10-v1`, which does not compose, so their all-zero `gpu` rows measured nothing (the helper now omits the row there). Splitting the GPU's share of submission needs a `pq-ccm001-*` run.
2. **Separate burn runs** on `burn-cpu-overlay`, under the same controls with a bitmap subtitle on.
3. **Interop probes per node.** On VA-API nodes, check that a VA P010 surface exports and imports into libplacebo as a writable R16 plane plus a writable RG16 plane. On NVIDIA nodes, check Vulkan-to-CUDA external memory with NVENC CUDA input.
4. **Encoder determinism.** The same p010le input encoded twice must give the same bitstream on each encoder and driver. Only then can decoded-output equivalence serve as a gate rather than a tolerance.
5. **Decision.** Build the device-resident prototype only if the baseline shows that the transfer and repack limit p95, sustained speed or simultaneous streams. Then compare the arms with `compare()` and both equivalence checks: encoder input, and decoded output.
