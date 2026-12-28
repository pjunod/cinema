# Playback — how a file becomes a stream

Companion to [ARCHITECTURE.md](ARCHITECTURE.md) §3 (the *founding* decisions —
why the pipeline exists and how it fails over) and
[ADAPTIVE-QUALITY.md](streaming/ADAPTIVE-QUALITY.md) (the height/bitrate ladder). This
doc is the **end-to-end map**: every path a file can take from "press Play" to
pixels, the choice made at each fork, and *why*. If a delivery path isn't drawn
here, the player doesn't use it.

The whole thing is built around one belief, stated in ARCHITECTURE and worth
repeating because every fork below inherits it: **the server's best move is to
send the file untouched.** Transcoding is the last resort, not the default —
and the player says so out loud in `/decision`.

## What Cinema does today, in short

- **Copy first.** Direct play, then a remux that copies the video, then a
  transcode. A numbered quality rung, a subtitle burn, or a failed capability
  is what forces new video bytes.
- **Split HLS by default.** Compatible browser, Apple, Android and Linux
  clients ask for HLS with video and audio as separate renditions and keep a
  muxed fallback. Each source soundtrack becomes a named rendition (for example
  "English · E-AC-3 5.1"), so a language or track switch reuses the video. See
  the [rendition contract](streaming/SPLIT-HLS-RENDITION-CONTRACT.md).
- **Audio is sent untouched when the device plays it.** Passthrough is decided
  per track from the client's reported decoders and audio sink; when a title
  carries the same soundtrack in two formats, the server sends the one the
  device plays and does not re-encode the other. Browsers cannot decode
  DTS/TrueHD, so those become AAC for them; qualified native clients can get
  the original TrueHD or DTS-family track.
- **Dolby Vision is preserved, converted or stripped by profile.** Profile 8
  and compatible profiles pass through; Profile 7 converts to 8.1 in the HLS
  copy path when the client needs it, and an enhancement layer is applied only
  where a client proves support. Profile 5 has no HDR base and is tone-mapped
  on its own graph. Newer RPU metadata (CM4+ extension levels) is kept.
- **HDR10 and HDR10+.** HDR10+ titles keep their per-scene metadata through
  copy and re-encode, and Dolby Vision titles delivered as HDR10 can carry
  generated HDR10+ metadata.
- **Tone mapping is the last step.** HDR is tone-mapped to SDR only when the
  display or the chosen route cannot show it, and the delivered grade is
  reported in `delivered_dynamic_range` and the Playback info panel.

## HEVC header correctness

Copied HEVC normally requires a complete original-header proof showing one
unchanged VPS/SPS/PPS configuration, bound to the source held by VOD. Removing
changed headers can alter decoded colors even though the video is copied.
Unverified or changing configurations return typed errors instead of falling
back to rolling copy. Progressive and rolling HEVC copy are unverified routes.

Settings → Developer → **Enable HEVC copy** provides an unrestricted
**Enable unverified HEVC copy** override. Readiness is advisory and never
prevents saving it. Enabling can restore these routes, including files whose
scan found changes, but can restore pink/green corruption too. It applies to
new starts without restart. Default: off. See the
[root cause and implementation](streaming/HEVC-COLOR-CORRUPTION-RCA-AND-FIX.md)
for source attestation, rollout and remaining browser qualification.

## The end-to-end path

```
 you press Play
      │
      ▼
 probe THIS client's decoders/display/route ─▶ vcodec, vmaxheight, acodec, container, hdr
      │            browser APIs / platform codec APIs / active audio sink
      ▼
 GET  /api/v1/files/{id}/decision?<caps>&force=<auto|original|transcode>
                                       &audio=<index>&subtitle=<index|-1>
 POST /api/v1/files/{id}/decision  — the same question, caps as a JSON
                                     document rather than query keys
      │
      ▼
 server pure fn:  (file streams, device profile, caps, prefs, selection) ─▶ Decision
      │           { method, delivery, reasons[], transcode_audio, audio[], subs[], markers[] }
      │
      │    `delivery` is the server-owned EXECUTION PLAN for the verdict, so a
      │    client acts on it instead of re-deriving policy from `method`:
      ├─ { mode: direct,    url: /files/{id}/direct }                  (HTTP range)
      ├─ { mode: remux,     url: /files/{id}/stream.mp4?audio=<index>, (progressive fMP4)
      │                     sessions_url, aac, audio } (or POST sessions_url with copy:true
      │                                                 for players that need HLS transport)
      └─ { mode: transcode, sessions_url, audio }      (POST it, omitting `height`: Auto is
      │                                                 the server's rung to pick)
      │
      │    `audio` appears in the plan only when the caller sent `audio=`, and
      │    is already applied to the remux URL; the HLS transports take it in
      │    the session-create body. A direct plan never carries one — see
      │    "Selecting a track" below.
      ▼
 client picks the transport its browser can actually play  (see "Delivery")
      │
      ▼
 <video> plays; every 5 s → POST /items/{id}/progress   (watch state + Trakt)
```

Two independent decisions live in that flow, and keeping them separate is the
key to reading the code:

