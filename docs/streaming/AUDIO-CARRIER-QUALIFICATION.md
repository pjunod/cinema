# Audio carrier qualification matrix

**Status:** open — no new cell is qualified yet.

Effort E-7C1CCB6AAD, brief
[AUDIO-TRANSPORT-PARITY-PLAN.md](AUDIO-TRANSPORT-PARITY-PLAN.md) 3.1.

The carrier table (`crates/plurx-core/src/playback/carrier.rs`) decides which
packager may copy which soundtrack. A cell may be added or promoted only with
a receipt here, per player build and separately for muxed and audio-only
renditions. Parsing a sample entry is not qualification.

## 1. Cells carried today

These cells were carried on `main` before the table existed. They are kept as
they were; their receipts are the history of the paths that wrote them, not a
new run. A regression found against one is recorded here and the cell is
demoted.

| Packager | Codec | Carriage | Rendition |
|---|---|---|---|
| muxed remux (progressive, muxed VOD copy) | aac, ac3, eac3, mp3, flac, alac | carried | muxed |
| muxed remux | truehd | with `mlpa` claim | muxed |
| muxed remux | dts | with `mp4a.A9` claim | muxed |
| rolling copy pipe | aac, ac3, eac3, mp3 | carried | muxed |
| split audio rendition | aac, ac3, eac3 | carried | audio-only |
| split audio rendition | truehd (prepared) | with `mlpa` claim and a 48 kHz TrueHD passthrough sink, or a stated decode ceiling that covers the source (mpv decoding; receipt pending on the ROG, E-2F9343736C) | audio-only |
| encoded VOD lattice | none | refused | — |

## 2. Cells to qualify

Each row needs a receipt on every player build that would be offered it:
AVPlayer (iOS and tvOS, OS version), Media3 1.10.1, hls.js on each browser's
MSE, mpv/libavformat (version).

| Packager | Codec | Rendition | Why it matters | State |
|---|---|---|---|---|
| rolling copy pipe | flac, alac | muxed | lossless copy on rolling HLS (AC-2) | not run |
| rolling copy pipe | truehd, dts | muxed | copy on rolling HLS for passthrough receivers (AC-2) | not run |
| split audio rendition | eac3 with JOC | audio-only | Atmos to the Hisense U7 and Sonos Arc (AC-7) | not run |
| split audio rendition | flac | audio-only | lossless split (AC-2) | not run |
| split audio rendition | dts | audio-only | DTS-HD MA copy on split (AC-2) | not run |
| encoded VOD companion | AAC-LC at 44.1 and 48 kHz, AC-3 and E-AC-3 at 48 kHz | audio-only | brief 3.1, encoded VOD | existing split writer, player receipts pending |
| encoded VOD companion | other codecs | audio-only | brief 3.1, encoded VOD | needs a qualified writer |
| muxed remux | encoded ALAC (lossless rank) | muxed HLS and progressive | TrueHD/DTS-HD MA at a verified speaker layout | standard 7.1 refused, see below |
| muxed remux | encoded FLAC (lossless rank) | muxed HLS and progressive | the same for clients that decode FLAC multichannel | seek and speaker map failures below |

The encoded companion reuses the split audio writer alongside projected
video. The manager fixture compares every copied payload with FFmpeg
demux output, checks the native clock, burns PGS into video and exercises
recovery. A player receipt also needs seek, sync, picture mode and output
observations on the receiving device.

### Lossless writer checks (2026-12-17)

With FFmpeg 9.1, encode 12 seconds of independent seeded integer PCM per
channel at 48 kHz, using the server arguments with a 25 fps AVC picture
and two-second GOPs. Compare the decoded PCM and ffprobe speaker map with
the input. With mpv 0.42.0, dump signed 32-bit PCM on cold starts at 0,
4 and 10 seconds. Use matching output channels and no audio filters.

- Standard 7.1 with `-c:a alac -ac 8` produced 7.1(wide) and changed PCM.
  Specifying standard 7.1 or side 5.1 explicitly failed the encode.
  Explicit back 5.1 preserved map and samples in fragmented MP4.
- FLAC fragmented MP4 signalled back 5.1 as side and wide 7.1 as standard
  even when the input map was explicitly requested. Standard 7.1 and side
  5.1 preserved the map and PCM at all three starts with 24-bit encoding.
- In the count-only muxed fMP4 HLS control, even the tracks with correct
  maps and exact normal starts missed 512 and 3,328 samples on the two
  seeks. This control used FFmpeg's HLS muxer.

Keep the qualification list empty. A future entry covers a specific
writer, codec, speaker map and rate. It still needs player and device
receipts for every route that would receive it.

## 3. Receipt template

One block per (cell, player build, rendition kind):

- Cell, player build and version, device and output route.
- Source excerpt: title, track index, codec, profile, channels, rate.
- Master playlist `CODECS` and `CHANNELS`, and the init segment's sample entry
  as parsed by an independent tool.
- Start, a mid-file seek and the final segment: audible, in sync, picture mode
  unchanged.
- Decoded or passed-through output as the device reports it (receiver input
  format, Atmos or DTS:X indication where applicable).
- Result: pass, or the failure and the cell left refused.
