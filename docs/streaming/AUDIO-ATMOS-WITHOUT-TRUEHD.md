# Atmos for receivers without TrueHD

**Status** Building · Updated 2026-12-19 · Efforts E-7C1CCB6AAD (AC-7), E-292F8E56AD

Split out of the [audio transport parity plan](AUDIO-TRANSPORT-PARITY-PLAN.md)
§3.4, which ranks these forms (§3.2: object-preserving forms at rank 2, the
object render at rank 2b). Sections 1–3 are §3.4 as it stood; section 4 is
the object render. Player receipts live in the
[carrier matrix](AUDIO-CARRIER-QUALIFICATION.md).

## 1–3. E-AC-3 JOC: preference, preparation, receipt, signalling

The only common format for the two measured setups is E-AC-3 JOC. Order of
preference:

1. A verified-equivalent JOC companion already in the source.
2. A prepared derivative from a licensed Dolby Encoding Engine ADM/DAMF path,
   if one is available to the owner.
3. The experimental chain `truehdd` or `oadec` (TrueHD → DAMF/ADM BWF) into
   JOCForge (ADM BWF → E-AC-3 JOC; file-based; 5.1 is its validated path;
   its README records a silent-playback case on the iOS system decoder).

Whichever source is used, it ships only as a **prepared derivative** in the
existing prepared-soundtrack artifact machinery, keyed to source generation,
track index, recipe and tool versions, and therefore available on every
transport through 3.1. Live JOC encoding is out of scope.

**Acceptance receipt, per setup (Hisense U7 internal speakers; Apple TV 4K
to Sonos Arc):** excerpt and tool versions; an independent parse of the JOC
extension and `dec3` complexity; HLS `CHANNELS` matching it; sustained
audible playback and a seek; the device's own indication (U7 input/render
mode; Sonos app Now Playing "Dolby Atmos", with the Apple TV audio settings
recorded); and a plain E-AC-3 control under the same settings. Delivered-JOC
evidence and device-rendering evidence are recorded separately.
When both encoder chains are available, compare the same source excerpt
with matched layout, bitrate and playback settings. Retain each chain’s
packet, signalling, seek and rendering results per setup. If an
encoder or renderer receipt cannot be obtained, the effort records the
concrete blocker (AC-7).

**Built (slice 6a, signalling).** The `dec3` extension's complexity index is
a proved init fact (`DolbyAudioSampleEntryFacts.joc_complexity`; a JOC flag
without an index is malformed). A copied E-AC-3 JOC soundtrack on split HLS
is admitted with it, and the split master writes `CHANNELS="{n}/JOC"` (Apple
HLS Authoring Specification) instead of the bed channel count; before this a
selected Atmos E-AC-3 track failed the split generation outright. Rolling
native split still refuses a JOC init at projection (its one rendition is an
encode). Encoded VOD can publish an independently verified E-AC-3
companion alongside encoded video. The paired fallback stays AAC.
#2411 protects the object contract across
prepared switches. #2419 supplies measured sibling evidence where companion
copy is supported. A failed measurement leaves the selected program in place.

## 4. Object render to 7.1.4 PCM

Below every object-preserving
form and above the lossless bed: the server decodes TrueHD Atmos with the
`truehd`/`oamd` crates (`plurx-object-render`), places its objects on a
7.1.4 layout and sends 12-channel 24-bit integer PCM (`ipcm`) in the
muxed fMP4. It is a channel render, not object carriage
(`carries_objects` stays false), and every surface names it
"7.1.4 PCM (object render)", never Dolby Atmos. It is admitted only for
a 48 kHz TrueHD Atmos source, a `pcm_s24le` sink that decodes 12
channels on a route of at least 12 and declares
`object_render_layouts: ["7.1.4"]` (the tvOS build and Safari on macOS over
native HLS, each from its own receipt), and the `OBJECT_RENDER_CELLS` carrier cell. The render is live
only: about forty times realtime on one core, fed to the producer on
fd 9 by a second demux of the source; a stored output withholds the
declaration (`AudioClaim::profile_without_object_render`) and keeps the FLAC bed,
because a 12-channel film is about 12 GB. Any decode or render error
ends the producer, never a silent bed. The upstream decoder is
experimental; its versions are pinned exactly and an upgrade repeats the
render golden check.

The render runs inside plurxd on its own thread (safe Rust, `catch_unwind`),
fed by a second FFmpeg demux of the source; the producer reads its PCM on
descriptor 9 (`OBJECT_RENDER_INPUT_FD`), after the copy measurement outputs
(6, 7) and a copy range child's HEVC source tap (8). A helper process was
rejected: plurx forbids non-launcher spawns, and feeding FFmpeg from itself
deadlocks its scheduler. tvOS proves heights by route channels (12 or more),
since `isSpatialAudioEnabled` is false on HDMI. The copy master declares the
source rate plus 13.824 Mb/s for a render session.

A Dolby Vision title whose picture is spliced inside one player (the native FEL
splice) carries the render as its own `ipcm` rendition. The PCM starts on the
decode time of the first copied picture, measured before the start, so neither
track is stretched: a stretched PCM sample would claim time it has no sound for.
If that time cannot be measured, or the splice's resume is refused, a start that
only prefers this route goes to the indexed one, which serves the render. Any
other rolling copy serves the lossless bed as it always has. When the split
itself is declined after the start, the same rolling copy keeps the render,
muxed, and a takeover reproduces it in the layout the session was issued.
