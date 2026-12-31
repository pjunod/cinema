# Cinema comparison lab and device evidence

**Status:** open

`E-7E65CF2210` owns the offline comparison and this device matrix. The
Cinema Playback Info redesign (designed in `E-2A5AF04859` and `E-D2DB493A02`,
built in `E-F6110C5275`) owns the viewer-facing readings. Its checks on real
devices are tracked by `E-76AF3CAC62`. Linux presentation instrumentation came
from `E-894C3D034C`. What each surface shows today, and what is still missing,
is under [What the clients show](#what-the-clients-show-21-december-2026).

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
measurements explicit in diagnostic availability.

### What the clients show, 21 December 2026

Read from the source on `main` at `91ad50e3c`. This is what the code does, not
a device result.

| Asked for | On `main` | Still missing |
| --- | --- | --- |
| One status sentence, and a correction | The Linux setup guide gives a correction for each failed check. Web gives a verdict and a next step when playback fails to start. | Web and Android now say “Frames keep dropping during playback.” in Playback Info ([amendment](PLAYBACK-INFO-FINDING-AMENDMENT.md)), not yet checked on a real device. Apple says “The picture keeps falling behind during playback.” On an iPhone Air and an Apple TV 4K it stayed quiet for normal titles; no real title has made it appear. |
| Sustained drops | Dropped and total frames on web and Android. Separate decoder and output drops on Linux. The web recorder keeps a window around each increase. | Apple shows no count in Playback Info, because AVPlayer's count stays at 0 when a device cannot keep up. Automatic quality on Apple still waits for that count. |
| Queues | Device buffer, server-ready media and transfer rate are separate readings. | — |
| Renderer and signal | Linux reports the renderer, decoder and output target. | The other clients do not report a renderer. No client measures the transmitted signal. |
| Metadata actually used | Dolby Vision metadata lists what is in the file, what Cinema applied and what is left for the display. | What the display does with the remainder is not observable from a client. |
| Passthrough versus PCM, speakers | The device's output route, only where the platform reports it. Linux adds the output audio format. | No client knows which speakers are driven. |
| Redacted export with consent | “Report a problem” on Android and Apple previews the most recent captured events (Apple lists their field names), leaves the title out unless it is switched on, and sends nothing by itself. The Linux setup guide previews its text and saves only to a file the viewer picks. | Copy report and Share report in Playback Info act only on a press, but their text includes the title. They are not redacted exports. |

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
| Host CPU arithmetic replay | Cinema shader CPU port and independent CCM 001 reference, executable digests in the receipt. Renderer driver and display do not participate. | Seeded controls plus malformed-capture and truncated-output regressions. The enhancement-only pattern and its neutral pair matched the frozen reference in both texture layouts, and disabling the residual gave the neutral picture (`EV-90cb61205c`). | Five archived 4K frames matched the CPU reference across 62,208,000 component samples (`EV-5632c04255`, `EV-2c957a3f1d`). | Open for a player path. | Open for a device path. |
| Apple M5 Max headless Vulkan control | Cinema `c43d4bdc6`, libplacebo 7.387.0, MoltenVK 1.4.2, Vulkan 1.4.357. | Open for this recorded benchmark. | Twelve captured-source frames matched the CPU reference code for code. | Open. | Open for physical output. |
| Radeon GFX1103_R1 headless Vulkan control | Cinema `c43d4bdc6`, libplacebo ABI 387, RADV. Exact Mesa version unrecorded in the benchmark report. | Open for this recorded benchmark. | Six captured-source frames matched the CPU reference code for code. | Open. | Open for physical output. |
| ROG candidate mpv on virtual output | ROG draft 88 at `bc5addca`, software Wayland/Vulkan at a 616-nit virtual target. | Open for this path. | Two source-bound native RGBA16 captures passed the promotion-helper comparison (`EV-3767a1ea1b`). | Open for physical output. | Open for physical output. |
| ROG candidate mpv with internal HDR panel | ROG draft 88 at `bc5addca`, physical Wayland at the 616-nit target. Installed delivery package, display firmware and exact driver version remain to be verified. | Open for this device. | The player logged 169 native CCM001 and Wayland presentation events. A composed-pixel capture on this physical path is open. | Owner visual check passed for that candidate on the internal panel (`E-9D8E2CE6D2` AC-6). | Physical signal measurement is open. |
| ROG packaged player on a virtual output, 15 December | mpv 0.42.0 `5.10+apt1`, libplacebo ABI 387 `4+ccm001`, Mesa lavapipe, Weston 16 at a 616-nit virtual target. Run on a lab host, not the ROG. | Four pictures of each enhancement-only control matched the CPU reference code for code (`EV-46e65d1dd1`). | Two archived 4K frames matched code for code. Mapped output stayed within the accepted colour difference, at most 0.0315 ΔE ITP (`EV-46e65d1dd1`). | Does not apply to a virtual output. | Does not apply to a virtual output. |
| ROG installed player to a Hisense U7 over HDMI 1, picture, 17 December | The same mpv and libplacebo packages, started directly, on an NVIDIA RTX 4080 Laptop GPU. 3840×2160 at 120 Hz. Driver and TV firmware unrecorded. | Four pictures of each enhancement-only control matched the CPU reference code for code on this GPU, using a capture build of the same renderer (`EV-bd91c83bf4`). | Open for a film on this path. | The owner picked the enhancement-only clip from the neutral one before the order was revealed (`EV-bd91c83bf4`). | The TV's input service reported HDR10, Rec.2020, RGB, 10-bit, 3840×2160p at 120 Hz while each control played (`EV-c3359e4e44`). It did not report mastering values, and the light from the panel was not measured. |
| ROG installed Cinema launcher, 17 December | `plurx-player` 0.5.15-1 and its default wrapper, the same mpv and libplacebo packages and GPU. HDMI was connected but disabled. | The launcher loaded the packaged renderer and logged 32 enhancement-layer compositions of the control (`EV-ee6ca8894e`). | Open. | Open from the launcher. | Open from the launcher. |
| ROG to the same Hisense, HDMI audio, 18 and 19 December | mpv 0.42.0 through PipeWire. On 19 December, the merged audio change (ROG #119) against stock mpv, one microphone trial for each build and format. | Test clips on 18 December. Steady tones in Dolby Digital Plus and TrueHD on 19 December. | Open: nothing captured the carrier or what the TV received. Traces on the sending side, which are not an output capture, showed no underrun outside the deliberate pause in the eight trials on 19 December. | On 18 December the owner heard Dolby Digital Plus cut out on the first seek, a slight TrueHD click, and clean DTS-HD MA. Stereo was heard. The 5.1 and 7.1 clips reached two channels. | On 19 December a microphone found no tone dropout after a resume or a seek on either build. It was saturated and there was one trial each, so clicks and intermittent faults are not excluded. |
| ROG through an AVR | Exact player, renderer, driver, display and receiver versions to capture during attended qualification (`E-67ED07B333`, `E-AA7E9A5CE9`). | Open. | Open. | Open for receiver lock, channel order and audible continuity. | Open for the HDMI carriers and the driven speakers. |

The GPU control rows come from `E-A231541839` and cover the headless
composition stage. The ROG internal row comes from `E-9D8E2CE6D2` AC-6. The
December picture rows come from `E-6741B569E7` and the audio row from
`E-9249DEAB50`. The controls carry no per-picture brightness metadata, so they
show that the enhancement layer was composed, not that the picture was mapped
correctly for the TV.

Still open are a film on the HDMI picture path, the picture from the Cinema
launcher over HDMI, discrete surround channels, and everything through an AVR.
For a new attended run, use a known enhancement-only pattern and bind its
visible result, same-frame comparison, applied metadata and independently
observed signal to the same build and display chain.
