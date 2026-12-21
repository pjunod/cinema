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

**Input by untimed capture (opt-in).** Hashing encoder input inside a timed run paces the producer. A device-resident candidate's encoder input exists only in a GPU surface. `compare(..., input_capture={"builds": {...}, "determinism": {...}})` therefore accepts the input report from an untimed capture under these conditions:

- The untimed capture used the timed runs' builds: every run's `build_sha256` equals its arm's build.
- Every timed stream still decodes to the output report.
- The encoder is attested deterministic: at least two encodes, one bitstream.

Results established this way carry `equivalence: "exact output; input by untimed capture"` and the extra rule text. The default stays strict. Report both verdicts.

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

All receipts are in the Hades comparison handoff, under `section-5.6/hardware-20261213`, `hardware-20261219` and `hardware-20261220` (UTC receipt dates). Each directory's `RESULTS.md` has the argv, hashes and every number. All of it comes from lab3: an Intel Iris Xe iGPU, VA-API, and a synthetic 4K FEL window of 48 frames on a shared host.

**Baseline (`fel-streaming-vaapi`).** In every stream of the December 19 and 20 runs, the producer was paced by the encoder pipe. Fed from a file, the encoder side spent about 24 ms of CPU per frame on read, repack and `hwupload` before the hardware encode. That is the work a device-resident handoff removes, and the baseline meets the decision gate below. `hevc_vaapi` was deterministic: six encodes of one input gave one bitstream.

**Interop probe.** A VA P010 surface from an encoder frame pool exports as one DMA-BUF (Y-tiled, both planes in one object). libplacebo imports it as storable R16 and RG16 planes, and a GPU write reads back exactly. One detail matters for the import: `pl_shared_mem.stride_w` is the row pitch in bytes.

**A/B against a measurement prototype (`device-vaapi-dmabuf`).** The prototype was never shipped. Its candidate writes `code << 6` into encoder-pool VA surfaces with the existing converter, encodes in the helper with libavcodec `hevc_vaapi` under the shipped recipe, and sends HEVC packets on fd3 to an `-c:v copy` mux. Both arms used one libavcodec build, rebuilt from the dependency image's own FFmpeg sources with `hevc_vaapi`, because the pinned dependency FFmpeg enables no encoders. Each arm ran three interleaved repeats at 1, 2 and 3 streams.

- **Equivalence.** The encoder input was byte-identical: the candidate's surfaces against the baseline's shipped `p010le` repack, 48 of 48 frames. The decoded output was byte-identical, 48 of 48, and every timed stream in both arms decodes to those hashes.
- **One stream.** p95 frame time fell by about 30%, sustained speed rose from about 1.1–1.3× to about 1.7–2.3×, and host RSS fell from about 550 to 166 MiB. All three separate in every repeat, and DRM resident memory is unchanged.
- **Two streams.** p95 and RSS separate; speed does not.
- **Three streams.** Only RSS separates.
- **CPU.** CPU per stream fell by about 80%.
- **Simultaneous streams.** Neither arm sustains two real-time 4K streams. Once the transfer is gone, the shared hardware encoder caps total throughput at about 33–35 fps.
- **Verdict.** The strict `compare()` establishes no gain. The timed runs carry no per-frame `input_sha256`, because in-helper hashing slows the producer to about 0.17× and the candidate's encoder input exists only in a GPU surface.
- **Opt-in verdict.** Input by untimed capture, from the same builds: every timed MP4 is byte-identical to its arm's untimed capture, 20 encodes per arm and one bitstream each. Two caveats apply to this verdict. The mode was adopted after the strict results were seen, and it is recorded in the effort as a decision for review. The records' `build_sha256` values were added after capture, from binary hashes read on the host. Under that mode, `compare()` establishes:
  - 1 stream: p95, sustained speed and RSS
  - 2 streams: p95 and RSS
  - 3 streams: RSS only

**Subtitle burn (`burn-cpu-overlay`).** The production lab3 graph for a Dolby Vision burn was measured against the same graph without the overlay. That graph is `DoviPassthrough`, then the bitmap overlay at `yuv420p10`, then `format=p010le,hwupload`, then `hevc_vaapi`. The subtitle was the authored PGS track, its 1080p canvas scaled to 4K. The burn costs 46–53 ms of CPU per frame and 155 MiB of RSS per stream. p95 is worse in every repeat at every stream count, and speed is worse at 2 and 3 streams. The cost is in system-memory compositing, which device residency does not touch.

These are bounds from one shared, loaded iGPU host. They are not a production claim.

## Decision and what is still open

The README's gate was met: the transfer and repack limit p95 and single-stream speed on lab3. So the device-resident path was prototyped for measurement and compared. On an iGPU it removes the host transfer and most of the CPU. With exact pixels, it improves single-stream latency and speed. That gain is established only under the opt-in input-by-capture mode; the strict verdict is no gain. It does not add simultaneous streams, because the shared encoder engine is the next limit. Shipping it remains the architecture change described above. It needs its own reviewed design, and a dependency FFmpeg build that enables the hardware encoders in the helper.

Still unmeasured:

1. **NVENC (`fel-streaming-nvenc` against `device-nvenc-cuda`).** No NVIDIA node had room for a claim. Discrete GPUs, with separate copy and encode engines and a real PCIe crossing, are where the stream-count question stays open.
2. **An unloaded host.** Every lab3 run shared the node with production and CI, at 1-minute loads of 4 to 19.
3. **GPU memory on discrete GPUs.** On an integrated GPU, RSS and DRM counters may overlap, so they are reported side by side and never added.
