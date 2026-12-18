# Cinema comparison lab and device evidence

**Status:** open

`E-7E65CF2210` owns the offline comparison and this device matrix. The
Cinema Playback Info redesign (`E-2A5AF04859`, `E-D2DB493A02`) owns the
viewer-facing summary, diagnostic fields and consent flow. Linux presentation
instrumentation is tracked by `E-894C3D034C`.

## Compare the same frame locally

The [FEL parity runner](../../tools/dv_processing/controls/run_fel_compose_parity.py)
runs the optimized composer and Cinema's independent CCM 001 CPU reference
with the same BL and EL planes, parsed RPU and geometry. It compares the
composed Y, Cb and Cr integer codes before tone mapping or presentation.
Exact parity means zero differing codes. A known invalid synthetic case
counts as a refusal only when both programs report the expected
coefficient-range error. Refusals count separately from matching pictures.

Use binaries built as described in the
[FEL composition plan](../streaming/FEL-REFERENCE-COMPOSITION-PLAN.md).
Use the GPU control for renderer execution or the CPU port for arithmetic
replay. Record which one ran. This command reads an existing capture
directory and replays its selected capture frame ordinals. Select each frame
once per capture directory, including when referring to it through a symlink.
All paths below refer to local files.

```sh
python3 tools/dv_processing/controls/run_fel_compose_parity.py \
    --control "$control" --oracle "$oracle" --work "$scratch" \
    --capture "$capture" --frames 0 1 --out "$private_receipt"
```

Use `--synthetic 48` for the seeded controls. Capture replay expects
`events.jsonl`, `metadata.jsonl`, `summary.json`, `bl.yuv`, `el.yuv` and
`rpus.bin` in the same directory. Use a completed capture from Cinema's
layer capture and metadata observer. The runner checks frame index, exact
timestamp and RPU identity, then verifies the selected planes and raw RPU
against the capture event digests. It reads each verified pair once and
supplies identical private copies to the two programs. The provenance of the
parsed RPU fields comes from the metadata observer. A fresh source-level
custody claim requires the separate layer capture verifier.

The local receipt records executable digests, selected-frame provenance and
per-plane metrics. Use fresh output paths. A mismatch or unexpected composer
result exits 1, with details in the receipt. An invalid capture, launch error
or timeout exits 2.
Keep the private receipt with the local lab artifacts. To create a report for
sharing, add `--share-report "$redacted_report"` to the invocation. The
explicit option writes only the comparison method, threshold, verdict and
aggregate counts by input and outcome. The report contains no source paths,
titles, device identifiers, timestamps, content digests or runner messages.
The command writes locally and the viewer chooses whether to share the file.

## Playback Info evidence

Use the owning attachment and preserve where each reading came from, using
Source, Sent and On screen from the Playback Info design. Show one sentence
for the strongest current finding. Add a correction only when the observation
identifies a condition the viewer can address. An explicit request is needed
to prepare a share report, and the viewer previews the redacted result before
sharing it. The local lab export covers offline parity only.

| Reading | Evidence needed | Boundary for the status or correction |
| --- | --- | --- |
| Sustained drops | Deltas over a steady playback window on the current attachment. Fence resets, seeks and deliberate mode transitions. The web recorder provides some of the input observations. | A growing counter supports “Frames keep dropping during playback.” A cause requires correlated evidence. |
| Queues and connection | Label each queue by owner and unit. Report device buffer, server-ready time and observed transfer data separately. | A low queue alone leaves the bottleneck open. |
| Renderer and signal | Current renderer, selected output mode and renderer or compositor observations. Confirm the transmitted signal separately when acceptance requires it. | A selected DV mode or a renderer log leaves panel scanout and FEL fidelity open. |
| Metadata actually used | An applied-metadata observation from the processor or downstream renderer. Preserve source presence, application and handoff to the display as distinct facts. | A container profile or a TV badge leaves metadata use open. |
| Passthrough versus PCM | Current route and active mode. Keep the advertised capability, opened transport and receiver observations distinct. | PCM is a route fact. Point to a carrier or route correction when the active chain identifies it. |
| Speakers available versus driven | Advertised speaker layout and a separate measured or observed active output layout. | A decoder channel count or receiver capability leaves driven speakers open. |

See the [Playback Info hierarchy](PLAYBACK-INFO-REDESIGN.md), the
[DV provenance plan](PLAYBACK-INFO-DV-PROVENANCE-PLAN.md) and the
[web frame-drop recorder](FRAME-DROP-RECORDER.md). Keep unsupported or stale
measurements explicit in diagnostic availability. Rendering the diagnostic
surface and verifying a native share action remain Playback Info work.

## Device results matrix

Record the exact player or control build, renderer, driver and display or
receiver model and firmware with each result. Use “Unrecorded” for missing
historical values and “Open” for an observation still due. Make a new row for
a new build, driver, mode or output chain. Attach the appropriate receipt and
scope. A captured output can come from a headless renderer or file sink. A
visible result records the device and observer. An independent result needs
its own instrument or downstream witness and must identify what it observed.

| Device and path | Builds and output chain | Synthetic | Captured output | Visible playback | Independently observed |
| --- | --- | --- | --- | --- | --- |
| Host CPU arithmetic replay | Cinema shader CPU port and independent CCM 001 reference, executable digests in the receipt. Renderer driver and display do not participate. | Seeded controls plus malformed-capture and truncated-output regressions. | Three archived 4K frames matched the CPU reference across 37,324,800 component samples. | Open for a player path. | Open for a device path. |
| Apple M5 Max headless Vulkan control | Cinema `c43d4bdc6`, libplacebo 7.387.0, MoltenVK 1.4.2, Vulkan 1.4.357. | Open for this recorded benchmark. | Twelve captured-source frames matched the CPU reference code for code. | Open. | Open for physical output. |
| Radeon GFX1103_R1 headless Vulkan control | Cinema `c43d4bdc6`, libplacebo ABI 387, RADV. Exact Mesa version unrecorded in the benchmark report. | Open for this recorded benchmark. | Six captured-source frames matched the CPU reference code for code. | Open. | Open for physical output. |
| ROG candidate mpv on virtual output | ROG draft 88 at `bc5addca`, software Wayland/Vulkan at a 616-nit virtual target. | Open for this path. | Two source-bound native RGBA16 captures passed the promotion-helper comparison (`EV-3767a1ea1b`). | Open for physical output. | Open for physical output. |
| ROG candidate mpv with internal HDR panel | ROG draft 88 at `bc5addca`, physical Wayland at the 616-nit target. Installed delivery package, display firmware and exact driver version remain to be verified. | Open for this device. | The player logged 169 native CCM001 and Wayland presentation events. A composed-pixel capture on this physical path is open. | Owner visual check passed for that candidate on the internal panel (`E-9D8E2CE6D2` AC-6). | Physical signal measurement is open. |
| ROG external display and AVR | Exact player, renderer, driver, display and receiver versions to capture during attended qualification. | Open. | Open for the external chain. | Open for FEL picture, receiver lock and audible continuity. | Open for actual HDR signal, HDMI carriers and driven speakers. |

The GPU control rows come from `E-A231541839` and cover the headless
composition stage. The ROG internal row comes from `E-9D8E2CE6D2` AC-6.
For a new attended run, use a known enhancement-only pattern and bind its
visible result, same-frame comparison, applied metadata and independently
observed signal to the same build and display chain.