- **The verdict** — direct / remux / transcode — is the *server's* call, a pure
  function of the file and the reported caps. Covered in
  [ARCHITECTURE.md §3](ARCHITECTURE.md#3-playback-pipeline--get-out-of-the-way-first);
  echoed below only enough to stand on its own.
- **The transport** — progressive `<video>` vs native HLS vs hls.js — is the
  *client's* call, because only the browser knows what its `<video>` element
  will actually accept. This is the part ARCHITECTURE doesn't cover and the
  part that bites (see [the fallback](#the-error-fallback--and-the-stale-reason-trap)).

## Browser permission — prepare the element during the viewer's gesture

The web player explicitly loads its empty persistent video element before
awaiting the decision, session, or native HLS readiness. Safari permission
belongs to that element; assigning the eventual source must reuse it.
Preparation leaves an existing source alone so a refused replacement keeps
the incumbent picture.

A current Play `NotAllowedError` stops automatic recovery immediately and
asks the viewer to try again. Explicit retry loads the same element within
the new gesture and preserves position and track choices. Permission denial
is not decoder or network failure and does not trigger a transcode rescue.
The [Safari activation note](clients/SAFARI-PLAYBACK-ACTIVATION.md) records the
source evidence, regressions and remaining physical verification.

## Routing inventory — every fork has one owner and one regression pin

This is the auditable map. A **routing decision** is any rule that changes the
video bytes, container/transport, selected track, encoder/tone-map chain,
height, or recovery path. Telemetry, UI labels, play/pause, and progress
reporting are deliberately outside the inventory because they observe a route;
they do not choose one.

The machine-readable twin is
[`tests/playback/routing-decisions.toml`](../tests/playback/routing-decisions.toml).
[`test_playback_routing_inventory.py`](../tests/validation/test_playback_routing_inventory.py)
keeps the two lists identical and fails when a source or test anchor disappears.
That test does not pretend an anchor proves behavior: the named unit test is the
behavioral pin. The inventory test proves every documented fork still points to
one.

<!-- playback-routing-inventory:start -->

### Server — decide the bytes, recipe, and hardware path

| ID | Fork | Current rule | Regression pin |
|---|---|---|---|
| `server.capability-profile` | Reported caps vs named profile | Runtime caps win when any codec/container cap is present; missing fields get conservative browser defaults. Otherwise use the named profile, then `web-h264`. Explicit DV profiles override the legacy all-DV bit, and for a dual-layer source they are the only thing that can approve it. | Rust unit in `http/stream.rs` |
| `server.learned-decode-limit` | Honour a limit the client learned | An entry the client sent in caps v2 whose identity matches this exact media load routes to a **transcode** — the limit is a statement about the decoder, so the same frames in a different envelope change nothing. Matching is on the whole identity and never a codec-and-height prefix. The reason is the browser's own sentence, verbatim, with its `HDR10 → SDR` clause when the demotion is what costs the grade. | Rust unit in `playback/mod.rs` |
| `server.learned-decode-limit-expiry` | When one still applies | The **client's** policy, reproduced: applied inside the 7-day re-test window, ignored past it, and ignored outright past the 30-day TTL, with no timestamp, or with a timestamp in the future. Standing aside past re-test is not leniency — the browser only consults its own limits when the server answered direct or remux, so a server that answers transcode first is a server that stops the weekly re-measure from ever running. | Age matrix in `playback/mod.rs` |
| `server.verdict` | Direct vs remux vs transcode | Video codec, height, bitrate, or HDR failure means transcode. Container, audio, or A/V correction alone means remux. No failures means direct. Unknown container is not permission to direct-play it. | Table-driven Rust unit in `playback/mod.rs` |
| `server.dolby-vision-convert` | Convert P7 to 8.1 | HDR10-base P7 converts in the HLS copy pipe when the client accepts P8, not P7, and conversion is enabled. Video stays copied; RPUs and index identity change. Native P7 remains native; other cases keep compatible fallback. See [DV selection](streaming/DV-SELECTION-PATHS.md) for settings and producer constraints. | Source/client matrix in `playback/mod.rs`; `transcode/dvconvert.rs` and `plurxd/dvpipe.rs` |
| `server.dolby-vision-dual-layer` | Blanket DV vs enumerated profile | P7/P4 delivery requires the explicit profile number; a blanket DV claim does not approve dual-layer. A known single-layer profile wins over a conflicting EL flag. Trust, copy and decision consumers apply the same rule; see [DV selection](streaming/DV-SELECTION-PATHS.md). | Profile matrix in `playback/mod.rs`; trust clamp in `http/hls.rs`; copy guard in `plurxd/transcode.rs` |
| `server.dolby-vision` | Preserve vs strip vs re-encode DV | A client-approved profile is preserved — and for the *dual-layer* profiles (7, and 4) "client-approved" means the client enumerated that number, because the legacy blanket "I do Dolby Vision" bit is a claim about the format and no consumer decoder outside Blu-ray hardware takes dual-layer. An unsupported profile with a compatible base and `dovi_rpu` becomes a strip remux. Without both, re-encode. Apple-supported DV profiles still request a normalized copy-HLS envelope. Profile 5 has no backward-compatible HDR base: its compatibility transcode software-decodes the RPU side data and applies Dolby Vision reshaping through `tonemapx` before any scale or SDR conversion. Boot proves the renderer mechanics, then the first request for each source must prove that enabling RPU application changes sampled pixels; unknown, non-compatible, or unproved routes are refused. | DV profile matrix in `playback/mod.rs`; Profile 5 graph/admission regressions in `transcode/mod.rs` and `plurxd/transcode.rs` |
| `server.manual-quality` | Auto vs Original vs a rung | Auto uses the ordinary verdict. Original never re-encodes video; it may direct or remux and lets the client rescue a rejection. Any numbered rung forces transcode. Unknown force values degrade to Auto. | Force matrix in `playback/mod.rs` |
| `server.execution-plan` | Verdict to API action | Direct owns `/direct`; remux owns `/stream.mp4` plus a copy-session URL and flags; transcode owns the HLS-session URL. A caller's `audio=` selection travels in the plan — applied to the remux URL and repeated as `audio` for the session body — and a selection the container's own default cannot deliver reports remux instead of an unexecutable direct plan. Clients execute this plan instead of rebuilding it from `method`. | Exhaustive `DeliveryPlan` Rust unit plus a follow-the-plan selection regression |
| `server.hevc-sample-entry-admission` | Progressive HEVC source packaging | For otherwise compatible HEVC in MP4/M4V/MOV, an explicit client list admits only the stored sample entry it names. Unknown or disallowed packaging selects a copy remux with a packaging reason; field absence preserves legacy behavior, and Original preserves the reason without permitting a video encode. | SDR, reference film K-shaped DV P8, Original, absent, empty, and permissive-list Rust matrix |
| `server.hevc-delivery-transport` | Progressive copy output vs HLS requirement | The server computes the sample entry the progressive builder will actually emit. If the explicit list does not admit it, or the verdict selects Profile 7 → 8.1 conversion, the remux plan carries `requires_hls: true` when HLS is available. Explicit v2 requests without HLS disable conversion for that request and select the compatible fallback; legacy requests retain conversion eligibility because they made no exhaustive transport claim. A concrete progressive request independently disables conversion and re-decides before starting delivery. Minimal 23-byte `hvcC` promotion is `hev1`/`dvhe`; ordinary progressive copy keeps its current builder policy, while preserved native P5/P8 copies derive `dvh1`/`dvhe` from the same structured source facts used by admission and enable FFmpeg's unofficial DV muxing support. | `android_dv_delivery` request-scope and packaging regressions plus progressive-tag, serialized-plan, typed-refusal, and pre-allocation Rust regressions |
| `server.dolby-vision-convert-transport` | Which producer may convert Profile 7 | Conversion is available only to HLS copy delivery. A converting remux advertises `requires_hls`; an explicit v2 request without HLS selects its compatible fallback, while a legacy request keeps conversion eligibility because it made no exhaustive transport claim. A stale progressive URL is re-decided with conversion unavailable and serves the compatible HDR10 base rather than unconverted dual-layer DV. This is producer selection, not a feature gate: the existing Developer conversion control remains authoritative and its requirement status remains advisory. | `android_dv_delivery_conversion_requires_an_available_hls_producer` and the decision/progressive diagnostics |
| `server.selected-audio-compatibility` | Selected track to remux audio recipe | Audio compatibility follows the track selected by language policy or the viewer, not the container's scan-time default. An unsupported preferred TrueHD track is converted to AAC while the HDR video remains copied. | Mixed E-AC-3/TrueHD Dolby Vision Rust regression |
| `server.audio-sample-entry` | Audio sample entry vs essence | A direct play hands over the file, and a player configures its decoder or passthrough from the track's sample entry. When any audio track's entry names a codec its samples do not carry, the file is not playable as it sits, whichever track is selected: the verdict is a copy remux, which writes the entry for the essence. One pair is known and no other is inferred: an `ac-3` entry over E-AC-3 samples (Dolby Digital Plus 7.1 labelled by its AC-3 core). A row without the label is unknown and unchanged; Original keeps the rule. | Label/essence/force/other-track Rust matrix in `playback/tests.rs`; copy-pipe init proof (`ec-3` + `dec3`, 8 channels) in `fmp4/tests.rs` |
| `server.high-tier-master` | High-tier HEVC master and initialization record | HDR HEVC High-tier sessions serve the same multivariant master whether or not they carry a native text rendition: exact High-tier `CODECS`, `VIDEO-RANGE`, `SUPPLEMENTAL-CODECS` and `FRAME-RATE`, beside the initialization record as produced. Until 2026-12-21 a title without text subtitles got its bare media playlist and a relabelled record, so an Apple TV matching content never learned the cadence and played 24 fps at 60 Hz. A copied video declares the nominal cadence (23.992 measured is 24.000); an encoded one declares its verified output grid. | Handler-level HDR10/Dolby Vision regression; nominal-cadence Rust unit |
| `server.segmented-remux` | Progressive vs segmented remux hint | Every probed remux prefers segments. Average bitrate and storage speed cannot predict a transient path gap, while progressive fMP4 has only about 2.2 s of browser runway. The browser must still prove MSE accepts the exact codec pair; **Original · one stream** remains an explicit veto. | Eligibility units in `playback/mod.rs`; browser policy matrix |
| `server.track-selection` | Initial audio/subtitle | Item detail exposes the cold-start result from one shared language policy: the configured audio language or the container default, followed by subtitle Auto/Always/Off. Every subtitle candidate in every one of those rules must also be **deliverable as a default** before the policy proposes it: native text always, PGS while the overlay is enabled, a *forced* bitmap track only when the base delivery is already SDR. A candidate that fails is skipped and the rule keeps looking; it is not a veto that collapses the whole selection to nothing. ASS/SSA and `mov_text` are never a default, though they stay selectable by hand. Selection was codec-blind before, and the web client applies the server's default about 400 ms after open, so a `default`-flagged PGS track on an HDR remux became the pick and the viewer was told a subtitle nobody chose required an SDR burn — native clients vetoed the same pick silently and showed nothing. The transcode manager uses the same audio policy for live and prepared playback. On SDR, the transcode manager can render a styled subtitle in the preferred language when the configured audio preference selects Japanese and there is no eligible text rendition in the preferred subtitle language. Subtitle Off and request-local track choices still apply. A request-local `/decision` choice overrides all of it without changing settings. | Track-policy Rust matrix plus selection-aware HTTP regressions |
| `server.subtitle-classification` | Which codec can take which route | Bitmap has no text route. SRT/SubRip/WebVTT may become native HLS renditions. Other text, including ASS and `mov_text`, can be extracted as a sidecar but never advertised as a native rendition, so session selection burns it. The routes themselves — and the order they are decided in — are defined once, under [Subtitles](#subtitles--three-independent-delivery-questions), and answered on the wire as `selection.subtitle_route` so no client rebuilds them out of `text`/`native`/`overlay`. | Classifier Rust unit plus the four-route `/decision` unit |
| `server.hdr-subtitle-burn-guard` | Burn that would spend the delivered grade | One predicate answers it everywhere: does the burn discard the dynamic range the plan would deliver *without* it? It is asked against that no-burn grade rather than the source `hdr` column, so an HDR title transcoding only for a height cap — which really does deliver HDR10 — is refused too; the old "only a transcode is exempt" carve-out has been wrong since the M4 HDR10 rung existed. `/decision`, session creation, and the M6 preparation candidate all ask it after the plan is resolved, which is the first guard the preparation path has ever had. A refusal is the same machine-readable 422 `hdr_subtitle_burn_refused`, raised before playback accounting or encoder creation. HDR delivered by copy, remux, or direct refuses; an HDR source transcoding at HDR10 refuses; an HDR source the base plan has already tone-mapped allows, because the grade is spent before the burn arrives; SDR allows by any method. `subtitle_burn_sdr` stays on the wire for old clients and is logged, but nothing consults it — the server computes the delivered grade itself rather than trusting a client's claim about it. | Rust HTTP refusal contract plus the four-row guard matrix |
| `server.pgs-overlay` | PGS capability and artifact delivery | Only a PGS track receives additive `overlay: "pgs-v1"`, and only while the default-off gate is enabled. Authenticated cold manifests return preparation without blocking playback; warm manifests and content-addressed PNGs are published atomically. This does not choose or change video transport. | Auth/type/cache HTTP contract plus parser/cache Rust units |
| `server.subtitle-segment-not-ready` | A subtitle segment whose cues do not exist yet | A segment whose window extraction for this exact span is *already running* is polled every 100 ms for up to 1.5 s and serves the real slice if it lands. An extraction that has not started is still never awaited: AVPlayer gives a subtitle segment about two seconds and blocks the muxed video for all of it, so waiting on work nobody began costs the picture. Everything else answers a valid empty `WEBVTT` body. `playback.subtitle_not_ready_503` (off by default) changes only the *failed* case — a track whose whole-track sidecar extraction has failed answers `503` with `Retry-After` taken from the negative memo's own remaining seconds, instead of an empty segment the player caches and never asks about again. A track that is merely warming keeps the empty segment, because "not yet" and "not going to" are different answers. Past-midpoint windowing, normally refused so the file is not scanned twice, is admitted once that warm has failed or has been running longer than twice the window span; the midpoint rule only earns its refusal while the warm is healthy. | Segment-wait, negative-memo refusal, and windowing-eligibility Rust units |
| `server.session-kind` | Copy HLS vs transcode HLS | `SessionKind::Copy` preserves video and optionally converts audio/strips DV; `Transcode` runs the video recipe. A matching completed cache entry bypasses the encoder but does not change the logical kind. | Transcode-manager lifecycle unit |
| `server.live-playlist-window` | Writer history vs client window | A rolling writer keeps its full EVENT history internally. Every served rolling view is typeless with `EXT-X-START:TIME-OFFSET=0` from its first response; retention advances the sequence and visible window without changing the playlist type. Inconsistent writer/retention snapshots are retried within the existing request budget. Completed cached VOD stays whole. | Rust retention/serving integration + shape-stability and inconsistent-snapshot tests; updated physical playback pending |
| `server.auto-rung` | Auto output height | Software follows the source up to 720p. Proven hardware preserves a known SDR source up to 2160p; HDR and unknown geometry stay at the separately-probed 1080p ceiling. A node-local network prior may step that choice down, but absence of a prior is not evidence for a resolution loss. Every route clamps to the source and never upscales. | Encoder-aware Rust matrix plus the 4K AV1 SDR regression |
| `server.encoder` | Hardware family vs software | Honor a usable admin preference; otherwise take the first probed usable hardware encoder; software x264 is the unconditional fallback. Probe success, not advertised presence, is authority. | Every-family encoder units |
| `server.tone-map-pipeline` | GPU graph vs CPU graph | A probed vendor graph is used only with its matching encoder and PQ HDR source. Bitmap overlay or a failed/incompatible graph declines to the recorded fallback; CPU is total. | Pipeline decision and fallback units |
| `server.decoder-plan` | Decoder vs encoder | Resolve source, side-data/processing requirements, policy and restrictions separately; software decoding need not mean software encoding. | `decoder_selection.rs` preference/renderer matrix |
| `server.hdr-encoder-grade` | Ordinary HDR encoder/grade | Re-select against the actual PQ/Dolby route proof and geometry; compiled-in hardware or a family preference is insufficient. | HDR precondition matrix in `transcode/tests/chunk_01.rs` |
| `server.macos-processing` | Mac proved processing graph | Use a context-bound proved SDR/HDR10 or strict P5 graph; this is separate from Linux completed FEL output. | Mac graph matrix in `decoder_selection.rs` |
| `server.dv-processing-destination` | Processed HDR10 vs P8.1 | Retain reviewed conversion scope through carrier/catalog changes; native DV stands aside. See [full matrix](streaming/DV-SELECTION-PATHS.md). | Reviewed ingress matrix in `hls/tests/chunk_06.rs` |
| `server.dv-processing-preflight` | Enhance vs keep existing | Check destination switches, native delivery and source catalog constraints; permission to trial is not completed-window proof. | Preference/native matrix in `dv_processing/tests.rs` |
| `server.dv-reconstructed-encoder` | Completed-picture encoder | NVENC stays NVENC; QSV/VAAPI use independently proved VAAPI output or software x265; explicit software stays software. | Intel proof matrix in `dv_segment.rs` |
| `server.dv-completed-window` | Trial vs production grant | Require bound source, supported mode/metadata, complete frame/output/RPU evidence and owned publication. Synthetic evidence cannot grant serving. | Completed report matrix in `dv_processing/tests.rs` |
| `server.dv-failed-episode` | Retry enhancement vs fallback | Suppress a failed playback/source/backend/settings/destination episode; preserve ordinary fallback with its reason. | Fresh-create failure regression in `vodencode.rs` |

### Web — choose the browser transport and bounded rescues

| ID | Fork | Current rule | Regression pin |
|---|---|---|---|
| `web.initial-route` | First browser delivery | Transcode verdict → HLS. A remux with `requires_hls` takes copy HLS when native HLS or the proved hls.js/MSE adapter is available and fails visibly otherwise; it never reaches progressive fallback, including under **Original · one stream**. Other remuxes use copy HLS when Safari needs it or the server hint passes the MSE codec gate, then progressive fMP4. Direct stays range-served unless a nonzero preferred audio track requires remux. | Node table over the shipped policy module and cold-index fallback matrix |
| `web.progressive-hevc-admission` | Progressive HEVC packaging claim | Probe every advertised Main/Main10 tier separately as `hvc1` and `hev1` through MediaCapabilities `type: file`; a usable false wins, unavailable file queries may fall back to media-element `canPlayType`, and MSE never supplies progressive evidence. Each DV label must cover every DV profile already claimed. Decision and create retain one settled snapshot, and a non-null claim can never be dropped into legacy GET fallback. | Injected progressive/MSE, partial-tier, missing/throwing API, DV-label, empty-list, and no-downgrade Node matrices |
| `web.hls-transport` | Native HLS vs hls.js | Native capability counts only with WebKit's playback-target API, or when hls.js/MSE is unavailable. Even on Safari, native HLS is reserved for copied HEVC; other HLS uses hls.js so plurx keeps its controls and timeline. | Node native/MSE matrix |
| `web.manual-quality` | Force and session height | Cold Auto omits height unless a burn/refused remux must preserve a direct/remux resolution promise. Once Auto knows the active rung, later transcode opens carry it across seeks and track changes. Original and `nomse` preserve source height; every numbered choice requests its server rung. | Node force/height matrix |
| `web.auto-rung` | Auto transcode rung | The menu and controller consume the source-filtered server ladder. Every 5 s Auto samples hls.js bandwidth, runway, stalls, and server speed; emergencies jump directly to the highest sustainable lower rung, while voluntary moves pay the 60 s dwell and restart-cost gates. Upgrades move one rung, never exceed the player height, and remain pinned across later session opens. | Node Auto-policy matrix |
| `web.compatibility-fallback` | Rejection to rescue | Direct/progressive media rejection before real playback gets one H.264/AAC transcode. Native HLS first waits for current master/child readiness, then allows one same-session reload; persistent rejection requires a current compatible encode candidate and keeps ambiguous causes unverified. A transcode failure, a repeated failure, established playback, or an hls.js network failure does not loop into another encode. | Node fallback matrix |
| `web.hdr-subtitle-guard` | Burn-only subtitle on HDR | PGS, VobSub, and styled text require the SDR burn pipeline. While HDR is on the wire, the selection is refused with a visible notice and the current stream is untouched; SDR playback may still burn it. | Node subtitle/dynamic-range matrix |
| `web.decode-rescue` | Accepted-but-choppy original | On Auto, after ≥150 s and ≥15 lost frames at ≥6/min, switch the copy/direct route to transcode. Pipeline latency is diagnostic only. Unless buffer quota explains the loss, remember the exact versioned media-load identity. | Node threshold/boundary unit |
| `web.learned-decode-limit` | Remembered client evidence to Auto route | Only an exact v2 codec/profile/resolution/bit-depth/dynamic-range/bitrate-bucket match may steer Auto to transcode. Legacy broad keys are discarded; Original, exact forget, and the weekly re-test restore the ordinary route. An HDR-to-SDR result names the learned client-performance cause and range loss. | Node identity, applicability, attribution, and reset units |
| `web.supply-rescue` | Repeated supply stalls | Three distinct `supply` stall episodes in 60 s make a ladder session jump down once or move direct/remux into transcode Auto. Start/end reports for one pause count once. `decode` stalls never select a rung; their measured decode rescue remains separate. | Node episode-counter and supply/decode policy units |
| `web.auto-fallback-claim` | Two automatic moves in one sample | The decode rescue, the supply rescue, and an Auto rung switch share one in-flight claim taken before the session-open request, so a single 5 s sample opens at most one replacement session and a refused path consumes none of its own one-shot latches. A failed open releases the claim. The viewer's Force transcode, the stall watchdog, and a browser stream rejection are never withheld by it. | Node rescue-collision units over the shipped controller |

### Native clients — execute the plan without inventing a second server

| ID | Fork | Current rule | Regression pin |
|---|---|---|---|
| `apple.transport-and-dv` | AVPlayer caps and direct vs HLS | Probe HEVC, AV1, HDR output, and Dolby Vision output once for every decision; bind both wire spellings to that player and repeat its v2 snapshot on every session create. A field-absent legacy document may fall back on 400/404/405 without re-probing; an explicit HEVC packaging claim may not. An HDR10 transcode decision echoes `hdr10: true` on create. Execute the server mode, except normalize even a legacy direct Dolby Vision answer through preserving copy HLS. Apple claims only DV Profiles 5 and 8, and preserved DV always uses HLS because raw progressive MP4 can advance while rendering black. | XCTest caps matrix, fallback-status contract, HDR10/create-body encoding, and legacy direct-DV normalization |
| `apple.hevc-sample-entry-claim` | AVPlayer progressive HEVC packaging | A capability snapshot that claims HEVC emits only `progressive_hevc_sample_entries: ["hvc1"]`; a snapshot without HEVC omits the field. Existing DV transport/profile, display, audio, container, and ceiling claims remain unchanged. | XCTest probe matrix plus actual snake-case encoder assertions |
| `apple.hevc-claim-no-downgrade` | Constrained POST failure vs legacy GET | A non-null sample-entry list—including `[]`—or typed `invalid_capabilities`/`unsupported_hevc_delivery` is surfaced. Only a field-absent document retains 400/404/405 compatibility fallback. | XCTest status/code and constrained/legacy matrix |
| `apple.compatibility-fallback` | Apple startup decode failure recovery | Before real playback, a preserved DV stream with an HDR10/HLG base strips to that base first; only the next media rejection uses the universal transcode. Each rescue is once and resumes the last truthful film position. | XCTest recovery ladder |
| `apple.established-hdr-recovery` | Interruption after HDR rendered | Once the item has advanced for ≥5 s, a stall or item failure reconnects the same HDR delivery once. An immediate repeat stops visibly instead of falling through to the SDR compatibility transcode. | XCTest established-delivery guard |
| `apple.buffering-recovery` | Sustained or self-recovered wait after playback began | Each newly opened item must advance for ≥5 s before six stagnant two-second samples during an explicit AVPlayer buffer wait may reopen the same delivery. The third sample first nudges Play; an immediate repeat stops with network-specific copy. Every report carries the HLS session, a per-item attempt, contiguous loaded runway, AVPlayer wait/buffer flags, access-log request/transfer counters, and the last polled server supply state; the server replaces that snapshot with a fresher live join when possible. Recovery TTFF is measured separately, and copy-HLS replacements seek forward from the preceding keyframe origin instead of replaying it. None of this is codec/HDR evidence. | XCTest recovery, runway, keyframe correction, status decode, and beacon-payload suite; Rust snapshot-race and live-join regressions; physical-iPad throttling pending |
| `apple.item-end` | Temporary live edge vs completed item end | A premature end gets one reopen. If the replacement ends at the same playhead position, a growing or known-duration stream stops visibly instead of looping sessions; a direct/offline item with no usable duration finishes at that corroborated boundary. | XCTest duration/growing matrix + same-position retry bound |
| `apple.hls-buffer-window` | Growing HLS forward buffer | AVPlayer prefers a 60 s buffer on live copy/transcode sessions, but a physical iPad fetched about 120 s ahead; the preference is not a cap. The server therefore retains 180 s behind the download frontier: the measured 120 s lead plus 30 s of back buffer and 30 s for retry/reload. Direct files and completed cached HLS keep AVPlayer's default. | Rust retained/pruned segment-set regression + XCTest item-configuration guard |
| `apple.player-system-chrome` | Custom iOS full-screen player chrome | In a full-screen iOS window, the status bar and Home indicator stay available while controls, playback info, a failure, a notice, or recovery/next progress is visible. They retire only after all player surfaces leave; a windowed iPad status bar remains system-owned. | Routing inventory pins the modifier application + iOS hosting-controller propagation XCTest |
| `apple.marker-control-row` | Marker action placement | The PlayerView call site hosts the shared one-line marker label inside `PlayerTrailingControlRow`, which owns full-width expansion and trailing placement; the button itself must not reclaim the row with a max-width frame. | XCTest shared label/row component contract; physical narrow-phone accessibility-size check pending |
| `apple.quality-session` | Picked rung vs Auto/burn height | A picked rung forces a transcode at that height. An otherwise-copyable subtitle burn preserves source height; an ordinary Auto transcode leaves the encoder-aware rung to the server. | XCTest source/rung/burn height matrix |
| `apple.subtitle-route` | Media selection vs reopen | Native rendition switches stay inside AVPlayer once the session exists. A recognized PGS overlay stays on the current item. Entering from direct, selecting/leaving a burn, or changing a burn reopens; other bitmap/styled tracks still burn. | XCTest route matrix |
| `apple.hdr-subtitle-guard` | Burn-only subtitle on HDR | A recognized PGS overlay is allowed because it does not change video. Unknown overlay versions, VobSub, and styled tracks are refused while the current delivery is DV, HDR10, or HLG. Native text still selects, and SDR playback may still burn. | XCTest subtitle/dynamic-range matrix |
| `apple.pgs-overlay` | PGS application overlay vs video mutation | Only `overlay: "pgs-v1"` selects the authenticated manifest/PNG renderer. It schedules complete compositions against the current `AVPlayerItem`, maps authored coordinates into `videoRect`, and never sends subtitle/burn session fields or reopens video. PiP and external playback are blocked while active rather than falling back to an SDR burn. | XCTest manifest, timeline, layout, item-replacement, and no-reopen policy suite |
| `android.capability-profile` | Decoder/display/sink claims | Probe decoders, display, and active audio sink for every decision; bind both wire spellings to that player and repeat its v2 snapshot on every session create. A 400/404/405 falls back to the matching legacy query; its raw `hdr` display fact and HEVC/PQ `hdr10t` fact match v2. An HDR10 transcode decision echoes `hdr10: true` on create. Apply each video decoder's own 30 fps height ceiling and claim passthrough audio when either the decoder or active sink can take it. Claim DV only when decoder and display agree; P7 is allowed only from the platform's exact `DvheDtb` enumeration and is never inferred from generic HDR or a device name. | JVM document, codec-height, display/PQ, DV-enumeration, fallback-status, and create-body matrix + Rust per-codec decision regressions |
| `android.compatibility-fallback` | Media3 startup decode recovery | Before a frame renders, failed preserving direct DV first gets a normalized remux; any remaining direct/remux failure gets one compatibility transcode; a failed transcode is terminal. | JVM fallback matrix |
| `android.required-hls-remux` | Retain a server-required copy transport | `delivery.requires_hls` is part of the effective media recipe. Initial play, seek, audio/offset changes, subtitle changes, recovery, failover, and a committed prepared replacement all route that remux through copy HLS; the prepared successor cannot change the incumbent before commit. An omitted field defaults false, and ordinary remuxes retain progressive delivery. | `androidDvDelivery` JVM transport and recipe-ownership matrices |
| `android.established-hdr-recovery` | Interruption after HDR rendered | Once Media3 renders a frame, a later HDR error retries the same delivery once. A repeat is terminal instead of silently becoming the SDR compatibility stream. | JVM established-delivery matrix |
| `android.manual-quality` | Auto/Original/rung force | Auto asks for the normal verdict, Original forbids video re-encode, and every server-advertised rung requests a transcode. The menu never invents a rung above the source. | JVM force and ladder matrix |
| `android.session-height` | Quality/burn to session height | Original and a burn that alone turns copyable video into a transcode preserve source height. A burn on an existing Auto transcode omits height, so subtitles cannot promote the server's 720/1080 rung back to 4K. Explicit quality retains its established burn promise; a copy session omits height because copied video cannot honor a rung. | JVM height and session-body matrix |
| `android.subtitle-route` | Embedded vs native session vs overlay vs burn | Direct embedded text stays in the plan. Remux/transcode text uses a native rendition session. Recognized PGS stays on the plan video as an application overlay; unsupported bitmap and styled tracks retain burn/refusal behavior. | JVM subtitle, overlay, and session-body matrix |
| `android.hdr-subtitle-guard` | Burn-only subtitle on HDR | Recognized `pgs-v1` is allowed because it does not mutate video. Unsupported bitmap/styled tracks are refused while the current delivery is DV, HDR10, or HLG, with a transient notice. If the base plan already tone-maps an HDR source to SDR, Android sends `subtitle_burn_sdr: true` and the forced burn may proceed without changing dynamic range. Native text still selects. | JVM subtitle/dynamic-range and session-body matrix plus Rust HTTP regression |
| `android.pgs-overlay` | PGS application overlay vs video mutation | Only `overlay: "pgs-v1"` selects the bounded authenticated manifest/PNG renderer. It binary-searches source-time cues, schedules exact boundaries, maps authored coordinates into the video content rectangle, and rejects stale selection/item/window work. PiP is blocked while active rather than falling back to SDR burn-in. | JVM manifest, timeline, memory, layout, and policy suite plus Compose switch/off instrumentation |

<!-- playback-routing-inventory:end -->

**How to read it:** start with the ID named by the behavior you are changing,
then read its source and pin from the TOML catalog. A new rule that changes
bytes or transport is incomplete until it has a new ID, a source anchor, a
behavior test, and a row here. Changing an existing rule means changing its
unit test and this prose in the same commit.

## Permanent Profile 8 conversion — the source becomes ordinary media

The routing inventory above owns what happens when you press Play. Permanent
Profile 7 → 8.1 conversion happens earlier, as explicit admin library
maintenance, so it is not another playback fork. An unconverted Profile 7
title still uses `server.dolby-vision-convert`; a committed title no longer
needs that route because the scanner sees a native Profile 8 source.

```text
eligible Profile 7 source
        │
        ├─ build sibling replacement · preserve every non-video track
        ├─ prove Profile 8 · no EL · duration and track counts unchanged
        ├─ fence the unchanged source · publish by same-filesystem rename
        └─ re-probe and commit ledger
                         │
                         ▼
             ordinary Profile 8 source row
```

The original is retained as `<source>.p7.orig` by default. A failed probe or
source-identity fence leaves the public source untouched; a committed ledger
row is terminal. After commit, `/decision` evaluates `dv_profile = 8` like any
other native Profile 8 file. A compatible Dolby Vision client therefore gets
`delivered_dynamic_range: "dolby_vision"` with no conversion reason—the
absence of that reason is the playback proof that no per-session rewrite
remains. The operator workflow, recovery states, and dependency diagnostics
are in [OPERATIONS.md](OPERATIONS.md#permanent-dolby-vision-profile-7--81-conversion).

## Runtime caps — what each client tells the server

On every `/decision`, each player reports what that device can decode and what
its current output can present. The v2 clients send the structured document
below; the flat query remains the mixed-fleet fallback and the spelling used by
legacy progressive URLs. Both reach the same `DeviceProfile`, so a file only
transcodes when *this* device genuinely cannot play it — not because a fixed
profile guessed conservatively.

| Cap | Probed with | Notes |
|---|---|---|
| `vcodec` | `canPlayType` + `MediaSource.isTypeSupported` | `h264` always; `hevc`/`av1`/`vp9` when the browser answers. Safari says yes to HEVC; Chrome-on-macOS via the OS decoder. |
| `vmaxheight` | Android `MediaCodecInfo.VideoCapabilities` | Per-codec direct-play ceilings such as `h264:1080,hevc:2160`. Each grade must support its 16:9 frame at 30 fps; a weak AV1 decoder therefore cannot cap a stronger HEVC decoder or receive an unsupported 4K source. Older clients omit the field and retain uncapped behavior. |
| `acodec` | `canPlayType` | `aac`,`mp3` always; `ac3`/`eac3` where supported (Safari), `opus`/`flac` per browser. |
| `container` | fixed | `mp4,webm,mov` — what a browser `<video>` accepts as a file. Notably **not** `mkv`. |
| `hdr` | `matchMedia("(dynamic-range: high)")` | `1` only on an HDR display *and* an HDR-capable codec — else the server tone-maps, because HDR on an SDR screen looks washed-out. |
| `hdr10t` | codec decode + HDR display probes | `1` only when HEVC output can be presented as PQ. This is the legacy spelling of an HEVC v2 entry whose `present` contains `pq`. |
| `dvprofile` | platform codec APIs | Exact Dolby Vision profiles the decoder and current display both accept. Apple advertises Profiles 5 and 8. Android may advertise P7 only when `MediaCodec` enumerates `DvheDtb`; neither client infers it from generic HDR. |
| `dvhls` | platform policy | Apple sends `1`: an approved DV stream still needs normalized copy HLS rather than a raw progressive file. Browser/Android omit it unless they need the same envelope. |
| `progressive_hevc_sample_entries` | progressive file-path probes / Apple policy | V2-only, exact labels admitted for original progressive HEVC in ISO-BMFF. Missing/null preserves the legacy unconstrained path; `[]` admits none. It does not grant codec, profile, HDR, or DV support. |

Android re-runs these probes for every decision because its passthrough audio
answer belongs to the active HDMI route. Each player retains that decision's
snapshot, repeats it on every session create and reopen, and uses its matching
legacy query only when the document omits the progressive packaging field and
the POST returns a legacy-compatible 400, 404, or 405. A non-null field is
never erased on retry. Detail-screen preflights cannot replace a running
player's snapshot.

The native clients use platform codec/display APIs instead of browser probes.
Android also includes audio support exposed by the active HDMI/audio sink,
because passthrough eligibility changes with the route. Apple limits progressive
containers to MP4/MOV/M4V and asks the server to remux everything else into HLS.
Apple omits `max_height` because its four probes do not prove one; it claims
Profiles 5 and 8 only when HEVC decoding, HDR presentation, and a Dolby Vision
output all agree. Generic HDR eligibility alone never becomes a DV claim,
because that hands an HDR10-only output metadata AVPlayer rejects.
Apple captures those four probes once per decision, so the POST, a legacy GET
fallback, and session creation all describe the same output state even when an
Apple TV changes display format while the POST is in flight.
On Apple TV's Theater Home feature, Play or Resume captures the output while
the viewer's surface is still visible. The initial decision and session create
use that snapshot across the full-screen transition. A later playback decision
samples the live output again.

**How to read it:** the caps are why the same file behaves differently across
browsers. A 4K HEVC/HDR MKV with DTS audio reports the *same* verdict on Chrome
and Safari — `remux`, because the container (mkv) and audio (dts) fail but the
HEVC/HDR video passes on both. What differs is the *transport*, below.

### Caps v2 — the same claims as a document

The flat query above cannot say several true things at once. A decoder that
takes 8-bit HEVC at 4K and Main10 only at 1080p has one `vmaxheight` slot, so
the web sent the minimum of its two rungs and transcoded every 4K 8-bit title
it would have direct-played. `hdr` and `hdr10t` are two bits describing one
question — can this device *present* this curve — asked once globally and once
for HEVC. And `dv=1` without `dvprofile` meant "every Dolby Vision profile,
including the dual-layer ones no consumer decoder takes".

So the same claims also have a document form, posted rather than queried:

```bash
# The v2 spelling. `force`, `audio` and `subtitle` are request-local choices,
# not capabilities, so they stay on the query string.
curl -X POST "$PLURX/api/v1/files/1234/decision?force=auto" \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"caps":{
        "v": 2,
        "client": {"kind":"web","build":"86"},
        "video": [
          {"codec":"hevc","profiles":["main"],  "max_height":2160,"present":["sdr"]},
          {"codec":"hevc","profiles":["main10"],"max_height":1080,"present":["sdr","pq"]},
          {"codec":"h264","max_height":2160,"present":["sdr"]}
        ],
        "audio": ["aac","ac3","eac3"],
        "containers": ["mp4","mov"],
        "transports": ["progressive","hls"],
        "progressive_hevc_sample_entries": ["hvc1"],
        "dv_transport": "hls",
        "display": {"hdr":true,"dolby_vision":true,"max_nits":1600}
      }}'
```

| v2 field | Replaces | What changed |
|---|---|---|
| `video[].codec` | `vcodec` | one entry per decodable codec |
| `video[].profiles` + `max_height` | `vmaxheight`, `maxheight` | two entries for one codec express a per-profile ceiling, which is what the min-of-rungs hack was working around |
| `video[].present` | `hdr`, `hdr10t` | transfer functions this codec can present: `sdr` · `pq` · `hlg` |
| `video[].dv_profiles` | `dv`, `dvprofile` | exhaustive; `[]` means none, and there is no way to claim "all" |
| `dv_transport` | `dvhls` | `hls` when preserved DV must ride the copy-video envelope |
| `progressive_hevc_sample_entries` | no flat-query equivalent | exact lowercase `hvc1`, `hev1`, `dvh1`, `dvhe` labels admitted for progressive HEVC; `[]` is explicit none, missing/null is legacy |
| `display` | folded into `hdr` | facts about the attached output, separate from decode |

The web sends this document (`capsDocument`, `askDecision`) and keeps
`CAPS_Q` for legacy progressive URLs. A document carrying
`progressive_hevc_sample_entries` never falls back to GET after 400/404/405:
dropping `[]` or a restrictive list would silently broaden the claim. This is
not negotiated feature discovery—an older v2 server may ignore the unknown
field and answer 200—so **every serving node must be upgraded before refreshed
web or Apple clients are published**. Field-absent clients retain the former
mixed-fleet fallback.

Both wire shapes reach `DeviceProfile` through one function
(`DeviceCaps::from_caps_v2`), and a test asserts a legacy `CAPS_Q` and the
equivalent document produce identical profiles — two verdicts for one device
is the failure a translation like this ships if nobody pins it. The legacy
query keeps working unchanged, including the blanket `dv=1` claim; the
deprecation happens when the clients stop sending it, not when the server
starts refusing it.

Two rules the document is strict about, both in the refusing direction:

- **Absent is never a claim.** A missing `present`, profile or ceiling means
  "not proven", never "assume yes". The optimistic reading delivers a stream
  the device cannot decode, and a black picture is worse than a transcode.
- **A `display` block overrules its codecs.** A decoder that emits PQ into an
  SDR panel shows grey and *plays*, so nobody reports it. When the client
  described a display, that display decides `hdr`.

### Session create re-derives the plan

`/decision` computes the plan; the client echoes `preserve_dolby_vision` and
`hdr10` back in the create body. `hdr10` is sent only when the decision selected
an HDR10 transcode; a capability document permits that rung but cannot request
it for an SDR title or a copy session. Those echoes used to be trusted. A create that
also carries `caps` re-runs the decision from those capabilities, and the echo
becomes an assertion:

```jsonc
{
  "playback_id": "…", "copy": true, "aac": true,
  "preserve_dolby_vision": true,        // asserted, not instructed
  "hdr10": false,
  "caps": { "v": 2, "...": "the same document" },
  "overrides": { "compatible_hdr_base": true }   // optional, named
}
```

**The server's plan is a ceiling, not a floor.** A client may always ask for
*less* than the derivation allows — that is Apple's `forceCompatibleHDRBase`
retry, and forcing the derived answer back onto it would hand the client the
exact stream it just failed on, forever. What a client may not do is claim
*more* than its own document supports; that direction is clamped, logged, and
returned as a `plan_notes` entry on the create response:

```json
"plan_notes": ["plan_mismatch: client asked preserve_dolby_vision=true, server derived false"]
```

**Never a refusal.** The stream still starts, with the server's plan. Named
overrides (`compatible_hdr_base`, `force`) leave their own note instead of a
mismatch. `plan_notes` is omitted entirely when the client and the server
agreed, which is what it should be on every create once the fleet has moved.

`POST /decision` accepts the same `overrides.compatible_hdr_base` as a viewer's
per-title choice: the HDR10 base instead of Dolby Vision, for example to see a
hybrid's own HDR10+. The decision then answers `delivered_dynamic_range: hdr10`
for the copy or direct play it would otherwise have kept as Dolby Vision. A
direct-play client reads the file without its Dolby Vision metadata. A remux
client creates the session with the decision's `preserve_dolby_vision: false`,
so create needs no override of its own. A title without an HDR10-compatible
base, or a remux on a node that cannot strip Dolby Vision, keeps the plan and
says why in `reasons` ([API.md](API.md) §7).

`GET /api/v1/system` (admin) carries the fleet view under `plan_derivation`:

| Counter | Reads as |
|---|---|
| `legacy_trusted` | creates from builds that send no document. **Zero is the migration finished.** |
| `unusable_caps` | a document this server could not read — an unknown `v`, or an empty one. A client that adopted the shape and got it wrong. |
| `rederived` | creates whose plan was recomputed from the body's own caps |
| `mismatched` | of those, how many claimed more than their caps support. **Off zero means a shipped build's caps and its player have drifted apart.** |
| `overridden` | of those, how many carried a named override |

## Track preflight — one policy answer before Play

Item detail and `/decision` answer different halves of the same question. Item
detail says what the file contains and what the server-wide policy would choose;
`/decision` says what this device can do with a request-local choice.

Every file in `GET /api/v1/items/{id}` carries `playback_defaults.audio` and
`playback_defaults.subtitle`:

| Field | Meaning |
|---|---|
| `selected_index` | The `a:{index}` or `s:{index}` chosen by `select_tracks`; `null` means no selected track. |
| `preferred_language` | The configured language code, included so a client can say "no English subtitles" without reading admin settings. |
| `preferred_language_status` | `selected` · `available` (present, but policy chose something else or Off) · `missing` (all tracks are tagged, none match) · `unknown` (an untagged track prevents an absence claim) · `no_tracks`. |

Audio selection compares language tags case-insensitively, so a track tagged
`ENG` matches an English preference. Item detail, `/decision`, offline options,
and the live HLS session use the same selector. The calculation
uses stored stream rows and one settings snapshot. It does not probe or open the
media, create a playback session, or emit the `playback capability decision`
event. The detail endpoint's separate `available` field retains its existing
path check; track selection adds no media I/O of its own.

A client preflights a choice by adding `audio=<index>` and/or
`subtitle=<index>` to `/decision`. `subtitle=-1` explicitly means Off. Unknown
indices return 400 rather than promising a stream FFmpeg cannot map. The
response then adds:

```json
"selection": {
  "audio_index": 1,
  "subtitle_index": 3,
  "subtitle_requires_burn_in": true,
  "subtitle_burn_in_blocked_by_hdr": false,
  "subtitle_route": "burn"
}
```

The audio choice replaces the policy default before codec compatibility is
evaluated, so `method`, `reasons`, `transcode_audio`, and `delivery` all describe
the selected codec.

The plan is also what *carries* the choice, not merely what it was decided
against. A remux plan's `url` is `/stream.mp4?audio=<index>`, because a bare
`/stream.mp4` re-derives the language policy and would answer a French request
with the English track the server had just decided against; remux and transcode
plans repeat the index in `audio` for the HLS session-create body. Direct play
is the one delivery that cannot carry a choice at all: the client receives the
original file and plays whatever the container flags, with no audio selector to
override it. So selecting any track other than the container's own default
(its `default`-flagged stream, else its first) reports **remux** rather than
direct play, with the reason naming the track — the same "only ffmpeg can apply
this, so remux at minimum" rule an A/V sync correction already follows. A
selection equal to the container default keeps direct play, and a request that
sends no `audio=` at all keeps its previous verdict byte-for-byte, including
the case where the *policy* default differs from the container default.

`/decision` answers in a fixed order, because the subtitle question cannot be
asked before its answer is known: audio, then the base verdict, then that
plan's `delivered_dynamic_range` — the grade with no burn in it — and only then
the subtitle. The policy default is chosen with the same deliverability
predicate the cold-start policy uses, so a non-forced bitmap track is never
returned as the default one and the web client no longer auto-applies one.

An audio-only request may echo the policy-default subtitle
in `selection`, but only an explicit `subtitle=` choice can let that subtitle
change delivery. On SDR, selecting a bitmap subtitle with no enabled PGS
overlay changes the plan to transcode and names the burn-in reason.
The HDR guard then asks one question about that no-burn grade: would burning
discard it?

| Base delivery | Verdict |
|---|---|
| HDR by copy, remux, or direct | refuse |
| HDR source transcoding and still delivering HDR10 | refuse |
| HDR source the base plan already tone-mapped | allow — the grade was spent before the burn arrived |
| SDR source, any method | allow |

A refusal reports both `subtitle_requires_burn_in: true` and
`subtitle_burn_in_blocked_by_hdr: true` and keeps the HDR delivery unchanged,
because a caller choice is not permission to replace Dolby Vision/HDR with SDR.
When the plan already delivers SDR the blocked field is false and the burn-in
reason is added normally. A native session body may still send
`subtitle_burn_sdr: true`; the session endpoint accepts and logs it but does not
consult it, since the server computes the delivered grade itself.
Text sidecars and an enabled `pgs-v1` overlay report both fields as false. For
native HLS, clients still consult each track's `native` flag: ASS/SSA and
`mov_text` are extractable text but require a burn rather than a native
rendition, so this bitmap-specific field does not classify them.

`subtitle_route` names which of the routes — `native`, `overlay`,
`sidecar`, `burn`, or `unavailable` — will *produce* the cues, and is absent when nothing is
selected. It is additive, so a client that does not read it behaves exactly as
before. The routes themselves are defined once, under
[Subtitles](#subtitles--three-independent-delivery-questions).

Selections live only for that request. Omitting both parameters uses the same
policy path as before and omits `selection`, preserving the previous response
shape; no setting is written in either case.

## The verdict — direct / remux / transcode

The engine is a pure function; its full decision tree and reasons live in
[ARCHITECTURE.md §3](ARCHITECTURE.md#3-playback-pipeline--get-out-of-the-way-first).
The three outcomes and what they cost:

- **Direct play** — `/files/{id}/direct`, HTTP range, zero transcode CPU. The
  goal state. Everything already matches.
- **Remux** — copy the video stream untouched (`-c:v copy`), fix only the
  container and (if needed) the audio codec. Pennies of CPU. The "right codecs,
  wrong container" case — MKV with HEVC the browser can decode.
- **Transcode** — re-encode the video (hardware first, HDR→SDR tone-map, sub
  burn-in). The expensive path, taken only when the *video itself* won't decode
  (codec / resolution / bitrate / HDR mismatch). Delivered as HLS.

`reasons[]` names every dimension that failed, so the Playback info panel can explain
itself. An empty `reasons[]` means direct play.

Direct play is the one delivery whose container the server does not write, so
the file's own labels are part of the verdict: an MP4 whose audio entry says
`ac-3` over E-AC-3 samples is copy-remuxed for every client
(`server.audio-sample-entry`; measurement and writer proof in the
[carrier matrix](streaming/AUDIO-CARRIER-QUALIFICATION.md#direct-play-and-the-sources-own-sample-entry)).
The label is the per-stream `sample_entry` fact, scanned for ISO-BMFF files
and backfilled from stored probes; a row without it keeps its verdict.

## Dynamic range — source, delivered, rendered

A badge built from the source probe answers "what is this file?" while the
viewer is asking "what am I getting?" — which is how a Dolby Vision disc
remux came to show a full-colour "DV P7" over a tone-mapped SDR transcode of
itself. Three layers, one owner each:

| Layer | Question | Owner |
|---|---|---|
| Source | What does the file carry? | server probe (`MediaFile.hdr` / `hdr_format`) |
| Delivered | What grade is in the bytes this session sends? | server (`delivered_dynamic_range`) |
| Rendered | Is the display actually showing that grade? | client (display/decoder APIs) |

**Delivered** rides on both responses a client already reads, with the same
vocabulary as `MediaFile.hdr` plus `"sdr"`, so a client compares source
against delivered with string equality:

- `GET /files/{id}/decision` → `delivered_dynamic_range` (always present),
  describing the plan as decided.
- `POST /files/{id}/hls/sessions` → `delivered_dynamic_range` (nullable; the
  key is omitted when the source row could not be read), describing the
  session actually created. It **overrides** the decision's value the moment
  a session attaches — a burn or a manually-picked rung produces a transcode
  the decision never promised.

Both come from one function, `plurx_core::playback::delivered_dynamic_range`,
so the two answers cannot drift. It is a reporter, not a decider: the three
deliveries are total, and the values fall out of what the pipeline already
does.

```
 direct play ────────────────▶ the source's grade, untouched
 remux / copy ─┬─ preserve DV ▶ dolby_vision   (dvh1 tag, RPUs kept)
               ├─ strip DV ───▶ the base layer: "(HLG-compatible)" → hlg,
               │                else → hdr10
               └─ non-DV ─────▶ the source's grade (the video is copied)
 transcode ──────────────────▶ sdr, always (H.264 8-bit + tone-map)
```

A client combines that with the strongest *local* signal it has — the display
is HDR-capable, and where a platform exposes it, the decoder confirming what
it engaged — and renders one of three badge states:

| State | Condition | Rendering |
|---|---|---|
| **lit** | rendered == source grade | the full-colour chip (gold DV / teal HDR) |
| **downgraded** | rendered ≠ source grade | chip dimmed, arrow suffix names what is on screen (`DV P7 → HDR10`) |
| **source-only** | no active session (detail screens) | the source's chip, undimmed |

An older client never reads the field; a newer one treats an absent field as
"unknown" and falls back to the source-only chip. Nothing breaks either way.

Direct Dolby Vision delivery also carries the server's `enhancement` report,
for original-file delivery preserving a known source profile and a probed RPU.
Its rows say the RPU and its dynamic metadata are delivered unchanged for the
display to apply, which stays true whatever the device then decodes; no badge is
active, because a badge marks Cinema's own work and this is the file's normal
use. Android seeds the report from the decision on that route; an HLS
session replaces it with its own report, and returning to direct playback
restores the decision's report. The chip and Enhancement row agree: a carried
`DYN` (a Profile 7 source converted or rebuilt as Profile 8.1) is active only
with a selected Dolby Vision codec and Dolby Vision display verdict. The codec MIME comes from the initialized Media3 codec, not merely
the input format (which can retain its DV tag during HEVC fallback). Evidence
belongs to the active player and clears with codec release/disable. A pending
codec or HDR/SDR fallback gives a carried `DYN` an inactive explanation.
This distinguishes metadata consumed by the device from server FEL/RPU pixel
processing; it does not measure the panel's optical output. Server-processed
badges retain their generation-matching processing-receipt requirement.

## Subtitles — three independent delivery questions

While an HLS text sidecar is cold, indexed Matroska playback windows use a
bounded input seek. The serving node starts the current window immediately;
up to two peers prepare the next windows concurrently. Each completed window
is published independently, so a slow peer does not delay current subtitles.
Late-file seeks use this same path. The session owns the bounded fan-out;
source attestation and replacement checks fence peer results. The complete
subtitle job continues to populate the durable store. PGS and styled burns
retain their complete-track producers. See the
[range implementation status](clients/PARALLEL-SUBTITLE-RANGES-STATUS.md) for
bounds, preroll boundary semantics and verification evidence.


Downloaded OpenSubtitles captions join the same selectable list after the
embedded ordinals. The catalog retains normalized WebVTT, provider identity,
language and accessibility flags against the file's size and modification
time. Subtitle delivery reads these captions locally from the replicated
catalog; a cold or evicted extraction cache never needs another provider
download. The existing WebVTT, HLS and text-burn paths consume the acquired
track with absolute media cue times. Replacing the source invalidates the
association; rescanning the unchanged source preserves it.

Every subtitle in `/decision` carries `text` and `native` plus an optional
`overlay` capability. They are not interchangeable claims. A client that reads
one for another either offers a track the server will refuse, hides a route it
can serve, or restarts/re-encodes video that could remain untouched.

| Flag | The question it answers | True when | The route it unlocks |
|---|---|---|---|
| `text` | Is there text here at all? | the codec isn't a bitmap (`is_bitmap_subtitle`) | `GET /files/{id}/subs/{index}.vtt` — the extracted WebVTT sidecar, and a `<track>` on a direct/remux `<video>` |
| `native` | Can this be an HLS rendition? | `is_native_text_subtitle`: `subrip \| srt \| webvtt \| vtt` | an `EXT-X-MEDIA` line in the native master, and an accepted `subtitle` index on `POST /files/{id}/hls/sessions` |
| `overlay` | Can the server supply an application-rendered bitmap protocol? | `"pgs-v1"` only for PGS, only while the staged server producer is enabled | the authenticated manifest and immutable PNG routes below; it never changes video transport |

`native` implies `text`; the reverse is false, and the gap is the whole point
of having two flags. **`mov_text`** — the timed text every MP4 WEB-DL carries
— and **ASS/SSA** are `text: true, native: false`: the sidecar extracts fine,
but the rendition path would have to convert them to WebVTT while slicing
segments, and for ASS/SSA that conversion discards the positioning and
typography the release was authored with. So they are absent from the native
master, and asking for one by index is a 400 (`"the selected subtitle
requires burn-in"`) rather than a rendition that silently plays wrong.

The practical rule for a client: **gate a session-mode subtitle pick on
`native`, use `text` for the sidecar, and recognize only overlay protocol
values the client implements.** An absent or unknown `overlay` value is
unsupported, not a preparation state. VobSub and XSUB remain burn-only.

Those flags say what a track *could* be. For the track actually selected,
`/decision` collapses them into one answer, `selection.subtitle_route`, and
these five values are the whole set. Each is one `SubtitleKind` from
`plurx_core::tracks::subtitle_kind`, the single classification the track
list, the `.vtt` route, the burn plan, translation, the Jellyfin answers and
the ride-along store all read. A codec has a deliverable kind only when ffmpeg
has a built-in decoder for it; an unknown name is `unavailable`, never text:

| `subtitle_route` | Chosen when | Where the cues come from |
|---|---|---|
| `overlay` | the PGS overlay is enabled and serving this track | authenticated manifest plus immutable PNGs, composited by the client over untouched video |
| `native` | the codec survives conversion to WebVTT | an HLS rendition the player selects itself |
| `sidecar` | the track is text but cannot be a rendition — ASS/SSA, `mov_text` | `GET /files/{id}/subs/{i}.vtt`, and only ever as a manual pick, since these are not eligible as a default |
| `burn` | an image format with no overlay route — VobSub, XSUB, DVB, or PGS while the overlay is off | drawn into the frames by the transcode with the bitmap `overlay` graph, subject to the HDR guard above |
| `unavailable` | no built-in decoder reads the codec — DVB teletext, ARIB, TTML, an unclassified name | nowhere: left out of the native `subtitles` list so no client offers a pick that can only fail; an explicit ask by index is refused by name on every route (`.vtt` 400, `subtitle_not_text`, `vod_subtitle_undeliverable`) |

The field says how the cues are *produced*, not which transport carries them: a
`native` rendition and a `burn` both ride the same HLS session. Clients may
adopt it later; today it only adds a name for a decision they already
reconstruct from `text`, `native`, and `overlay`.

A burn the server's ffmpeg build cannot run is refused when the session is
opened, naming the missing filter — see [Burn-in is preflighted against the
ffmpeg build](#burn-in-is-preflighted-against-the-ffmpeg-build).

### PGS overlay server contract — staged and default-off

The server side of `pgs-v1` is implemented behind Settings → Playback →
*Serve PGS subtitles as an overlay* (`subtitles.pgs_overlay`, off by default;
`PLURX_PGS_OVERLAY` seeds it once and is no longer the gate) and is
off by default while physical-device HDR/Dolby Vision acceptance remains
incomplete. Apple and Android have automated application renderers, but that
does not make the server capability production-ready. When off,
`/decision` omits `overlay` and the overlay routes return 404.

Enabling the gate changes subtitle delivery only and never alters video bytes.
It **does** let `/decision` select a non-forced PGS track as the default — but
only for a client that claimed it can draw one, **or** for one that sent no
capabilities document at all. Those are two different absences and the server
reads them as opposites; the distinction is the contract:

- **The field is absent or empty in a document the client sent.** That is a
  client saying what it can do and not naming this. It is offered no PGS
  default *on account of the overlay*, and it is told that selecting a PGS
  track requires a burn-in — which for that client is true. (A **forced** PGS
  track on a base delivery that is already SDR remains eligible as a default
  for every client, gate or no gate. That rule predates the overlay and is
  unchanged by it: a forced track carries dialogue the picture depends on, and
  on an SDR base the burn costs no grade.)
- **No capabilities document at all**, i.e. the legacy `GET /decision` query,
  which has no slot for the claim. That is silence, not a refusal, and it is a
  *mixed-fleet* path rather than an old-client one: both native clients fall
  back to it on any 400/404/405. It gets the answer this server gave before the
  claim existed — the gate alone. A renderer-less client that reached that path
  would therefore be offered the overlay; in the fleet today none can, since
  the web never falls back and the two clients that do both claim the protocol.

A client advertises the claim as `subtitle_overlays: ["pgs-v1"]`.

`overlay` on the track itself is **not narrowed by the caller's claim**, in
either of those two cases — it is still governed by the gate, which is why it
is absent entirely while the gate is off. It answers what this process can
deliver — "could this track be served as `pgs-v1` here" — and it is the only
surface that answers it, so an operator checking the Playback switch and a
client on an older build both have somewhere to look. What a client acts on is
the default, `subtitle_requires_burn_in` and `subtitle_route`, and all three
are narrowed by the claim.

(The first of those paragraphs said the opposite until 2026-09-22: it claimed
the gate "does not select an overlay automatically", which `stream.rs` has
contradicted since the selection landed.)

The manifest route is:

```http
GET /api/v1/files/{file_id}/subs/{stream_index}/overlay.json
Authorization: Bearer <user-token>
```

A warm generation returns `200 application/json`, `Cache-Control: private,
no-cache`, and a generation ETag. A cold generation starts one detached,
capacity-bounded producer and returns immediately:

```json
{
  "state": "preparing",
  "retry_after_ms": 1000
}
```

That `202` response also carries `Retry-After: 1`. The client may keep video
playing, poll while the same selection/timeline epoch remains active, and stop
polling without cancelling server preparation.

The version 1 manifest is a source-time list of complete composition snapshots:

```json
{
  "schema": 1,
  "generation": "opaque-source-fingerprint",
  "file_id": 42,
  "track_index": 3,
  "kind": "pgs",
  "timebase": "source_ms",
  "duration_ms": 7200000,
  "cues": [
    {
      "id": "c00000001",
      "start_ms": 1250,
      "end_ms": 4810,
      "canvas_width": 1920,
      "canvas_height": 1080,
      "objects": [
        {
          "image": "overlay/opaque-source-fingerprint/objects/abc123.png",
          "x": 430,
          "y": 874,
          "width": 1060,
          "height": 120
        }
      ]
    }
  ]
}
```

Intervals are half-open (`start_ms <= t < end_ms`), sorted, and non-overlapping.
Every cue is the complete active composition. Authored clears become gaps, not
empty cues. If several display sets resolve to the same source millisecond, the
producer processes them in file order and keeps the last complete state; the
intermediate states have zero display duration and never become duplicate cue
starts. Consecutive identical compositions and duplicate PNG content are also
coalesced. Both clients therefore receive one unambiguous state at a boundary.
Canvas coordinates remain authored PGS coordinates; clients map that canvas
into the current video rectangle.

Each `image` value is relative to the subtitle route and resolves to:

```http
GET /api/v1/files/{file_id}/subs/{stream_index}/overlay/{generation}/objects/{sha256}.png
Authorization: Bearer <user-token>
```

Objects return `image/png`, `Cache-Control: private,
max-age=31536000, immutable`, and a content-hash ETag. Both routes require an
ordinary signed-in user. A generation is derived from file id, subtitle index,
source size/mtime, extractor version, and schema version; a replaced source or
protocol change therefore cannot serve the previous cache.

The producer demuxes the selected stream to bounded raw SUP, opens that SUP
once, and uses the same file identity for structural preflight and parsing. It
also compares a content digest across both passes, so an in-place change is a
failure rather than permission to parse bytes that were not preflighted. The
owned raw-SUP/PCS adapter unwraps the 32-bit 90 kHz PTS clock, treats only a
jump larger than half the clock range as wrap, and rejects ordinary backwards
time. It recognizes `0xC0` Epoch Continue with the same cache reset FFmpeg
applies to every non-normal state. The normalizer then emits complete RGBA
snapshots, content-addresses PNG objects, validates the finished manifest and
every referenced object, and atomically renames the generation directory into
view. Limits include a 4096×2160 canvas, 64 objects per composition, 250,000
display sets, 256 MiB normalized/output bytes per track, a 10-minute deadline,
two concurrent producers, a two-minute negative failure memo, and a separate
2 GiB/128-generation LRU cache budget.

Route failures are stable: 404 for file/track/generation/object absence, 415
for a non-PGS codec, 422 for malformed or over-limit PGS, 409 when the source
changes during preparation, and 503 for temporary demux/capacity/timeout
failure. None of those failures authorizes a silent fallback to SDR burn-in.

## Web delivery — the browser's transport choice

A verdict names *what* to send; the client still has to pick *how*, because a
`<video>` element's tolerances differ by engine. The rule that matters:
**Safari's `<video>` will not play a progressive fragmented-MP4 — only HLS —
whereas Chromium plays progressive fMP4 fine.** So `remux` forks by browser.

```
 decision.method?
   │
   ├─ direct_play ─▶ <video src="/direct?token=…">                every browser: native range seek
   │
   ├─ transcode ──▶ /hls/start ─▶ HLS ──┬─ Safari ─▶ native HLS (video.src = playlist)
   │                                    └─ others ─▶ hls.js over MSE
   │
   └─ remux ──────┬─ Safari (useNativeHls) ─▶ COPY-VIDEO HLS ─▶ native HLS
                  │        progressive fMP4 is unplayable in Safari, so we
                  │        repackage the SAME copied video as HLS instead
                  └─ others ───────────────▶ progressive fMP4  <video src="/stream.mp4">
```

The full matrix:

| `decision.method` | Chromium (Chrome/Edge/Firefox) | Safari / iOS |
|---|---|---|
| `direct_play` | `<video>` HTTP range | `<video>` HTTP range |
| `remux` | progressive fMP4 (`/stream.mp4`) | **copy-video HLS** (fMP4 segments) |
| `transcode` | HLS via hls.js (MSE) | HLS native |

`useNativeHls()` gates the Safari column: it keys off the WebKit AirPlay API
(`WebKitPlaybackTargetAvailabilityEvent`), **not** `canPlayType('…mpegurl')` —
Chrome answers "maybe" to that query but has no native HLS, so the naive gate
would push Chrome onto a path it can't run.

## Native delivery — Apple and Android execute the same plan differently

Native players do not use the web transport table. They consume the same
`delivery` object, then apply only the platform decisions the server cannot
make.

| Server plan / override | Apple AVPlayer | Android Media3 |
|---|---|---|
| Direct, no override | Raw `/direct`; supported DV is normalized through copy HLS | Raw `/direct` |
| Remux, no override | Copy-video HLS; AVPlayer does not take Cinema's progressive fMP4 reliably | Progressive `/stream.mp4`, unless `delivery.requires_hls` selects copy-video HLS |
| Transcode | HLS session | HLS session |
| Native text subtitle needs a session | Copy HLS for a direct/remux plan; existing rendition switches stay in AVPlayer | Direct keeps an embedded text track; remux/transcode opens a native-rendition HLS session |
| PGS with recognized `pgs-v1` capability | Authenticated application overlay synchronized to the unchanged player item; PiP/external playback unavailable while active | Authenticated PNG composition scheduled from `realPosition()` and drawn in the video content rectangle; PiP unavailable while active |
| Other bitmap/styled subtitle | HLS transcode with burn-in when the current delivery is SDR; refused while it is HDR/DV | HLS transcode with burn-in when the current delivery is SDR; refused while it is HDR/DV. An HDR source already tone-mapped by the base plan is an SDR delivery. |
| Direct + manual A/V correction | Not currently exposed by the Apple player | Progressive remux, because ffmpeg must apply the correction |
| Finished cache hit | HLS VOD; seek in place | HLS VOD; seek in place |

**How to read it:** direct/remux plans mean the source video is copyable, not
that every platform must use the same container. A subtitle rendition or audio
selection may move either native client into an HLS *session* while leaving the
video a remux. Only a transcode verdict, burn, picked rung, or compatibility
fallback authorizes different video bytes.

Android records the attached transport as part of the effective media recipe.
Initial play, seek, audio/offset changes, subtitle changes, recovery, failover,
and a committed prepared replacement all consult that one value; a successor
does not become authoritative until commit. This keeps a required-HLS remux on
copy HLS without migrating ordinary remuxes away from progressive delivery.

## Copy-video HLS — the remux path Safari can play

This is the fork that keeps Safari at source resolution. Without it, Safari
would reject the progressive fMP4 remux, and the player's error-fallback would
re-encode the whole 4K stream down to 720p (see next section) — that was a real
bug: identical file, Chrome kept 4K, Safari dropped to 720p.

**What it does:** copies the source video into HLS *untouched* — the original
4K HEVC/HDR bitstream, no re-encode — and transcodes only the audio when the
browser can't take the source codec. It is a remux, packaged as HLS.

**How it's built** (`copy_pipe_args` / `hls_copy_args` in
`plurx-core/src/transcode`, driven by `TranscodeManager::start_copy`):

```
 ffmpeg -ss <resume> -readrate_initial_burst 90 -readrate 2 -i <file>
        -map 0:v:0 -c:v copy [-tag:v hvc1]        # video untouched; hvc1 so Safari decodes HEVC
        -map 0:a:<n> -c:a aac -b:a 256k           # audio → AAC only when needed (else -c:a copy)
        -movflags frag_keyframe+empty_moov+…      # one continuous fMP4, one fragment per GOP
        -f mp4 pipe:1                             #   → plurxd cuts the segments (copyseg)
                                                  # non-HEVC/H.264 sources keep ffmpeg's HLS muxer
```

**Who cuts the segments.** On an HEVC or H.264 source Cinema does, not ffmpeg:
ffmpeg writes one continuous fragmented stream down a pipe and
[`copyseg`](../crates/plurxd-media-core/src/copyseg.rs) publishes a boundary only in front
of a keyframe a player will not discard a leading picture at, because on an
open-GOP remux every ordinary boundary costs exactly one frame
([STUTTER-4K.md](streaming/STUTTER-4K.md) §5.6). Everything downstream is unchanged —
same `init.mp4`, same `segNNNNN.m4s`, same append-only EVENT writer history —
and a stream the reader cannot follow falls back to ffmpeg's own muxer once,
automatically, so the worst case is the behaviour above. The HTTP view becomes
a sliding media playlist after retention starts; the writer history stays
complete so pacing and subtitle timing still know the real segment durations.

Three details, each load-bearing:

- **fMP4 segments, not MPEG-TS.** Apple does not support HEVC inside a TS
  container; the transcode path's `.ts` segments would silently fail on Safari.
  The copy path emits `init.mp4` + `segNNNNN.m4s` and the segment handler serves
  them as `video/mp4`.
- **`-tag:v hvc1`.** MKV HEVC is usually tagged `hev1`, which Safari renders as
  a black frame; the sample entry must be `hvc1`. Harmless if already hvc1.
  A preserved Dolby Vision stream keeps `dvh1` instead, but only when its base
  is *not* backward-compatible (Profile 5): 8.1 and 8.4 are HDR10 and HLG
  enhancements, and Apple's contract requires those to keep the compatible
  entry with the profile advertised separately in `SUPPLEMENTAL-CODECS`.
  **One latent inconsistency, deliberately left:** a *preserved Profile 7*
  stream over an HDR10-compatible base takes the same `hvc1` branch, while
  `copied_hls_codecs` advertises `CODECS="dvh1.07.LL"` for it — the master
  playlist and the sample entry disagree, and nothing defends `hvc1` for
  Profile 7 the way `tag_for`'s doc comment defends it for 8.1 and 8.4.
  Paul's ruling, 2026-09-03: leave it, and record it here.

  It is **rare, not unreachable**, and the difference is worth stating
  precisely because a ruling is only as good as its reachability premise.
  Apple claims `{5,8}` and the web claims `{5,8}`; neither can reach it.
  Android claims 7 whenever the device's HEVC decoder enumerates `DVHE_DTB`
  (`CapsPolicy.kt`: `DolbyVisionCodecProfile.DVHE_DTB -> claimed.add(7)`,
  pinned by `CapsPolicyTest`), so a box with a dual-layer decoder does reach
  it. The delivery still plays — that client asked for the profile it is being
  handed, which is the whole reason the preservation is allowed at all. What
  it cannot rely on is the master playlist and the init segment agreeing about
  the fourcc, which is the inconsistency and not a decode failure.
- **Burst-then-hold pacing.** Copy runs as fast as the disk allows; without
  pacing, a 45 Mb/s 4K session would dump the whole file into the session dir
  at once. This was a bare `-re` — ~1× real time — until 2026-07-28, and that
  was the bug behind "4K starts, then buffers a few seconds in": producing
  segments at exactly the rate they are consumed means the player's runway is
  whatever it fetched before playback began and never grows, so every hiccup
  after that is a stall. Worse on an Apple TV, which wants ~3 segments before
  it starts at all. Now the session delivers a configurable head start
  flat-out (`-readrate_initial_burst`, default 90 s, when the ffmpeg build honours
  it — some builds declare the option but ignore it at runtime, detected by a
  behavioural probe in `ffmpeg.rs`) and then settles to a small multiple of
  real time (`-readrate`, default 2×), while the disk is bounded by the
  ahead-window suspend below instead of by starving the viewer. An ffmpeg older
  than 5.1 has neither flag and falls back to `-re`.
  The source input that feeds ffmpeg has its own limit, and it takes the same
  head start. A client that declares `source_telemetry: "film-v1"` (the web
  player) reads unpaced. Any other client (the Apple and Android apps) is held
  to three times the title's average bitrate per five seconds until its first
  playback control, which cannot come before the first playlist. The session's
  source input therefore reads `playback.hls_burst_secs` of film (512 MiB at
  most) at source speed first, as an indexed session's does.
- **The ahead-window suspend.** Once a session is more than
  `playback.hls_ahead_max_secs` (default 180 s) of content ahead of the last
  segment the client fetched, the request-side flow controller SIGSTOPs its
  ffmpeg. A later media fetch that brings the reserve to 150 s or less
  SIGCONTs it; the 30-second gap prevents a fast encoder from toggling once per
  segment near the ceiling. The per-session byte limit releases at half. The
  global limit enters on total live scratch, but releases when the drainable
  sum of bytes ahead reaches half; retained history behind every client is
  still real disk usage but cannot make release structurally unreachable. The
  15-second reaper is a repair pass for a
  producer nobody is requesting from, not the normal trigger. Session status
  reports the active hold as `time`, per-session `bytes`, or `global`, plus the
  matching release value; Playback info on web and Apple shows both beside a held
  session. This is the bound `-re` used to provide, minus the part where `-re`
  also capped the buffer. A stopped process costs nothing, resumes instantly,
  and — unlike a rate limit — adapts to a viewer who pauses. SIGKILL works on a
  stopped process, so the idle reaper and the admin stop button need no special
  case.

  A hold is not proof that the producer starved the client. Ahead media is
  already published in the served playlist. If AVPlayer stops fetching while
  that reserve remains available, changing the release point produces more
  media the client is still declining to request.

  A hold is also not an instruction that outranks recovery, and the control
  plane now says so. When one exchange proves the client is stalled, its
  decoder starved, its runway at or below 10 s, and at least 10 s of published
  media unfetched, the resolver answers `none` instead of `hold` — for every
  hold reason, because the reason describes production and the predicate
  describes serving. Production state is never authority over serving: a client
  that can fetch published bytes may reconnect and fetch them. The hold is
  still reported in `delivery.hold_reason`, so nothing about the diagnosis is
  withheld — only the instruction, counted by
  `plurx_playback_control_recovery_withheld_total{reason,platform}`. For VOD
  the frontier that predicate reads is the contiguous materialized run measured
  from the client's own fetched segment, since a far seek can leave the title's
  published run behind the playhead.

- **Freeze attribution.** Session status exposes the last requested resource,
  request idle age, current playlist shape, published and fetched segment
  frontiers, time since producer progress, recent encode/remux speed,
  configured input pacing, delivery rate, and suspend state. An Apple stall
  beacon carries the snapshot age and last observed copy of that state
  alongside its own contiguous runway, wait/buffer flags, and access-log
  request and transfer counters. It must carry the copy because recovery can
  delete the old session before the best-effort report arrives; the server
  substitutes a fresher live join when the session still exists. A segment
  request that waits at least 250 ms, loses its producer, or reaches the 20 s
  delivery timeout is separately persisted with the wait and producer-idle
  duration. A retry already behind the retained prefix returns immediately and
  records `segment_pruned`; it never spends that 20 s waiting for bytes that
  cannot reappear. Together those facts distinguish a client that stopped
  requesting, a transport that drained its buffer, and a producer blocked on
  encode or source/media I/O.

- **Delivery is measured through the response body, not at the open.**
  Availability ends when the segment file opens; storage and transport can
  still stall for the whole time the body is draining. `delivered_bytes` and
  `delivered_bps` therefore mean *bytes actually read out of the segment*, not
  bytes the client committed to by asking for it. The older reading credited a
  client that fetched a header and then stalled with a full segment's worth of
  throughput, which is exactly the shape a delivery freeze has — the meter said
  the transfer was healthy while nothing was moving.

  A response that does not complete is attributed to one of four causes, and
  never to more than one. `segment_delivery_wait` / `storage_read_slow` fires
  once per response when a single read off storage takes at least 250 ms — the
  same threshold as the availability wait, so the two are comparable.
  `segment_delivery_incomplete` carries the terminal cause:
  `storage_read_error` (the read failed), `storage_unexpected_eof` (storage
  returned fewer bytes than the advertised length), or `response_dropped` (the
  client abandoned the body mid-segment). Each event names the segment, the
  bytes delivered, and the bytes expected. Distinguishing them is the point:
  `response_dropped` is a client that stopped requesting, `storage_read_*` is
  source I/O, and neither is producer starvation — which is what folding all of
  them into the availability wait used to imply.

  Two asymmetries are deliberate and are contract, not accident.

  - **A buffered `init.mp4` is complete when it is buffered.** `init.mp4` at or
    below the 1 MiB inspection bound is read into memory so the Apple HEVC
    tier record can be rewritten, and delivery is settled at that point —
    before the bytes are handed to the HTTP layer. A client that abandons an
    init response is recorded as fully delivered and never as
    `response_dropped`. An init segment is a few KiB and is not where a freeze
    lives, so the streamed path's precision is not worth buffering twice for;
    but the two paths do not report the same way and an operator comparing
    them should know it.
  - **A server-internal read is not delivery.** Master-playlist generation
    opens `init.mp4` itself to read the exact HEVC tier out of `hvcC`. There is
    no response body on that path, so its bytes never reach the delivery meter
    and every event it emits carries `"purpose": "internal_probe"` — client
    responses carry `"purpose": "client_response"`. Without the tag a
    playlist-time codec sniff is indistinguishable from a segment the player
    was waiting on. That read is also bounded by the same 1 MiB inspection
    limit, and its completion expectation is bounded with it: an `init.mp4`
    larger than the bound returns every byte that was asked for, and is
    reported as a skipped inspection rather than as a truncated response.

**Native startup and web bootstrap candidate (2026-10-02).** Native web HLS
assigns its source only after bounded current master/selected-child readiness.
Temporary HTTP publication failures retain the same preparation and do not
consume decode rescue. The episode shares the 40-second cold/20-second seek
attachment clock, 16 application manifest sends, and 1/2/4-second backoff.
Persistent pre-presentation rejection spends one same-session reload, then
verifies a current compatible encode route before the existing fallback.
Init transfer is not sample decode proof; ambiguous refusal is labelled
unverified and learns no decoder limit. Pause, replacement and retirement
retain exact attachment/execution/intent ownership and the original deadline.

The candidate `WebFixedHlsV1` policy freezes the explicit web transport class
at create. Accepted explicit demand uses ceil(32 seconds × rate), clamped to
32–124 media seconds, for the first snapshot. At the ceiling, whole-cut
rounding selects the largest in-grant endpoint within one maximum segment
of the target, rather than exposing the first tiny object. Existing steady production and
scratch bounds remain intact; all eligible completed endpoints publish while
reserve grows. Only actor-proved presentation promotes ActiveLowReserve, which
has no renewed startup deadline. Prefix removal retains at least 48 seconds
in a non-final snapshot. Unknown transports and legacy demand keep the
conservative policy. This is pending transport qualification, not a deployed
latency guarantee; see [the decision receipt](streaming/PLAYBACK-STARTUP-LATENCY-M2-20261002.json).

**Rolling playlist contract (2026-09-15).** Retention removes old segment
entries, so a served rolling movie playlist cannot promise append-only EVENT
semantics. It is typeless from its first response, with
`EXT-X-START:TIME-OFFSET=0`; `MEDIA-SEQUENCE` and the visible segment window
advance while that type stays fixed. The complete writer history remains
internal for duration accounting. A writer snapshot inconsistent with the
retained boundary is retried within the existing request budget rather than
exposing raw EVENT history. Completed cached VOD remains unchanged.

The old `hls_typeless_sliding` API field remains accepted for older settings
clients and peers during upgrades. It no longer selects this binary's local
playlist format; GET reports the actual local contract as true. No settings
migration changes saved values. Until remote start acknowledges the actual
worker shape, durable peer recipes retain the conservative legacy guarantee;
a new ingress must not assert its local behavior for an older worker. This
contract correction does not by itself prove Safari's initiating freeze was
caused by the playlist transition. Physical playback validation remains
separate from the parser and retention tests.

**Seek and audio-switch stay on this path.** A copy-HLS session sets
`PLAYER.method = 'remux'` (honest — no video re-encode) and `PLAYER.copyHls =
true`. The flag is what makes seeking and audio-switching re-open the HLS
session (`startCopyHls`) instead of falling back to the progressive
`/stream.mp4` Safari can't play. Without the flag, the first seek would
re-break it.

**Wiring:** `GET /files/{id}/hls/start?copy=1&aac=<0|1>` — `copy=1` selects the
copy session; `aac=1` says the selected audio needs transcoding. A cold start
gets that answer from `decision.transcode_audio`. An audio switch re-evaluates
the newly selected track against the transport that will actually attach:
native HLS uses the browser's audio capability list, while hls.js uses the
exact video/audio MediaSource pair. Without the second check, an AAC-default
file switching to AC-3 fed unsupported AC-3 into Chrome MSE and failed at
`bufferAddCodecError`. Everything else — playlist and segment serving, the
idle reaper, the fail-fast watchdog — is the shared HLS session machinery. The
start response includes additive `media_origin_ms`, the source timestamp
represented by player-local time zero. Copy sessions report the preceding
keyframe actually selected by the demuxer; accurate transcodes report the
requested start, and cached whole-title sessions report zero. New clients use
this integer origin for timeline mapping and old clients continue to fall back
to `start_seconds`.

**Playlist startup distinguishes slow work from finished failure.** While the
producer is alive, the first playlist request keeps the full 30-second window:
the copy publish gate can legitimately take double-digit seconds on a NAS-bound
4K remux. If that producer exits unsuccessfully before a usable playlist
exists, the next 100 ms poll marks the session failed and ends the request, so
the HTTP error names a server-side startup failure promptly instead of becoming
a minute-long client `manifestLoadTimeOut`. A successful exit remains ordinary
EOF because a short file may have completed cleanly, and a cached VOD has no
producer to judge and is never marked failed.

A fallback replacement owns one session-scoped transition from its final live
session check through successor publication. If the lifetime watchdog wins that
transition first, a failed stall prevents the replacement; a predecessor exit
may still fall back, but the successor claims a fresh lifetime watchdog before
the transition ends. Playlist startup and the watchdog likewise re-confirm
terminal child observations inside the boundary, so an old producer can neither
poison the new producer nor leave it unmonitored. The boundary is per session;
a slow replacement does not block another viewer's playlist or status work.
Session retirement owns that same transition before removing the manager entry
and keeps it through producer kill and scratch deletion. A replacement that won
first is therefore published and then killed by teardown; a retirement that won
first leaves a monotonic lifetime verdict that refuses any later replacement.

## The fragment index — a file's segmentation, computed once

Local copy VOD uses a complete index for the exact source and output recipe.
A missing index keeps the current local watch on the rolling presentation; it
does not make the viewer wait for a full source pass. See
[VOD-PRESENTATION-PLAN.md](streaming/VOD-PRESENTATION-PLAN.md) §2.2.

Cinema sharing uses indexed HLS copy. For a cold non-Dolby H.264 or HEVC source,
Start builds the complete index under the Source actor's admission, authority,
held-file fence and start deadline. HEVC copy requires a completed original-
header proof bound to that physical source node and object. HDR10 video and
its static metadata stay copied when the client supports them; unsupported
audio can become AAC without requiring an HDR10 video encoder. A failed or
incomplete scan refuses preparation. This path does not start an anonymous
background index job or force SDR merely because the index was missing.

**What it is.** One row per fragment of a file, produced by the production copy
pipe with the audio dropped and the input unpaced: first-sample decode time,
sample duration, output bytes on the wire, and `classify`'s clean/dirty
verdict. From it, `plurx-core::segplan` computes a whole-title segment plan
without producing a byte of media — every segment's start, duration, and
planned size, plus the audio tail a trailing-audio title needs and the
`EXT-X-TARGETDURATION` that covers all of them.

**How a repositioned producer finds its place.** Not by timestamp. M0 measured
43 repositions across 9 fixtures and a repositioned copy generation's decode
times carry no film time at all — `-avoid_negative_ts make_zero` rebases every
generation to zero, `-copyts` does not change it, and seeking to two different
boundaries yields the same timestamps. The producer instead matches the output
byte counts of its first three fragments against the index and counts planned
boundaries forward from the match. A sequence that matches nowhere, or matches
twice, is a typed failure and an index invalidation — which is also how a
re-fragmenting ffmpeg upgrade announces itself rather than silently
misaligning.

**When one is built.** Periodic discovery follows `playback.vod_index_mins`;
`0` stops discovery. Queue execution is independent. With shared preparation
enabled, a copy-VOD lookup that lacks both a source attestation and a usable
local index persists one exact-recipe analysis request. Repeated plays join
that generation. The existing worker attests the source, builds the complete
index and publishes it under its existing admission, lease and retry rules.
Automatic preparation uses normal background priority so media production
keeps precedence. An already-attested source missing its exact artifact uses
the existing shared-index job queue instead.

Preparation does not change a running session's presentation. A later create
can use the completed immutable plan. Existing analysis-request status reports
queued, running or terminal state; `vod_index_pending` describes an unmet VOD
prerequisite and its reason, not a promise that an index worker is running.
A partial source pass is never published as a complete index.

**How one stops being valid.** By mismatch, never by deletion. The stored
identity carries the source's size and mtime *and* a fingerprint of the video
branch's ffmpeg arguments, so a replaced file, a Dolby Vision preservation
path, or an ffmpeg upgrade all simply stop matching. Nothing has to notice the
change, and nothing can fail to.

**Where it lives.** Legacy indexes remain local. Shared artifacts require a
matching attested source digest and exact pipeline identity before hydration.
The identity includes the post-mux Dolby Vision conversion revision, so a
converted P7-to-P8.1 stream cannot consume an ordinary-copy index. Verified
shared artifacts can supply that converting recipe without a local legacy
index. A source replacement or pipeline change selects a different identity.

## Persistent stalls — one bounded recovery, with an outcome

The existing wait deadline records the original episode's runway, film position,
recipe and attachment identity. Loaded media with stationary presentation is an
unknown presentation fault; elapsed time does not prove decoder failure. A
network disconnect proves transfer failure, not insufficient link capacity.

The client first uses the existing native reevaluation and bounded control
request. A passive `none`, absent verdict or producer hold does not prevent the
client from repairing its own loaded presentation. A hold describes production,
not whether already-loaded bytes can be presented. Server control likewise
recognizes an active loaded/fetchable stall without requiring a false decoder
failure observation.

The existing recovery owner permits one automatic action:

- Unknown presentation or transfer faults reconnect the selected recipe,
  retaining film position, quality and tracks.
- An independently identified decoder error can select compatible recovery.
  Measured capacity adaptation remains with the existing Auto controller;
  explicit quality choices remain exact.
- A second persistent stall offers viewer actions rather than another automatic
  replacement. Pause, seek, close and newer attachment intent cancel stale work.

The attempt and its terminal outcome are separate `stall_recovery` events.
Accepted control, a fulfilled play promise, `playing`, or more loaded bytes do
not establish recovery. New presentation progress owns completion; supported
frame callbacks remain authoritative even at zero. Clients without that
observation use the existing explicit progress fallback. A same-recipe reopen
retains lifecycle identity without sending the legacy rung-reduction ticket.

## The error fallback — and the stale-reason trap

An actual decode or unsupported-format error on a direct/remux stream gets
one compatible-transcode rescue. Native aborts and transfer errors use the
existing failure owner and retain that rescue credit; re-encoding cannot
repair a disconnected link.

```
 <video> reports decode/format error on direct_play or remux (once)
        │
        ▼
 startTranscodeFallback() ─▶ POST /files/:id/hls/sessions ─▶ full H.264 transcode
                             (height omitted = Auto: min(source,1080) on
                              hardware, 720p on software — see PERF-PLAN §4.7)
```

This is a good safety net and a bad first choice. The trap it created, worth
documenting because the symptom is confusing: the fallback flips
`PLAYER.method` to `'transcode'` but **does not rewrite `PLAYER.reasons`.** So
the Playback info panel would read `Method: Transcode` next to the *remux* reasons
("container mkv…; audio codec dts…") and a 720p picture — which looks like a
decision-engine bug but is actually "the remux failed and we re-encoded." On
Safari that fired every time, on every HEVC remux.

The [copy-video HLS](#copy-video-hls--the-remux-path-safari-can-play) path
fixes the cause: Safari's remux now plays natively, so it never reaches the
fallback. The fallback remains for genuinely undecodable picks (a codec profile
even the copy path can't hand to the browser).

**How to read it:** `Method: Transcode` with a low "Now decoding" resolution
*and* reasons that only mention container/audio is the fallback firing — the
browser rejected a cheaper stream. `Method: Transcode` with a "video codec …"
or "HDR …" reason is a real, up-front transcode verdict.

## When a stream cannot start — the wait, and the named refusals

A transcode session is not ready the moment it is created. Its first media
playlist appears when ffmpeg has published enough of one, and the server holds
the request open until then rather than answering "not found". The web client
now gives manifest loading its own explicit policy: 10 s to first byte, 12 s
total load, seven HTTP retries on a 1/2/4-second capped backoff, and one timeout
retry after 1 s. Fragment policy is unchanged.

One startup attachment owns an absolute deadline (40 s cold, 20 s after a seek),
one application corrective credit, and a ceiling of 16 actual manifest sends.
If no manifest was parsed, the corrective action calls `loadSource` with the
captured current URL; an established stream keeps the narrower
`startLoad(currentTime)` recovery. Pause cancels all live startup loaders while
the absolute deadline continues to age. Resume uses the same credit, never a
fresh episode. Close, replacement, and deadline exhaustion destroy both stock
and application retry work.

`playing`, a parsed manifest, and media bytes are progress facts, not completion.
Startup retires only after the media clock advances and, when the browser
exposes a frame counter, a frame advances too. That same evidence owns TTFF.

### The playlist wait is the startup-recovery budget

`PLAYLIST_WAIT_BUDGET` is **derived from the recovery it has to outlive**, not
chosen independently:

```
FIRST_SEGMENT_GRACE  12 s   a stalled hardware start, before it is downgraded
SOFTWARE_GRACE     + 30 s   the software fallback's window to produce output
PLAYLIST_WAIT_SLACK+ 13 s   two WATCHDOG_POLLs and a respawn, so the budget
                            lands after the last verdict, not in the gap
                   ------
                     55 s
```

This bound used to be an independent 30 s, sized against the copy path's
publish gate (`COPY_PUBLISH_GATE_SECS`) and never against startup recovery. The
consequence was a defect, not a tuning miss: a hardware start that stalled had
its playlist request refused at 30 s with **twelve seconds of legitimate
recovery still to run**, hls.js escalated that to a fatal `levelLoadError`
(it is the only level, so there is nothing to fall back to), and the viewer was
told the stream had permanently failed while the server was still successfully
starting it. A mid-film bitmap subtitle burn is the likeliest session to need
exactly that fallback — a full re-encode plus a subtitle composite from a
non-zero `-ss`, with no direct-play or remux escape.

**Changing either grace moves this bound with it.** A terminal verdict is still
answered immediately: the budget is only ever spent on a session that is
genuinely still starting. A request that began before the same playback seeks,
stops, or otherwise supersedes its session also re-checks the session's
monotonic retirement verdict while it waits. It returns `session_gone`
promptly; keeping an `Arc` to retired scratch state alive is not permission to
spend the rest of the startup budget or serve that detached stream.

### Every refusal names its cause

`TranscodeManager::playlist` returns a `PlaylistError`, not an `Option`. Each
cause reaches the client as its own status and a typed `{code, message}` body:

| Cause | Status | `code` | What the client should do |
|---|---|---|---|
| No session under this id — expired, superseded, or never opened | 404 | `session_gone` | re-open, or accept that it is over |
| Producer exited non-zero before publishing (carries ffmpeg's exit status) | 502 | `producer_failed` | terminal; report it |
| Session failed after starting — stall verdict, or a fallback that could not spawn | 502 | `session_failed` | terminal; report it |
| Still starting when the budget ran out | 503 | `startup_timeout` | **retry** — the stream is being built right now |
| This ffmpeg build cannot perform the requested burn | 501 | `unsupported_build` | pick another subtitle track, or install a full ffmpeg |

Why the session's verdict has to be recorded at the moment it is taken: the
process that fails a session knows the exit status or the stall detail, and
before this the next reader had only a `failed` boolean. Every terminal cause
collapsed into one anonymous 404 and the web overlay could say nothing better
than "the server couldn't build this stream — see Settings → Logs" — which is
what an operator was told, about a failure the server had already classified
and logged, on a headless box they were not sitting at. The first verdict wins;
a later reader that merely notices the flag never overwrites it.

The web player captures that body at the transport (`xhrSetup`, `load`
listener plus a stock-loader final-send adapter) because hls.js's `ERROR` event carries only the response line —
`{code: status, text: statusText}` — and drops the body. `PlaybackPolicy`
`parseStreamFailure` / `streamFailureOverlay` turn it into the overlay's two
lines, and a `startup_timeout` is shown as **"Still preparing this stream…"**
rather than as a failure. That explanation belongs to the failed request, not
to the hls.js instance forever: when an in-instance retry emits
`LEVEL_LOADED`, the matching instance clears its stored retryable refusal
immediately. An unrelated later fatal can therefore never inherit a 503 that
playback already recovered from; a successful level reload does not erase a
terminal refusal from some other request.

The loader adapter inspects a completed manifest refusal before hls.js decides
to retry it. Authentication and structured terminal/owner failures therefore
win over the library's generic 5xx policy. Its final send boundary rechecks
attachment ownership, pause/cancel state, deadline, and the 16-send ceiling;
timers that became stale while XHR setup was asynchronous cannot leak a request.
An exhausted startup reports whether the manifest, media, or presentation was
missing. It does not relabel unknown presentation failure as decoder failure,
and the HLS startup diagnostic never fetches the playlist a second time.

A burn preflight is earlier than that transport. Its 501 comes from the
session-creation `POST`, before `attachHls` creates an XHR, so the shared API
helper preserves the typed refusal on the rejected `openSession` promise. The
burn handler renders the same two lines in the persistent player overlay. A
2.2-second toast is not the contract for a stream that has already been torn
down and cannot be built.

### Burn-in is preflighted against the ffmpeg build

Burning a subtitle needs `overlay` + `scale` for a bitmap composite, or the
libass `subtitles` filter for text. A build without them does not degrade — the
graph is rejected at spawn with `No such filter`, and that used to reach the
viewer as an anonymous failure a minute later. Homebrew's ffmpeg 8.1.2 has no
`subtitles` filter at all, so this is not an exotic configuration.

`pipeprobe::burn_filters()` asks `ffmpeg -filters` once per process, matching
the filter *column* (a substring search reports a filter any build merely
mentions in another's description). A session open that requests a burn the
build cannot run is refused at the door with 501 and the missing filter's name.
`sub2video` is deliberately not checked: it is ffmpeg's own CLI-level
conversion of a subtitle stream into filter-graph frames, not a row in
`-filters`.

**An unreadable listing refuses nothing.** A build that could not be asked is
not a build that answered "no" — the burn proceeds exactly as it did before the
preflight existed, because refusing sessions on no evidence would be a new
outage.

## The decode-margin rescue — routing around a pipeline with no slack

The error fallback catches streams the browser *refuses*. This one catches
streams the browser accepts and then cannot present smoothly — found the
hard way ([STUTTER-4K.md](streaming/STUTTER-4K.md) §5.3): a client whose median
decode of a 4K HEVC remux was 41.6 ms against a 41.7 ms frame budget. Read
that number carefully — it is **slack, not capability**. A median pinned to
the frame budget is a pipeline delivering frames just-in-time (the client
in question was an M3 Max, whose media engine loafs through this stream);
whatever the reason the pipeline holds no reserve, every spike lands on
screen. The browser's `mediaCapabilities` claimed `powerEfficient: true`
throughout; the measurement outranks the claim, and the rescue triggers on
the measurement — zero slack *plus* visible hitches — which is the right
trigger whichever component is eating the reserve.

The player measures per-frame decode cost (`requestVideoFrameCallback`
`processingDuration`, median over a rolling window) and, on an **Auto**
session playing a copy path, rescues on **frames the viewer lost**: at least
150 s of actual playback observed, at least 15 lost frames, and a rate of 6 or
more per minute. "Lost" is `drop + gap + back` — never presented, or presented
out of order. The rescue is the same `startTranscodeFallback()` restart-at-
position as the error path, once per session, and it writes a `decode_rescue`
beacon with the numbers.

The verdict is remembered under an explicit `decode-v2` media-load identity in
the browser (`plurx_decode_limits`). The identity contains normalized codec and
profile, width and height, bit depth, dynamic-range class and rich HDR format,
plus a deterministic 10 Mb/s bitrate bucket. A 90 Mb/s Dolby Vision Profile 7
file therefore cannot teach Auto a verdict about a 40 Mb/s HDR10 file merely
because both are `hevc@2160`. Missing facts use named deterministic values;
unknown is not allowed to shift bucket boundaries between loads. The bucket
keeps a one-bit metadata difference from creating a new identity while a
10 Mb/s step remains large enough to represent a materially different decoder
load in the high-bitrate 4K population this mechanism exists to judge.

Legacy `codec@height` entries are discarded on read rather than migrated. They
do not contain enough evidence to construct the new identity, so migration
would preserve the poisoning under a more impressive-looking key. An exact
match routes the next Auto play straight to a transcode, and the Reason row
says it is a **learned client-performance limit** with the measured lost-frame
rate. Two things keep the memory subordinate to the viewer: **Quality →
Original** bypasses every learned entry, and an explicit-Original session that
plays **60 s under the same 6-per-minute rate** clears only its exact identity
and logs `decode_limit_cleared`.

The server sees these too. A client that sends caps v2 includes its learned
limits verbatim, and `decide()` matches them on the same identity string —
computed in Rust from the file row rather than in JavaScript from the source
object, which is why `tests/playback/decode-limit-identity.json` pins both
implementations to the same output and both test suites read it. A divergence
there has no symptom worth noticing: nothing errors, no limit ever matches,
and the viewer simply keeps stuttering through the title they already taught
their browser to avoid.

When the server matches one, it demotes to a **transcode** — the limit is a
statement about the decoder, so the same frames in a different envelope change
nothing — and the reason string is the browser's own sentence, verbatim:

```
learned client-performance limit for HEVC Main 10 · 3840×2160 · 10-bit · 50–60 Mb/s: lost 41 frames in 60s (41/min)
```

Verbatim rather than paraphrased because the alternative puts two different
explanations of one decision in front of the same viewer, in the same UI, and
leaves the reconciliation to them. The server does not store these; it reports
them. Per-device storage is a separate decision nobody has needed yet.

When that learned route replaces an ordinary HDR/Dolby Vision delivery with an
SDR transcode, the Quality menu and Reason row name the consequence, such as
`HDR10 → SDR`. The text attributes the choice to measured client performance;
it does not claim the server found the source incompatible. Forgetting that
measurement immediately re-runs the ordinary decision, so a playable DV P7
source with an HDR10-compatible base returns to its HDR10 remux route.

**The decode figure is not allowed to decide this, and getting there took
three passes.** Clearing originally required `decodeMs` under 60% of the frame
budget, which reads `processingDuration` as decode cost — guardrail 8's
mistake, and worse here than usual, because on a pipelined decoder that figure
measures how *deep* the pipeline is. A client holding a healthy reserve reports
a **larger** one. On the 4K remux it went from 41.6 ms to 91 ms against a
41.7 ms budget once the `dvcC` fix restored the hardware path — playback
improved and the clearing condition moved further away, so the entry could
never clear and Auto stayed on a transcode permanently.

That fixed the clearing rule and left the **trigger** reading the same number
the same wrong way (`decodeMs >= 80%` of budget), which is the inconsistency
that should have been the tell. What settled it was one screenshot, 2026-07-30:
a 1920x1080 transcode at 7.5 Mb/s, **zero** dropped frames, hardware decode,
reporting **83 ms/frame against a 42 ms budget** — the identical "no slack"
verdict as the 4K remux it had just rescued the viewer away from. A gate that
condemns an 8 Mb/s 1080p stream on the machine it is judging has no
discriminating power at all, so in practice the rescue was firing on *four
hitch events in twenty seconds* — which any two-hour film produces for a dozen
transient reasons.

Two consequences worth stating plainly, because both were live bugs:

- Trigger and clear are now literally the same measure inverted, rather than
  two heuristics that can drift. They had drifted: a session the viewer
  described as flawless (6 compositor holds, 3 lost frames, two and a half
  minutes) still counted 9 "faults" against a bar of 4, so it could not clear
  its own entry no matter how well it played.
- Entries written by the old frame gate are **discarded on read** rather than
  migrated. They carry `decode_ms` and no `rate`, they were produced by a test
  that reads true on every stream, and they are not measurements of anything.
  The later `codec@height` entries are also discarded: their lost-frame
  evidence is real, but their identity is too broad to apply safely.

Found from the couch, 2026-07-30: Safari on Auto played 4K while Chrome on
Auto would not, same machine, same file — only Chrome carried the remembered
entry. The entry itself turned out to be a buffer-quota problem
(PERF-PLAN §4.3quater) wearing a decode costume, which is why a session the
browser refused buffered data on now falls back **without** recording a decode
limit.

**Three ways out, because this is invisible state that steers playback.** The
self-clearing rule above is the automatic one, and it was unreachable for a
month without anyone noticing — so it is not the only one:

| Where | What it does |
|---|---|
| Player → **Quality** menu | Names the measurement and its age when one is steering this stream, with a **Forget this measurement** button that clears it and re-measures on the spot |
| Settings → **Measured playback limits** | Lists every entry this browser carries and forgets them all |
| By itself, weekly | One Auto session ignores an entry older than 7 days and plays the source instead. A clean minute clears it; hitches re-stamp it and push the next re-test out another week |
| By itself, monthly | Entries expire 30 days after they were taken |

The expiry is the part worth arguing for: an entry is evidence about one
device, one browser build and one stream at one moment, and every part of that
moves. This mechanism exists because a 4K remux stuttered — and it stopped
stuttering without the device changing at all. Evidence with no shelf life
stops being a measurement and becomes a belief.

The weekly re-test is the same argument at a shorter horizon. Every other way
out requires the viewer to know this mechanism exists, to know it is why their
picture is soft, and to know which menu undoes it — and almost nobody knows any
of the three, so in practice the verdict was permanent. Once a week an Auto
session simply plays the source and finds out. A re-test that goes badly costs
what the rescue always cost — roughly twenty seconds of hitches before it
switches back, once a week — against the alternative of never getting the
source back at all.

And when the player *does* move a session off the original, Playback info carries
a **Switched** row saying why, for as long as that session lasts. The toast
says it once and vanishes; the Overview's Reason row is the server's verdict on
the *file* and does not change when the client switches, so neither of them
could answer "why am I watching 1080p?" ten minutes later.

**How to read it:** the **Frames** row (Playback health, dropped / total) is
the one that means something — dropped frames are what the viewer lost, and
their rate is what the rescue judges. The Decoder row (Diagnostics) reports browser MediaCapabilities predictions on
the web and decoder identity on Android; neither is a load warning. It once
showed `processingDuration` in amber, which grows as the pipeline gets
healthier, and that is how a latency figure came to be believed as load. A `Reason` beginning "this device measured …" is the remembered limit
steering an Auto session, a **Switched** row is this session having been moved
off the original, and `decode_rescue` / `decode_limit_cleared` lines in the
perf report are the same events server-side.

## Resume & progress

- Watched history remains true during a rewatch. Web Local and Shared launches
  resume a valid current position above three seconds and below 95% of known
  duration independently of that historical flag. Completed positions start over.
- **Resume** rides the same input-seek on every path: `?start=<seconds>` on
  `/direct`/`/stream.mp4`, or `hls/start?start=…`. For HLS sessions (transcode
  and copy), the response reports `media_origin_ms`; clients that understand
  it calculate `media origin + player-local time` as the true position. That
  distinction is load-bearing for copied video: a request between keyframes
  begins at a keyframe after FFmpeg normalizes its timestamp to zero, the
  preceding one on most containers and the next one where an MPEG-TS seek lands
  mid-GOP. The origin is on the source timeline (the container clock less its
  format start), measured by running the copy's own input seek. Apple seeks a newly attached growing item forward by that origin delta,
  so a stall recovery resumes at the requested film position instead of
  replaying the preceding GOP. The progressive remux exposes the same value in
  `X-Plurx-Media-Origin-Ms`; direct play needs no offset because `currentTime`
  is already source time. Older clients, and new clients talking to an older
  server, fall back to the requested start.
- **Progress** posts every 5 s and on `ended` to `POST /items/{id}/progress`,
  which drives the resume bar, "Continue watching", and the server-side Trakt
  scrobble. Best-effort: a dropped beat is not surfaced.

## Reading Playback info

Player navigation follows the shared
[player input contract](clients/PLAYER-INPUT-CONTRACT.md): hidden chrome reveals before
it can seek, the timeline previews Left/Right and commits only on Select, and
Back resolves by the same state precedence on web, Android, and Apple.

Press `i` (or **ⓘ Playback info** in the player bar) to open **Playback info**, a paged panel: Overview
(the playback method and what changed), Picture, Audio and subtitles, Playback
health, Live TV (live sessions only) and Diagnostics. It docks beside a wide
player and can be pinned as a one-line strip. Readings a session cannot supply
are listed once under Data availability rather than shown as blanks. The
readings below are the ones to start with:

| Reading | Meaning |
|---|---|
| **Method** | The delivery verdict *as currently running* — `Direct play`, `Remux`, `Transcode`, or `Transcode · cached`. Encoder and rung follow as clauses when applicable, for example `Transcode · nvenc · 1080p`. If it disagrees with the reasons, see [the fallback](#the-error-fallback--and-the-stale-reason-trap). |
| **Reason** | Why it isn't direct play, one clause per failed dimension. Empty ⇒ direct. |
| **Source** | The file's real specs (video codec/bit-depth/HDR, resolution, bitrate, container, audio) — from the server-side ffprobe, numbers the browser can't see. |
| **Now decoding** | What the `<video>` element is actually decoding *right now*. For remux/copy this equals Source resolution (video untouched); for transcode it's the target rung. Dropped frames + buffer health live here. |

The one comparison that matters: **Source resolution vs Now-decoding
resolution.** Equal ⇒ you're getting the original video (direct or remux/copy).
Lower ⇒ the video is being re-encoded down — expected for a true transcode
verdict, a red flag if the reason is only container/audio.

The panel closes when *you* close it — the `i` key or its own ✕ — and stays
open while you use the Quality, Audio, Subtitles and Sync menus, which is the
point: the reason to have it open during a quality change is to watch what the
change does to it. The menu slides clear of the panel rather than sitting on
top of it, and falls back to overlapping only in a window too narrow to hold
both side by side. On a touch screen the two still take turns, because a phone
has room for one of them and no keyboard shortcut to escape whichever is
covering the other.

## Live TV — the one stream with no file behind it

Every verdict above starts from a file: ffprobe tells the truth about it, the
fragment index says where its keyframes are, and a client can seek in it. A
tuner has none of that. There is one of it, it has no beginning to seek to, and
its "duration" is however long you keep watching. Live TV therefore does not
enter the routing inventory at all — it is its own path, with its own
refusals — and the parts of it that belong here are what a *client* has to do
differently.

**One shape, three players.** The worker node serving the tuner publishes a rolling six-segment
HLS window (see [ARCHITECTURE.md §3a](ARCHITECTURE.md)) and every first-party
client consumes exactly that: the web app through a live-only controller of its
own, Apple through AVPlayer, Android through a dedicated Media3 player. Live TV never invokes the finite-media controller on any client — no
resume point, no progress write, no watch state. A live channel is not a title
you are partway through.

**Progress is decoded frames, not position.** The obvious health check —
"has the playback position advanced?" — is wrong for live. A live window's
position can legitimately move *backwards* during healthy playback when the
window slides underneath the player. So each client renews its session on
decoded frames advancing (`getVideoPlaybackQuality().totalVideoFrames` in the
browser, rendered-frame count on Android) and falls back to position only where
frame counts are unavailable. A frozen picture with a ticking clock expires; a
moving picture with a shuffling clock does not.

**An unknown outcome is not a refusal.** This is the sharpest client rule in
Live TV, and it exists because the failure it prevents is invisible. When a
start attempt fails, a client may only clear its durable ownership marker and
retry immediately if the failure is one that is *decided before a tuner can
open*: `live_tv_disabled`, `live_tv_protocol_unready`, `drm_unsupported`,
`channel_not_found`, `settings_conflict`, `tuner_capacity`, `admin_required`,
`invalid_settings`. That list is an allowlist, not a denylist. Anything else —
a transport error, a code a newer server added, `tuner_unavailable`, whose own
message admits a tuner *may* be unavailable — might mean a tuner did open and
the answer got lost, so the client holds the marker and refuses to start again
for 90 s. A denylist here means one viewer quietly holding two physical tuners.

**The marker outlives the page.** The ownership marker is written before the
POST and refreshed during playback, token-free, and survives a page or app
restart until a release is confirmed. A tab that dies mid-session, a phone that
backgrounds and gets killed, a browser that never delivers its unload request —
each comes back to a client that knows it may still own a tuner. Keys are
immutable per session so one tab's expiry cannot delete another tab's fresh
recovery wait, and release is a real DELETE whose failure is treated as "still
possibly mine".

**What the backend still owes.** The client barrier bounds a *client's* damage;
it is not the reaper. Idle expiry (45 s with no read), producer-progress timeout
(30 s), and startup timeout (15 s) are the server's, and an orphaned capability
is reclaimed by the server whether or not any client ever comes back.

## Library-channel following — live timing over finite files

A Library channel is scheduled like a broadcast but delivered as a succession
of ordinary finite-media sessions. `resolve` uses server time to identify the
immutable generation entry on air; `sessions` revalidates that occurrence and
passes its item, offset, generation, and occurrence identity into the existing
HLS application service. The purpose participates in the session fingerprint
and is stored with the durable route, so retries cannot accidentally reuse an
ordinary VOD session or a different point in the schedule.

Following mode changes client policy, not media routing. Direct-copy and
transcode decisions still use the same probe, caps, and finite HLS machinery.
The client hides the seek surface, ignores intro/credits markers, emits no
progress or watched-state writes, and re-resolves at a programme boundary. If
the viewer pauses across a boundary, resume resolves server-now rather than
continuing the stale occurrence. **Watch from start** exits following mode and
opens the same item through the normal finite-media controller, restoring
seeking, progress, markers, and resume.

The server's enable switch and current channel visibility are checked when
resolving, opening a new following session, and on every ordinary finite-HLS
control exchange for a stored channel purpose. Disable, deletion, or a caller
who no longer has visibility ends following without changing a detached
personal title. Readiness diagnostics are deliberately absent from this
decision: they explain likely failures to an administrator but cannot veto an
explicit enable choice.

## Jellyfin clients — the same media owners, another protocol

The `/jellyfin` facade ([API.md](API.md) §24, off by default) translates a
Jellyfin `PlaybackInfo` into the native decisions above; it adds no planner,
encoder, timer or background task.

- **Direct play** is the native direct path: the source file with Range,
  bound to one play. Android TV builds its own URL from the source `ETag` (a
  one-title link). Infuse declares no direct-play profiles and asks for HTTP
  direct play, then streams the file itself; it is negotiated as a direct
  play, and its request (login and `MediaSourceId`, no play id) resolves that
  login's newest direct negotiation of exactly that source.
- **Transcode** is native VOD over HLS, copy or encoded, never the rolling
  fallback. The master is always multivariant, and TS-declaring clients get
  fMP4 fragments with the native init prefixed.
- **Subtitles** follow the client's `SubtitleProfiles` as Jellyfin decides
  them: a track the client reads from the direct file itself is `Embed`; a
  text track otherwise becomes a VTT or SRT sidecar (`External`, at
  `…/Subtitles/{index}/0/Stream.{format}`) or a manifest rendition (`Hls`)
  when the profile lists that first; a bitmap track is embedded or burned. The
  sidecar is the native extraction, with Jellyfin's start/end window applied
  when a start is given. A selected track that can only be burned makes a
  direct play a transcode.
- **Times** stay on the source timeline: a resume start is not added to cue or
  progress times.
- **Leader restarts** fence `/jellyfin` with the same 503 and `Retry-After` as
  native media; an HLS play is a native session and keeps the native grace.

## Non-goals & known limits

- **Live TV has no seek, no resume, and no progress.** A channel is not a
  title, so the finite-media controller is never invoked for it and nothing is
  written to watch state. There is no pause-and-come-back-tomorrow: pausing a
  live session holds a tuner, and a session with no reader is reclaimed in 45 s.
- **Measured on a real tuner**, an HDHomeRun FLEX 4K over an antenna: 6.4 s from
  asking for a channel to a fetchable segment, against the 15 s budget; 4.0 s
  segments; 1080i MPEG-2 + AC-3 5.1 in, H.264 720p + AAC stereo out. Two
  concurrent sessions, the third refused `tuner_capacity`.
- **10-bit sources need the conversion the chain now does.** Live output is SDR
  8-bit H.264 by contract and the software encoder pins `-profile:v high`, so a
  10-bit broadcast reaching libx264 unconverted makes x264 refuse the profile
  and FFmpeg exit before publishing. `live_video_filter` appends
  `format=yuv420p` on the paths that do not already pin a format; VAAPI and QSV
  pin their own through the hardware upload.
- **ATSC 3.0 plays**, measured on the same device: HEVC Main 10 1080 with AC-3
  5.1 in, H.264 720p with AAC stereo out, playable 9.0 s after asking against
  the 15 s budget, on a mux reading 51% signal quality. Reproduce with
  `make live-tv-hardware-check DEVICE=<ipv4> --channel <an ATSC 3.0 number>`.
- **Protected ATSC 3.0 is not playable and never will be here.** Flagged
  channels are refused by name with `drm_unsupported`. Unflagged ones on a
  protected mux fail the same way the flagged ones do — the device returns
  nothing after a flat ten seconds while reporting 98% signal quality — which
  surfaces as `startup_timeout` naming the silence.
- **HLS session disk.** A live HLS writer's history grows for its whole life,
  so the reaper keeps 180 s behind the download frontier on both the transcode
  and copy paths. That covers the 120 s fetch lead measured on a physical iPad
  — even though AVPlayer was given a 60 s preference — plus 30 s of back
  buffer and 30 s for a retry or playlist reload. Ahead of that frontier, the
  suspend window bounds the other end, so a session's directory holds roughly
  `hls_ahead_max_secs + 180 s` of content whatever the encoder's speed. At
  the default 180 s ahead limit this is about 360 s, up from the previous
  300 s span (+20%). The 8 GiB global scratch cap is unchanged. It enters on
  total scratch and releases at half based on bytes ahead across live
  sessions, so unprunable retention floors cannot deadlock every producer.
  Session status
  exposes the active `hold_reason` plus `resume_below_seconds` or
  `resume_below_bytes`, and the web and Apple overlays show the matching value
  while a session is held so that state is distinguishable from an encoder
  stall.
  Once the reaper removes an older prefix, the client
  playlist advances `MEDIA-SEQUENCE` and stops advertising those files. The
  internal index retains duration-only history for native subtitle timing;
  seeking outside the retained window still opens a fresh session at that
  film position.
- **Apple and web seek by the advertised window first.** The served playlist's
  seekable span — everything published and not yet pruned — is a real
  random-access surface, and AVPlayer seeks inside it instantly. The Apple
  client (`PlayerController.seekRoute`) maps a film-time target through the
  session's `media_origin_ms` base and seeks the item's own clock whenever
  the target lands inside `seekableTimeRanges`, holding 1.5 s short of the
  live edge and snapping targets up to 2.5 s past it onto that holdback.
  Only targets outside the window — ahead of the transcoder, or behind
  retention — replace the server session, and those replacements coalesce
  for 350 ms so remote-mashing costs one create, not one per press. While a
  replacement is in flight the predecessor item's failures are ignored:
  supersession has already deleted its playlist, so its dying fetches 404 by
  design, and reacting to them raced a second open against the first (the
  successor's own status is re-checked once the change lands). The web player
  also keeps rolling HLS targets local when they are in its buffered ranges or
  in the published range at least one playlist target duration behind the
  edge; progressive remux uses buffered ranges only. A local seek that neither
  emits `seeked` nor gains target coverage within three seconds reopens once at
  the same film target. Immutable VOD seeks stay local even outside the browser
  buffer: a missing target gets the existing 20-second seek deadline, then one
  fenced reopen at the same film target. `seeked` alone does not settle a VOD
  seek; target coverage or presentation does. The generic eight-second stall
  clock cannot spend recovery while that target is still missing, and target
  coverage starts a fresh presentation-stall observation. Android still reopens for every non-VOD seek; adopting
  the same window routing there is open work.
- **Auto adapts by restarting one encode, not by running a multivariant
  ladder.** The web controller consumes the server ladder and changes the one
  active transcode when bandwidth, runway, or classified supply stalls demand
  it. The switch is visible and bounded; seamless per-segment switching stays
  behind [ADAPTIVE-QUALITY.md](streaming/ADAPTIVE-QUALITY.md) Phase 3's decision gate.
- **Burn-only bitmap subs cost a stream restart.** VobSub and PGS without a
  client-recognized overlay capability can't be copied or `<track>`'d — a
  picture has no text to send — so selecting one re-opens the
  stream as a transcode with the subtitle composited into the frames, and
  turning it off restarts again — back through the decision, so the viewer
  returns to the direct play / remux (and the resolution) the burn took away.
  The burn's rung may not downgrade a resolution already promised: under
  **Original** it is the source's own height, and under **Auto** it is also
  the source's height whenever the verdict was remux/direct — the decision had
  already chosen to send this client the full-resolution stream, so the burn
  adds an encode, not a downscale (and costs *less* bandwidth than the remux
  it replaces). Only a burn on a genuine transcode verdict keeps the server's
  Auto rung: hardware-backed SDR follows the source up to 2160p,
  hardware-backed HDR stays at its measured 1080p output point, and software
  stays at 720p. A stored network prior may lower those starting points. A
  bitmap burn keeps the node's proven GPU tone-map (PERF-PLAN §5): the graph
  scales and maps on the GPU pinned to the
  overlay's exact frame, comes down to system memory once for the composite,
  and the encoder's upload runs after it — and a Dolby Vision source whose
  base layer is HDR10-compatible counts as HDR10 for that routing, since
  neither chain reads the RPUs. Text burns still take the CPU chain (libass
  lives there). Whether a given box holds realtime on a 2160p burn remains a
  measurement, not a promise. Direct/remux/copy carry text subs as selectable
  `<track>`s, which toggle for free.
- **DTS/TrueHD are never passed through to a browser.** No browser decodes
  them, so a remux/copy always transcodes that audio to AAC for the web.
  Native clients can receive qualified original TrueHD and DTS-family audio in
  split or muxed HLS where their reported decoders and sink allow it (see
  [CLIENTS.md](CLIENTS.md)); where they cannot, it falls back as above.

Run the fast playback policy checks without FFmpeg or a browser.

```bash
cargo test -p plurx-core playback
cargo test --locked -p plurxd-http --lib http::stream::tests::every_verdict_has_one_server_owned_execution_plan
cargo test --locked -p plurxd-media-core -p plurxd-http --lib media_sessions::tests::
node tests/playback/web-policy.test.js   # shipped browser policy
make apple-test                          # Apple transport/fallback/subtitles
make android-test                        # Android caps/fallback/subtitles
```

The inventory itself is kept honest by
`tests/validation/test_playback_routing_inventory.py`, which runs in the commit
gate. What those units cannot prove — that a shipping decoder actually presents
the selected stream — belongs to the source × quality × operation playback lab
in [PLAYBACK-TESTING.md](PLAYBACK-TESTING.md), not to another guessed codec
table.
