# HDR display peak — Android reports, browser and Apple choices

**Status:** client candidate compiled; independent review and regression
execution pending; Apple setting added in PR #1891, simulator-tested, not
device-verified · **Written:** 2026-10-22 · **Updated:** 2026-12-30.

Companion to [the display-targeted HDR10-E build](../streaming/DISPLAY-TARGETED-DV-BUILD.md)
(the server policy and phased delivery). This document describes the client
peak capability, Settings controls, and synthetic PQ comparison asset. It
records implementation separately from display qualification.

## HDR capability in the browser changes after boot

The browser half of the capability claim (`hdr`, `hdr10t`) comes from CSS
`(dynamic-range: high)` together with a MediaCapabilities `transferFunction:
"pq"` probe. The CSS answer is not constant for a page: Chrome on Linux
(Wayland, a compositor with `wp_color_manager_v1` such as GNOME in HDR mode)
answers false until its GPU process is running and true a few seconds later,
and moving a window between an SDR and an HDR monitor changes it on every
platform. The web client listens for the change and rebuilds the claim, so the
next fresh playback hears the current answer; an admitted playback keeps the
HDR claim it started with, like the peak below, so a seek never switches it
between tone-mapped and HDR. On a cold Chrome start the change event fired
0.3 s after the page script ran. Tested on Chrome 152 / GNOME 51 (nativehdr10 Mutter)
on a 616-nit panel: HDR, P3 gamut and smooth HEVC Main10 PQ decode. Firefox 157
on the same session reports no HDR capability (with or without
`gfx.wayland.hdr`), so it is offered the tone-mapped path.

## Peak reports belong to one playback

Android and the browser (and Apple, from a viewer choice only) send optional integer `display.max_nits` and `display.peak_source`
(`platform` or `viewer`) in the v2 capability document. Unknown omits both
fields. Neither HDR support, decoder capability, CSS dynamic range nor the
player's pixel rectangle implies luminance. The server owns bucket selection;
clients send the report rather than a rounded bucket. No minimum luminance is
collected in phase 1. Apple has no display report, so it never sends
`platform`; Auto is Unknown and omits both fields.

A fresh playback captures a peak. Seeks, audio/subtitle changes, Auto-rung
re-decisions and prepared successors retain that peak, including Unknown, so
one session cannot silently change its mapped luminance. Settings changes and
display changes take effect on the next fresh playback. Stop and reopen the
title if you need the new display's target immediately.

The choices are the server's display targets (`DISPLAY_TARGET_BUCKETS`), so a
chosen value is mapped as chosen. A platform report between two targets rounds
down to the lower one. 500, 800, 1400, 2500, 3000 and 5000 were added on
2026-12-30; an older server rounds them down to its own nearest lower target.

| Client | Auto | Explicit choice | Storage |
|---|---|---|---|
| Android / Android TV | Reads the active/default display's `HdrCapabilities.desiredMaxLuminance`; non-finite, ≤0 or ≥5000 nits means Unknown. Valid fractions truncate to integer nits. | 400 · 500 · 600 · 800 · 1000 · 1400 · 1600 · 2000 · 2500 · 3000 · 4000 · 5000 nits, sent with `viewer` provenance. | Device DataStore, Settings → Playback → HDR display peak. |
| Browser | Unknown; the browser has no nits API. | The same choices, sent with `viewer` provenance. | Per-browser `localStorage` key `plurx.hdrDisplayPeak`, Settings → Playback → HDR display peak. |
| Apple (iOS, tvOS) | Unknown, labelled "Auto (unknown)"; EDR headroom has no fixed nit value. | The same choices, sent with `viewer` provenance. | `UserDefaults` key `plurx.hdrDisplayPeak`, Settings → Playback → HDR display peak (added 2026-11-23). |

Android probes fresh capability documents on every decision. A display listener
lives with the player screen, re-reads HDMI/display changes for the HDR badges
and diagnostic log, and unregisters on disposal. It never mutates admitted
`decisionCaps`; the next fresh decision re-reads both the display report and
saved override. Browser incumbent re-decisions copy the original peak even
while decoder and measured-presentation geometry facts refresh.

Android build 178 includes the client control. There is no readiness gate on
the viewer's choice. Browser storage refusal displays a save error and keeps
Auto/Unknown rather than claiming that the preference persisted.

## PQ comparison — signal values, not optical measurement

The browser card includes a synthetic HEVC Main10 `hvc1` MP4. Ten columns,
left to right, are labeled 100 · 200 · 400 · 600 · 1000 · 1600 · 2000 · 2500 · 3000 ·
4000 nits. 2500 and 3000 were added on 2026-12-30.
Each column contains a 90% left half and a 100% right half. Choose the highest
labeled step whose halves remain distinguishable on an actual HDR output.
For Pro/Studio Display XDR, the suggested starting value is **1000 nits**,
using sustained full-field capability rather than the 1600-nit highlight peak.

