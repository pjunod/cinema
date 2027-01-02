# AI subtitles — GPU and NPU acceleration

**Status:** open. Metal and Vulkan variants and their selection are on `main` (§9).
Since 2026-12-27 the Linux image carries the Vulkan engine
([MEDIA-RUNTIME.md](../ci/MEDIA-RUNTIME.md)) and two of three nodes run speech
on their GPU (§7.6). First captions took 5–7 s on 2026-12-31, and 18 s beside a
playback on the same disk (§7.7). The built engines were also measured outside the daemon on two Intel
iGPUs and one Apple GPU (§7.3–§7.5), with the Linux write confinement on one of
the Intel hosts (§9). · **Effort:** E-26E588CD7F
Extends [AI-SUBTITLES-PLAN.md](AI-SUBTITLES-PLAN.md) §3.4 ("GPU: a Vulkan
variant of the engine … used only where its self-test passes on that node")
and stays inside [PROGRESSIVE-SUBTITLE-TRANSLATION-PLAN.md](PROGRESSIVE-SUBTITLE-TRANSLATION-PLAN.md).
Sections 1–5 are the design as reviewed before the build; §9 records what was
built and where it differs.

Every number below is tagged **measured** (with its source) or **unmeasured**.

## 1. Where the time goes today

Measured, one sample, build `c71a514517`, media1, viewer at 10:00
(`subtitle_ttfc` log): first cue 13.2 s. Prepare 3.6 s (a language-detection
pass), first-range inference 8.0 s, everything else under 1.5 s.

From the code:

- Each 40 s window (30 s core + 5 s each side) starts a new `whisper-cli`
  with `--no-gpu`; the model is read from an inherited descriptor every time.
- Language detection starts up to three more processes, one per 30 s probe.
- The packaged engine is built with every accelerator off. The runtime image
  already carries the Vulkan loader and Mesa drivers, and `docker-hardware`
  already maps `/dev/dri`.
- Text translation is Marian (`opus-mt-mul-en`) on candle, in-process,
  `Device::Cpu`, two threads, one cue at a time, greedy.

**Unmeasured:** how the 8.0 s splits into process start, model load and
inference, and what any GPU backend does on the three nodes. §7 measures both
before anything in §2–§4 is built.

## 2. Engine variants (execution detail, same contract)

The manifest has one execution variant today, `whisper-cli-avx2`, chosen per
node from CPU features under the single adapter contract
`whisper.cpp-1.9.2-cpu-v1`. Accelerated builds are further variants:

| Variant | Build | Runtime needs |
|---|---|---|
| baseline, avx2 | as today | none |
| `vulkan` | `GGML_VULKAN=ON`, shaders compiled at build | `libvulkan.so.1`, a hardware ICD and a render node |
| `metal` (macOS package) | `GGML_METAL=ON`, shader library embedded | system frameworks only |
| `openvino` | see below | not planned unless row B forces it |

- **The adapter contract does not change.** Verified: asset identity excludes
  the engine digest (`store/subtitle_translation.rs:267-293`), segment
  provenance accepts any valid digest, and stored tracks are recognised by
  the adapter string (`store/downloaded_subtitles.rs:152`). Ranges of one
  asset can already come from different engines and nodes.
- **Seams.** Row M showed cue boundaries differ between builds. Ranges from
  different variants meet under the progressive plan's deterministic
  clipping rule, so row Q must qualify mixed-variant seams, not only text.
- **Variants are hard-wired today** to exactly one, on linux-x86_64
  (`subtitle_models/artifacts.rs:292-310,417`; `build-subtitle-engine:79-82`).
  Metal on macOS and anything on arm64 is rejected. The variant table must
  be generalised first, in its own change, in both the Python packager and
  the Rust inspector (the dependency allowlist is duplicated in each).
- **What verification still covers.** The Vulkan variant adds one allowed
  dynamic dependency, the loader. The loader then loads the image's Mesa
  driver, which the dependency list never sees. The honest statement is:
  the engine binary is verified as today; the driver is whatever the pinned
  runtime image carries.
- **Software Vulkan is not acceleration.** The image ships lavapipe. The
  variant selects a physical device explicitly and refuses CPU-type devices;
  a proof that ran on lavapipe is a failed proof.
- **Build.** Shader compilation needs `glslc` and Vulkan headers in the
  engine build stage, which passes only `PATH` today.
- **To verify before building:** that the engine child's clean environment
  can reach the render node, the ICD manifest directory and a writable
  shader cache.
- **OpenVINO** breaks two invariants: it needs a large dynamic runtime
  (against the static allowlist), and upstream locates the converted encoder
  from the model's path while the product passes the model as an inherited
  descriptor. Core ML has the same path problem. Neither is planned unless
  measurement shows a gain Vulkan or Metal cannot give.

## 3. Choosing a variant on a node

Selection is by proof on the node, never by configuration or assumption.

- **Receipts must change first.** `subtitle_model_receipts` is keyed
  `(node_id, model_id)` with one `engine_sha256` in a strict JSON shape
  (`store/subtitle_managed_schema.sql:5`,
  `store/background_jobs_transcription.rs:341-355`), so a second variant
  would overwrite the first. The key becomes `(node_id, model_id, engine
  digest)`: a migration of a replicated STRICT table, plus the 16-row read
  limit. This is its own change, before any variant ships.
- **Proof is pass/fail,** by the existing fenced model-operation job and
  fixture, per engine digest. CPU keeps its receipt, so there is always a
  working engine and nothing to enable.
- **Preference is a separate, later step.** The self-test fixture is short
  and start-up dominated, so its wall time is not a speed measurement and
  would flap. Preference comes from one benchmark per (engine digest,
  device, driver) on a representative window, recorded with the receipt.
  Until that exists, a proven hardware variant is preferred only on nodes
  where row A measured it faster.
- **Failure at run time uses the normal path.** The attempt fails and is
  retried by the job machinery; the variant shows the existing job-derived
  `verification_failed` state for this boot, so the next claim picks CPU.
  No in-attempt retry on a second engine, and no receipt deletion (neither
  exists today).
- **Retarget and rolling deploys.** Readiness is per node and engine digest,
  so a target node simply uses what it has proven. The engine ships in the
  same image as the daemon, so a node never sees a manifest newer than its
  inspector.
- **Advisory only.** `GET /api/v1/developer/readiness` lists each variant,
  its proof and why it is or is not in use.

## 4. Keeping the model loaded

A long-lived **engine worker** replaces per-window processes for an
operation's live work on a node.

- A second target built from the same pinned source and a small in-repo
  `main`, linking libwhisper statically: it loads one model on one variant,
  then serves requests over stdin/stdout with a length-framed protocol.
  Requests: detect language, transcribe/translate one window. Audio arrives
  as an inherited pipe per request, as the WAV does today.
- It is verified and started the same way as `whisper-cli` (digest, private
  descriptor, clean environment, process group). No socket, no HTTP server.
- **Lifetime is the demand, not the node.** Prepare starts it; detection and
  the first range use the same loaded model. It exits when the operation has
  had no claimed work on this node for an idle period, or when capacity is
  revoked.
- **Cancellation stays SIGKILL of the process group.** A revoked worker is
  simply gone; the next admitted window starts a new one. No in-process
  abort path to get wrong.
- Its memory (model plus GPU buffers) is charged to admission for as long as
  it lives, which a per-window process never needed.
- The whole-file path (`transcribe_managed`) and `whisper-cli` remain for
  finish work at background priority until the worker has proven itself; the
  worker then becomes the only path, in its own change.

**Whether this is worth building is decided by §7's cold-versus-warm
numbers, and they say no.** Loading the model and starting the process took
0.7 s of a 14.5 s window on Intel Arc (`large-v3-q5_0`, 30 windows,
2027-01-01), and a new process costs about 0.2 s more than a warm one on Apple
silicon (§7.1). The time is inference. NVIDIA spends 0.8 of 2.2 s, but is not
used. The worker is not on the work list, and the detection pass
is better removed by reusing its result (as #2805's provisional head does)
than by keeping a process alive.

Rejected:

- `whisper-server`: adds an HTTP listener and a port to verify and fence.
- In-process (FFI): a crash or hang takes plurxd with it, and capacity
  revocation can no longer kill the work.

## 5. Capacity

What exists (verified): hardware admission is a node-wide session count
(`plurxd-admission/src/admission.rs:55,117-125`); encoder device bindings
are descriptive and resolve only for VA-API. Speech admits with
`hardware_slot: false` and its recheck requires 2–8 CPU threads
(`transcode/manager/construct.rs:1727,1755`). Speech memory is not admitted
at all.

So GPU speech needs real admission work, not a reuse:

- A GPU window takes a **hardware session** from the node-wide count, so
  live hardware transcodes compete with it under the existing rule, and
  live demand revokes it as today.
- Its thread recheck accepts the one or two threads a GPU variant needs.
- **Required before this is frozen:** row I, the effect of Vulkan speech on
  a concurrent VA-API transcode on each node. If the hit is material, GPU
  speech does not run beside a hardware transcode at all.
- Memory admission for speech is out of scope unless §4's worker is built.

## 6. Beyond the cluster nodes

On 2026-12-22 the owner dropped the Mac worker and any change to cluster
membership. Every node uses its own accelerator. On-device captions (6a) are
built and have not run on a device.

**6a. On-device generation on clients.** A client cannot be
an executor of the server's ranges. Publication requires a cluster node and
boot that own the job, are the operation's target, and hold a source binding
they attested by hashing the source
(`store/subtitle_translation_publication.rs:66-100,322-334`). A client has
none of these, receives a rendition rather than the source, and would run a
different model, which is a different profile and asset. The only honest
client shape is device-local captions that are never stored or shared, as an
explicit exception to "either route finishes as an ordinary stored subtitle
track". That is what was built, for iOS and tvOS 26 and Android 14
([DEVICE-CAPTIONS.md](DEVICE-CAPTIONS.md)); speed and accuracy are unmeasured.

**6b. An Apple-silicon Mac as a non-voting worker: dropped.** Dropped by the
owner on 2026-12-22, with the membership change and the speech-only work
class it needed. Every node uses its own accelerator: a macOS node runs the
Metal variant of the engine (§9).

**6c. Bitmap subtitles (PGS, DVB) to text.** No OCR exists on the server. A
separate feature with its own engine, models and quality qualification;
deferred.

## 7. Measurements that gate the work

| Row | Where | What | State |
|---|---|---|---|
| A | media1, lab6, lab4 | CPU (avx2) vs Vulkan, `small` and `large-v3-q5_0`, cold vs warm, 40 s dialogue windows from the existing bench set | **blocked** on the listed nodes: fleet refused a 6 GiB/4-CPU claim on media1 2026-12-22 (no room after CI promises). Partial run on another Intel host, §7.2 |
| B | media1, lab4 | OpenVINO encoder on GPU; on media1 also NPU | blocked with A; low priority, see §2 |
| I | each node | Vulkan speech beside one VA-API transcode: transcode fps and speech time | blocked with A |
| Q | Intel UHD 630 | Caption quality of each variant against CPU on the bench set (WER/chrF as in the plan's §6) | **done** for Intel, NVIDIA and Metal, §7.6 |
| M | M5 Max (agent Mac) | CPU vs Metal, cold vs warm, synthetic 40 s window | **done 2026-12-22**, §7.1; CPU rows to rerun on an idle machine |
| T | any | Text model: one-cue-at-a-time vs batched, 2 vs more threads; candle Metal on the Mac | the CPU is fast enough (§7.7); the rest not needed |

### 7.1 Row M — Apple silicon (measured 2026-12-22)

M5 Max, whisper.cpp v1.9.2 at the manifest pin, the project's command line
(VAD on, 8 threads), medians of 5 runs, one synthetic 40 s window of
repeated speech. Receipt not committed.

| Build | Model | Cold (new process) | Warm (model loaded) | Language detect, 30 s |
|---|---|---:|---:|---:|
| Metal | `small` | 0.69 s (58× realtime) | 0.53 s (76×) | 0.38 s |
| Metal | `large-v3-q5_0` | 2.21 s (18×) | 1.97 s (20×) | 0.86 s |
| CPU, manifest flags | `small` | 4.47 s (9×) | not reliable | 2.07 s |
| CPU, manifest flags | `large-v3-q5_0` | 44–63 s (0.6–0.9×) | not reliable | 10.8 s |

- **Limits.** The Mac was under heavy load from other sessions (1-minute
  load 12–66), so the CPU rows are unreliable and no CPU-to-Metal ratio is
  claimed from them. The Metal rows ran on the GPU and moved little.
  The CPU build uses the manifest's portable `armv8-a` flags, not what this
  CPU can do. Core ML and the Neural Engine were not tested. The audio is
  synthetic.
- **Wording.** `large-v3-q5_0` produced identical text on CPU and Metal.
  `small` differed by one dropped clause at the clipped end and one comma.
  Cue boundaries differed between builds, so row Q must compare cue timing
  as well as text.
- **What it supports.** On an Apple-silicon Mac, Best quality
  (`large-v3-q5_0`) runs at about 20× realtime, where the 16-core nodes
  measured 0.71–1.41× on CPU (plan §6). That is the case for using Metal on
  any Mac that runs the server, and for on-device work on Macs. It says nothing yet about iPhone, iPad or
  Apple TV chips.

Text translation note: candle has Metal and CUDA devices and no Vulkan one,
so on the Linux nodes the first lever is batching and threads, not a GPU.

### 7.2 Vulkan on an Intel iGPU (measured 2026-12-22, partial)

lab2: i7-8559U, Iris Plus 655, Mesa 26.0.8 ANV, kernel 7.0. whisper.cpp 1.9.2
at the pin with `GGML_VULKAN=ON`, built on bookworm with Vulkan-Headers
`vulkan-sdk-1.3.296.0` and the distribution loader, run out of tree. 40 s
window, 2 threads, busy host (load 10–20). Receipt: the GPU bench folder's
2026-12-22 results, not committed.

| Model, cold | AVX2 wall | Vulkan wall | Gain |
|---|---:|---:|---:|
| `small` | 44–74 s | 14–15 s | about 3× |
| `large-v3-q5_0` | 260–284 s | 94 s (one run) | about 2.8× |

- The run worked in a read-only, capability-free, network-less container
  given `/dev/dri`, the render group, and a writable `HOME` and
  `XDG_CACHE_HOME`. The product's Vulkan child now sets both, to its private
  shader cache (§9).
- The host lists an integrated GPU and llvmpipe (a CPU device).
- Process RSS with `large-v3-q5_0` fell from about 2.0 GB (AVX2) to about
  170 MB. The model then sits in GPU or shared memory, so any future memory
  admission for a GPU engine must count that separately.
- Not measured: an idle host, 4 threads, transcript equality, mixed-variant
  seams, a concurrent VA-API transcode, any AMD or NVIDIA GPU.
- The "about 3×" figure was taken with a writable shader cache, 2 threads and
  a loaded host. It is not comparable with §7.3 and should not be quoted as
  the expected gain.

### 7.3 The built engine on an Intel UHD 630 (measured 2026-12-22)

lab7: i7-8850H, UHD 630, repository image built from `76dcf85ae4`, both Docker
targets built, proof lines as expected, `ldd` clean. Children ran with the
daemon's environment, reproduced by a harness, not by a daemon. Receipt not
committed.

- **The GPU engine could not run under the child's file-size limit.** Mesa's
  Intel driver creates 1 GiB memory files while creating the device, and
  `RLIMIT_FSIZE` covers them: the window path's child died with `SIGXFSZ`,
  the whole-file path's failed in `createDevice`. The threshold is exactly
  1 GiB. §9 says what replaced the limit.
- Median seconds, one process per sample (`small` n=5, large n=3). The Vulkan
  runs had the file limit removed. "Warm" kept the driver's shader cache from
  one earlier run.

| Model, 30 s window | AVX2 | Vulkan cold | Vulkan warm |
|---|---:|---:|---:|
| `small` | 18.3 | 17.0 | 12.5 |
| `large-v3-q5_0` | 121.5 | 112.1 | 101.6 |
| `small`, 11 s self-test clip | 8.5 | 9.5 | 5.9 |

- A cold Vulkan run is about even with the CPU (from 12% slower to 8%
  faster). With a warm cache it is faster: 32% and 16% on the two 30 s rows,
  and 12–32% against the CPU across every model and clip measured.
- A concurrent VA-API 1080p transcode: 256 fps alone, 175 fps beside speech;
  speech (`large-v3-q5_0`, 40 s window) 127 s alone, 203 s beside the
  transcode.
- Transcripts from CPU, cold and warm Vulkan were byte-identical, on a clip
  that repeats one sentence. That says little about accuracy on film audio.
- Peak cgroup memory: `small` 0.76 GiB CPU, 0.94 GiB Vulkan;
  `large-v3-q5_0` 1.95 GiB CPU, 2.30 GiB Vulkan.
- The NVIDIA GPU in the same host was unusable: the image has no driver for
  it, and whisper.cpp fell back to the CPU, which the proof rejects.

### 7.4 The built Metal engine on an M5 Max (measured 2026-12-22)

Head `ae1cfab1e0`. The child's spawn was reproduced by a harness, not by the
daemon. Window, whole-file, voice-activity and language-probe runs exited 0,
standard output was only WebVTT and byte-identical to the CPU engine's, both
self-tests passed, and the proof and timing parsers read the real lines.
Receipt not committed.

Median wall time of 5, on a busy machine (load average 12–151):

| Model, clip | CPU | Metal |
|---|---:|---:|
| `small`, 11 s | 6.4 s | 0.47 s |
| `small`, 30 s | 14.4 s | 0.75 s |
| `large-v3-q5_0`, 11 s | 44 s | 1.3 s |
| `large-v3-q5_0`, 30 s | 110 s | 2.4 s |

Metal beat the CPU for every model and clip measured, by a large margin.

**Open measurement: Metal's first pipeline compile.** It took about 8.6 s
once (`ggml_metal_library_init`, outside whisper's own load and total times)
and about 8 s again minutes later; idle gaps of 60 s and 240 s did not
reproduce it. What evicts the cache is unknown. The proof run absorbs the
cost when it immediately precedes the timed run, but a later cold job may pay
it again, and the recorded window time does not include it.

### 7.5 The built Vulkan engine on an Intel Iris Xe (measured 2026-12-22)

lab3: i5-1240P, Iris Xe, head `ae1cfab1e0`, the daemon's child contract
reproduced by a harness. Both argv shapes, the proof, the timing parser, the
shader cache (about 3 MB of the 128M cap, nothing written elsewhere) and the
negative cases behaved; forced lavapipe is now refused. Receipt: the GPU
bench folder's 2026-12-22 results, not committed.

Median wall time, 30 s window, host load 3.6–7.8 (`small` n=5, large n=3):

| Model | AVX2 | Vulkan, empty cache | Vulkan warm |
|---|---:|---:|---:|
| `small` | 23.9 s | 16.1 s | 9.2 s |
| `large-v3-q5_0` | 141.1 s | 93.5 s | 72.1 s |

**A single timing sample can flip a close case.** One `small` run on the 11 s
fixture went the other way (CPU 10.4 s, empty-cache Vulkan 11.4 s) although
the median favoured Vulkan, and a verification takes one sample per engine.
This is accepted: the choice is measured again at each verification, and
either engine gives a correct result.

### 7.6 The released engine on the cluster (measured 2026-12-27)

**Choice.** Each node timed both engines on the self-test window, `small`:

| Node | GPU | CPU | Runs on |
|---|---:|---:|---|
| 1 | 1,956 ms | 6,552 ms | GPU |
| 2 | 15,418 ms | 20,407 ms | GPU |
| 3 | 16,901 ms | 6,416 ms | CPU |

**Quality.** `small`, released image on an Intel UHD 630, 29 windows of 40 s
from five films, scored against the films' own subtitles with a local
implementation of WER and chrF:

| Clip | Words that differ | CPU | GPU |
|---|---:|---:|---:|
| English 1 (WER, lower is better) | 0% | 0.406 | 0.406 |
| English 2 (WER) | 3.6% | 0.308 | 0.305 |
| German (chrF, higher is better) | 16.7% | 37.8 | 36.9 |
| French (chrF) | 46.9% | 50.2 | 54.4 |
| Spanish (chrF) | 4.5% | 49.2 | 49.4 |

Neither engine is better overall. The French clip differs most because the CPU
engine fell into repeating one line in one window.

On 2027-01-01 `large-v3-q5_0` ran on the same clips, 30 windows, and `small` on
Metal and NVIDIA. CPU, then each GPU:

| Clip | Large: CPU, Intel Arc, NVIDIA, Metal | Small: CPU, NVIDIA, Metal |
|---|---:|---:|
| English 1 (WER) | 0.395, 0.388, 0.395, 0.395 | 0.406, 0.406, 0.406 |
| English 2 (WER) | 0.264, 0.267, 0.267, 0.267 | 0.308, 0.302, 0.308 |
| German (chrF) | 40.1, 40.1, 40.1, 40.1 | 37.8, 36.7, 37.2 |
| French (chrF) | 60.2, 60.0, 60.6, 60.8 | 50.2, 53.7, 53.2 |
| Spanish (chrF) | 51.4, 51.9, 51.0, 51.0 | 49.2, 49.0, 49.2 |

No GPU is more than about a point worse than the CPU. Some cues with equal
words start or end 2 to 3 s apart. Median per 40 s window, large: CPU 42 s and
Arc 15 s, beside builds on the host; NVIDIA (RTX 4080 laptop) 2.3 s. NVIDIA
used the released Vulkan engine outside the container, because the image has
only Intel's driver. Twice in 66 runs it crashed inside NVIDIA's driver while
exiting, with the captions already written. AMD's quality is not measured.

### 7.7 First captions after the fixes of §10 (measured 2026-12-31)

Node 1, one run each, background analysis on the same disk, nobody watching:

| Title | First caption |
|---|---:|
| three not captioned before (one DTS) | 5.2, 5.8 and 7.4 s |
| another, beside our own direct play from the same disk | 18.3 s |

**Text translation stays on the CPU (row T).** On node 1 the first eight lines
took 2.4–2.5 s and a 23-minute episode ran at about 15 times playback speed.
Loading the model is 0.15 s of a 1.3 s slice on a Mac. The wait was the
source track: 29 s and 50 s to read two of them, in 554 and 665 small reads
of about 50 ms, and a third failed after 148 s in the disk's queue. The lines
around the playhead are now read and translated first, and a queued track is
asked for again instead of failing. On 2027-01-01 the first lines came after
8.3, 7.6 and 7.6 s on three new titles; the whole track took 34.5, 32.3, 30.1.

**The other two nodes** (2027-01-01, one run per title, nobody watching): 8.8
and 12.8 s on one, 4.7 and 7.8 s on the other, where someone was speaking.

## 8. Order of work

The cheapest first-cue gain needs no GPU: the 3.6 s detection pass is 27% of
the one measured first cue. #2805 already reuses that pass for provisional
captions; once it lands, re-measure before deciding whether anything is left
to remove there.

1. Rows M and T (no fleet needed).
2. Rows A, B, I, Q when a node has room.
3. Freeze §2–§5 with those numbers. Nothing in §2–§3 is built before row A
   shows a win on at least one node, using an out-of-tree Vulkan build.
4. In separate changes: receipts keyed per engine; the generalised variant
   table; the Vulkan variant with a pass/fail proof; hardware-session
   admission; then measured preference. The worker only if row A shows
   expensive Vulkan start-up.
5. Text model changes per row T.

## 9. What was built (2026-12-22)

- **Receipts per engine.** `subtitle_model_receipts` is unchanged: one row
  per node and model, always the CPU engine's, so a daemon from before this
  change keeps reading and publishing it. An additive table,
  `subtitle_engine_receipts` (SQLite migration 178, its own shape check),
  holds one row per engine that passed, keyed
  `(node_id, model_id, engine_sha256)`, with the measured window and compute
  times. A node keeps the newest four per model.
- **Variant table.** `whisper-cli` is the portable CPU engine on every
  platform. `cpu_variants` holds x86_64 AVX2 and `gpu_variants` holds
  `arm64-metal` and `x86_64-vulkan`, each with its own file, backend and
  allowed system libraries. This replaces the earlier Metal shape, in which
  the Metal build took the CPU engine's place. The package carries at most
  one GPU engine per platform.
- **Vulkan.** `whisper-cli-vulkan` adds only `libvulkan.so.1`. The build
  stage fetches Vulkan-Headers `vulkan-sdk-1.3.296.0` by commit, because
  bookworm's headers do not compile ggml-vulkan. A run names device
  0 of ggml's own list, which omits CPU-type devices and so is not the
  Vulkan physical-device index, and counts only if whisper.cpp logs
  `using Vulkan<N> backend`, no initialisation failure, and ggml's
  `ggml_vulkan: <N> = <name>` line names hardware. ggml lists no CPU-type
  device unless `GGML_VK_VISIBLE_DEVICES` names one, and the child's
  environment is empty, so lavapipe alone ends in `no GPU found`; a forced
  llvmpipe, lavapipe or other software device is refused by its name. The
  Vulkan build's CPU code is built with the AVX2 variant's flags and needs the
  same processor features; a node without them has no GPU engine.
- **What a GPU child may write.** The CPU child is unchanged: it writes its
  caption file under `RLIMIT_FSIZE`. A GPU child has no such limit, because
  its driver cannot start under one (§7.3). Instead:
  - Captions go to standard output (`--output-file -`), which the daemon reads
    through a pipe capped at 256 KiB. The CPU engine's arguments, and the
    `whisper.cpp-1.9.2-cpu-v1` contract, are unchanged.
  - The working directory is `/proc` (`/dev` on macOS), where no account can
    create a file. `RLIMIT_CORE` is 0; a host whose `core_pattern` pipes to a
    handler is outside that.
  - Attempt scratch holds the input audio (and on macOS the staged engine). No
    argument or variable tells the child to write there.
  - The shader cache is the one path it is given to write:
    `<runtime cache>/subtitle-shader-cache/<engine sha256>`, mode 0700, passed
    as `HOME` and `XDG_CACHE_HOME`, capped by `MESA_SHADER_CACHE_MAX_SIZE=128M`.
    A new engine digest starts empty and removes the others; the runtime
    cache's disk budget may reclaim it. If it cannot be prepared, the run has
    the driver cache disabled. NVIDIA's disk cache stays off
    (`__GL_SHADER_DISK_CACHE=0`), unmeasured. Metal's cache is macOS's own.
  - On Linux the kernel confines the Vulkan child's writes with Landlock; the
    allow-list and its limits are at the end of this section. The macOS Metal
    child has no such sandbox.
- **Warm cache.** The GPU proof's first run fills the cache and the timed run
  that follows measures the warm state, which is what later jobs see. After
  the cache is reclaimed or the engine replaced, the first job pays a cold
  start (§7.3: about the CPU's time).
- **Loader.** The Vulkan child disables implicit layers
  (`VK_LOADER_LAYERS_DISABLE=~implicit~`). On Linux every recorded dependency
  of a GPU engine must resolve inside `/lib`, `/lib64`, `/usr/lib` or
  `/usr/lib64`, and a GPU engine with `DT_RPATH` or `DT_RUNPATH` is refused. A
  CPU engine keeps the rules it was packaged under.
- **CPU first.** The CPU engine is inspected first. Anything wrong with a GPU
  variant leaves the node without a GPU engine and a reason in readiness.
- **Verification.** Two jobs. The first is the CPU engine's self-test, run
  once as before, and it alone verifies the model. Where a GPU engine is
  packaged, a second automatic verification then proves it and, only if it
  passes, times the same fixture window as a cold spawn on each engine (11.0 s
  of audio for transcription, 12.96 s for translation). Nothing in the second
  job can fail or discard the first. The boot cost per model is therefore one
  CPU run on a node without a GPU engine, and on a node with one: one CPU run,
  then one GPU run, one more CPU run and one more GPU run, with a second model
  hash for the second job.
- **Retry of the GPU proof.** The periodic worker observation schedules the
  second job only while a hardware session could be taken. A refused session
  stops the job and it is scheduled again later; an interrupted one yields and
  is claimed again by the queue. A self-test failure is not retried until the
  model is verified again, except one ended by SIGKILL, which is
  tried again 10 minutes later. The third kill of that engine and model, in a
  proof or a real job, ends that. Readiness names the reason:
  `gpu_verification_pending`, `hardware_session_unavailable`,
  `hardware_sessions_disabled`, `interrupted` or `gpu_self_test_failed`.
- **Preference, per kind of work.** One process per window (translation
  ranges, live windows, language detection) pays the whole cold run, so it
  compares wall time. A whole-file pass pays start-up once, so it compares
  compute time: whisper.cpp's `total time` less its `load time`. Start-up is
  the rest of the wall time. The GPU engine runs only if it is proved, has not
  failed since boot, and is strictly lower for that kind; a tie or a missing
  figure is the CPU's. A timed run omits `--no-prints` on every engine, since
  that silences the timing lines it is measured by; the proof run and real
  jobs keep it.
- **Hardware session.** A GPU speech attempt, the self-test included, takes a
  yielding session within the node-wide hardware count: a speculative single
  try that never queues. It is not advertised as used, any other request for
  the session gets it, and the speech attempt stops. With none free the
  attempt runs on the CPU engine.
- **Demotion.** Any recognizer-stage failure on the GPU engine short of an
  interruption, or an engine file that was replaced or cannot be staged,
  retries the job through the queue on the CPU engine and records the failure
  for this boot. If that retry returns the same `output_invalid`,
  `output_too_large` or `engine_staging_failed`, the content or the node caused
  it and the record is cleared. Shown with stand-in engines only. A crash, a backend that does not start or a timeout stays.
- **Readiness.** The `subtitle_speech_engine` item of
  `GET /api/v1/developer/readiness` lists both engines, what has passed or
  failed on each, both figures and both decisions per model, and why a GPU
  proof is not done.

Differences from §2–§5 and §8:

- It was built before row A. The preference is each node's own measurement of
  one short window, not a benchmark over many.
- Speech memory, host or GPU, is still not admitted (§7.2). Speech and a
  VA-API transcode slow each other (§7.3).
- The long-lived engine worker (§4) is not built.

**Unverified:** any run through the daemon itself; AMD, NVIDIA with its
driver, and other Intel generations or Mesa versions; what an NVIDIA container
needs to expose the device. Captions on standard output, the run without a
file limit and the shader cache were checked on Iris Xe through a harness
(§7.5).

**Write confinement on Linux:**

- The Linux Vulkan child's filesystem writes are confined with Landlock
  (`confine_writes`, in
  `crates/plurx-core/src/process/contained_launch/sandbox.rs`), at every GPU
  spawn: the proof, the timed run, a window, a whole file and language
  detection. The complete allow-list:

  | Path | Rights | Why |
  |---|---|---|
  | the engine's shader cache directory, when there is one | write, truncate, create file and directory, remove file and directory | Mesa creates, renames within one directory and evicts entries there |
  | each `/dev/dri/renderD*` present at spawn | write | the driver opens it read-write |
  | `/dev/null` | write | a sink that keeps nothing; not shown to be needed by the driver |

  Anonymous memory files and the inherited output pipes are not filesystem
  paths and need no rule. Reads, execution, `ioctl`, sockets and syscalls are
  not restricted, and Landlock does not govern mode, owner, timestamp or
  extended-attribute changes. Card nodes (`/dev/dri/card*`), `/dev/nvidia*`
  and `/dev/kfd` are not granted, so the proprietary NVIDIA driver is expected
  to fail its proof and leave the node on the CPU engine.
- It needs Landlock ABI 3 (Linux 6.2), the first that handles truncation.
  Below that, or where Landlock is disabled or blocked by the container's
  seccomp profile, the node has no GPU engine and readiness says
  `gpu_write_confinement_unavailable`. A rule or restriction that fails in the
  child fails the spawn. There is no unconfined GPU run.
- The launcher registers child priority again after the restriction. Its
  write of `oom_score_adj` is refused with `EACCES` and skipped without a log
  line; the registration made before the restriction, with the same background
  values, has already taken effect.
- **Measured 2026-12-24**, on one Intel UHD 630 host (lab7), model `small`, the
  11 s self-test recording, at `e56512c12b` before its rebase. The product's
  verification, window, whole-file and language-detection calls ran from a
  test harness in the runtime image; the daemon was not started. Receipt not
  committed.
  - Kernel 7.3, Landlock ABI 11.
  - All six Vulkan children made the Landlock calls before `execve`. After it
    they wrote only in the shader cache (58 files, 2.6 MB), apart from the
    render node opened read-write and the inherited output pipe.
  - Warm window, median of 10: 5892 ms confined, 5895 ms unconfined.
  - Through the same seal, a shell's writes outside the list (create,
    overwrite, append, truncate, unlink, mkdir, `/dev/shm`) were refused with
    `EACCES`; the unconfined control allowed them.
  - With Landlock forced unavailable by a seccomp filter on the test process,
    there was no GPU engine, readiness said
    `gpu_write_confinement_unavailable` and only the CPU engine ran.
  - `write_tests` passed 3/3 and `recognizer_child` 5/5, the latter only after
    its refused redirect was made non-fatal under dash. The form committed
    here was checked with dash on macOS, not rerun on Linux.
- Not measured: a run through the daemon, a kernel below ABI 3, AMD, NVIDIA
  and other models.
- The three kernel tests are ignored by default, so no lane runs them. On
  Linux with Landlock ABI 3:

  ```
  cargo test -p plurx-core --features hiqlite-store --lib write_tests -- --ignored
  cargo test -p plurxd-media-core --features test-support,cluster --lib a_sealed_vulkan_child -- --ignored
  ```

  Since that run the test sources changed (the dash form, a direct
  `truncate(2)` check) and the launcher's priority class is passed through to
  the seal; none of it has run on Linux.

**Open:**

- Landlock bounds where the Vulkan child writes, not how much: inside the
  shader cache, `MESA_SHADER_CACHE_MAX_SIZE` binds only a driver that honours
  it.
- The packaging self-test does not apply the write allow-list. A driver or
  engine bump that needs another writable path would pass packaging and then
  fail its proof on nodes.
- The child resolves the granted paths itself; the parent does not hand it
  descriptors it opened and checked.
- A symlinked render node is not followed, so it gets no usable grant and the
  GPU run fails closed.
- No `REFER` right is granted: nothing can move between directories, which a
  driver cache that did so would see refused.
- The availability probe checks only the ABI number. A host that answers it
  but refuses the restriction fails at the GPU proof's spawn instead.
- The proprietary NVIDIA driver is expected to fall back to the CPU;
  unmeasured.
- A child that goes over the caption cap is not killed early: the pipe is
  drained to the end of the run and the result refused then.

## 10. What kept the GPU from showing (2026-12-27)

- **A viewer waited behind a title nobody was watching.** One loop ran viewer
  work and the background finish of earlier titles. While a finish range ran,
  a new request never reached the capacity queue, and that queue is what makes
  background speech yield. The daemon now runs two lanes
  (`subtitle_translation_app/worker.rs`): scheduling and viewer work in one;
  finishes, text finishes, model operations and retirement in the other. A
  waiting viewer registers at once, and the running finish stops within its
  250 ms capacity look. A speech finish does not start
  while a viewer's job runs or can run, or while a watched text translation
  keeps asking for turns. Its interrupted range runs again later. A viewer's
  job that playback of its own title holds back does not stop a finish.
- **A refused finish retried every second**, taking and releasing the heavy
  turn each time. It now waits five seconds when a disk reader is what it lacks.
- **Seek-bar pictures held the viewer's disk slot.** A one-reader disk has one
  slot for maintenance and one for viewers. A `scrub-read` lease leaves when a
  viewer's job waits, but the job's claim counted it and was refused. A
  claim for a viewer no longer does; other claims still count it.
- **TrueHD titles always failed.** The source clock is read from two ffmpeg log
  lines per frame. TrueHD frames are 40 samples, so one 40 s window logs
  17.8 MB, and the daemon kept at most 4 MiB. It now reads the log as it
  arrives and keeps only running totals. On three titles that had failed, the
  same decode ends cleanly with the clock within one sample.
- **The hash that follows a captioned title shut every other title out.** Once
  a title has its first captions, the daemon hashes the whole film so the
  finished track can be kept. That hash runs under the read-preparation class,
  which outranks jobs, although local captions do not wait for it. Until it ended, each caption job
  on the same disk was claimed, refused its bytes and claimed again a second
  later. Measured on the build with the fixes above (2026-12-28, nobody
  watching, a 77 Mb/s film): the next title's first caption took 121 s, 108 s
  of it this. The first title of that run took 18.5 s: 0.6 s to the claim,
  7.4 s preparation, 3.6 s decode and 6.8 s inference. The hash now stops
  within its next look, keeping what it has read, while a viewer waits for a
  job or an analysis on its disk. A finish that settles without progress also
  waits five seconds, not one, before the next try.
- **TrueHD titles stopped at 18 minutes.** On 2026-12-28 three of them showed
  first captions, then all failed at the same 1,080 s with a decode over its
  120 s limit. FFmpeg reads the resampler's `first_pts` at the wrong rate when
  the input is not at 16 kHz: from 48 kHz it started at a third of the asked
  position and filled the rest with silence. Every later window of a soundtrack
  not at 16 kHz paid for that, growing with its position: 2.2–4.3 GB of memory measured, against
  17 MB with the fix. Eight-channel TrueHD never finished past 17.5 minutes, and
  the window that phones and TVs caption themselves came back empty there. The
  resampler now runs with the window's begin as zero. With the new filter,
  windows between 18 and 90 minutes of five real TrueHD films decode in full on
  a Mac, and the three that had stopped are captioned to the end on the cluster.
- **Captions started over whenever another title filled its buffer.** On
  2026-12-30, while one title was direct-played from the same disk, the first
  caption of two others took 132 s and 189 s, although their last preparation
  took 4.1 s and 8.8 s. A third was claimed at least 13 times in 73 s without
  a caption. Playback asks for the disk every few seconds, and each time the
  decoder was ended and the job began again. The decoder is now stopped in
  place, gives its disk reader back, and goes on once playback has read and a
  reader is free, as the strict probe already did (`read_between_playback`).
  A read stopped for two minutes in all still starts over, because the node's
  one viewer lane waits meanwhile. Linux only; other hosts still start over.
  Measured since: 18.3 s (§7.7).
- **Some DTS titles were refused** (`source_clock_unsupported`) although nothing
  was missing from their audio. Their millisecond timestamps sit up to 77
  samples (4.8 ms) from the sample count without drifting, against an allowance
  of 33. For such clocks the allowance is now half a frame, 10 ms at most, and
  the sound is placed by sample count. A refusal names its check in the node
  log.
- **A hole in the sound refused the whole title.** One film's TrueHD misses 67 ms
  at the start. Holes are now silence, as on devices; sound that runs back over
  itself is still refused.
- **A soundtrack that changes its sample rate or channels partway**, as recorded
  television does, made device captions late by up to a window and had the
  server's window refused. FFmpeg builds its filters anew there and wrote the
  silence up to the first sound again. Device captions now place each sample by
  its own position, and the server's clock check runs on across the change; a gap
  there is still refused. Shown on generated files only.
- **Whole-title transcription is not on any path a viewer can reach.** Only tests
  build its jobs, and an upgrade cancels old ones. Its decode still ends when
  playback needs the disk and still cuts rounded DTS timestamps, so fix both
  before it is ever offered again.