HEVC Main10 and actual HDR presentation are required. A browser can reject the
clip or tone-map it to SDR, and the app cannot verify the output mode. If HDR
presentation is uncertain, keep Auto or use a known sustained specification.
The pattern is encoded PQ video, not a CSS/SDR imitation, and it is not an
optical calibration or a display certification.

The clip uses BT.2020 primaries and non-constant luminance matrix, ST 2084
transfer, 10-bit limited range, neutral chroma 512, and luma
`round(64 + 876 × PQ(nits / 10000))`. Its synthetic mastering metadata uses
BT.2020/D65, maximum 4000 nits, minimum 0.005 nits, MaxCLL 4000 and MaxFALL 0
(unknown). These describe the synthetic signal, not a source title or a
measured monitor.

| Step (nits) | 90% code | 100% code |
|---|---|---|
| 100 | 500 | 509 |
| 200 | 562 | 571 |
| 400 | 626 | 636 |
| 600 | 664 | 674 |
| 1000 | 713 | 723 |
| 1600 | 757 | 768 |
| 2000 | 779 | 789 |
| 2500 | 800 | 810 |
| 3000 | 817 | 827 |
| 4000 | 845 | 855 |

Generate or replace the embedded clip from the repository root:

```bash
mkdir -p target/hdr-peak-pattern/tmp
TMPDIR="$PWD/target/hdr-peak-pattern/tmp" python3 scripts/generate-hdr-peak-pattern --update
# Requires CPU FFmpeg with libx265 + ffprobe on PATH.
```

The generator writes its raw source, MP4, probe and exact command/version/hash
provenance under `target/hdr-peak-pattern/`. It declares the known synthetic
color domain on the raw input before `-i`, as well as on the encoder output,
and explicitly requests MP4 `write_colr` alongside `faststart`. The generator
refuses to embed a result unless its container has BT.2020/ST2084/BT.2020nc
limited-range `nclx` metadata. FFprobe's stream tags alone can come from HEVC
VUI and do not prove this container tag.

The original embedded clip omitted `nclx`. Adding `write_colr` alone with
FFmpeg 9.0.2 produced unspecified primaries and transfer (2/2), despite x265's
9/16 VUI tags; the strict guard rejected that artifact before embedding.
Declaring the raw frame color properties before `-i` supplied the muxer with
the required 9/16/9 limited-range metadata. The failed generation is retained
in `target/hdr-peak-pattern/generation.log`; the successful replacement is
recorded in `generation-input-colors.log`, `provenance.json` and
`decoded-verification.json` in that directory.

It uses no external media. The embedded MP4 is 1280×256 (64 pixels per half column) and
19,802 bytes; no separate media endpoint or runtime generator is required. FFmpeg
9.1 produced SHA-256
`582008e21fc83b504919ff59b33f50fa560831dba952d0029e45a5c86856f066`.
Its two decoded frames have raw SHA-256
`4effa40839f36b972fa35ede902ccf4e6e0b397857f88457fbc360657e500c07`,
identical to the generated source in the actual CPU decode check.
Reproducible MP4 bytes require the same encoder/tool versions; the signal
code values remain defined above.

## Validation — compilation is not display acceptance

The candidate passed Android `:app:compileDebugKotlin` and
`:app:compileDebugUnitTestKotlin` with Java 21 / SDK 37. No tests executed at
that stage. Changed JavaScript passed `node --check`. FFprobe confirmed Main10,
`hvc1`, `yuv420p10le`, limited BT.2020/ST2084 tags and static metadata. A lossless
FFmpeg decode reproduced the raw pixels exactly. These are artifact/static
checks; no browser HDR rendering, HDMI hot-plug, Android TV interaction or
photometric qualification is claimed.

After final independent review, focused regressions are:

```bash
node --test tests/web/hdr-display-peak.test.js tests/web/shared-decision.test.js
node tests/web/settings-sections.test.js
clients/android/gradlew -p clients/android :app:testDebugUnitTest --tests 'tv.plurx.app.data.CapsPolicyTest'
```

`hdr-display-peak.test.js` exercises Unknown, local persistence/provenance,
incumbent/new-playback separation, storage refusal, embedded `nclx` tags, and
that the comparison labels, the generator's steps and the embedded clip's hash
stay together.
`CapsPolicyTest` covers invalid Android reports, overrides, serialized provenance
and retained capabilities.

Apple (2026-11-23, PR #1891): the tvOS simulator ran only the focused
`AppleClientTests` and `SharedDecisionClientTests` cases for the setting (wire
spelling, storage, `AppModel.playbackDecision` and `SharedDecisionClient.decision`
retaining the admitted peak); the iOS scheme was built but its tests were not
run. No physical iPhone, iPad or Apple TV was used, so no Apple display
presentation, HDMI change or photometric result is claimed.

Physical acceptance remains open: prove actual HDR
presentation before using the comparison, and verify HDMI changes reach a new
session while the current session and successors keep the admitted target. The
owner waived the Apple check on a physical HDR10 display on 2026-12-02; it was
not run.
