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

### Direct play and the source's own sample entry

Direct play is the one carrier whose sample entry the server does not write,
and it was the one carrier with no sample-entry check.
`AudioStream.sample_entry` records an ISO-BMFF track's own label beside the
probed codec, and `AudioStream::sample_entry_contradiction` names the one
measured disagreement: an `ac-3` entry (`dac3`, AC-3 5.1) whose samples each
hold an AC-3 core frame and an E-AC-3 dependent-substream frame, which FFmpeg
identifies as 8-channel E-AC-3. On an Amlogic Google TV box Media3 opened
AC-3 passthrough from the entry and the audio HAL refused the dependent
frames ("Unsupported bitstream id"); AVFoundation and MSE read the same
label. `playback::evaluate` therefore refuses the container for every client
and the title is delivered by copy remux.

The rule is on the file, not on the judged track. A direct play hands over
every track, and the player may start on another than the server judged (its
own language rule, when the policy default differs from the container
default and no `audio=` is sent) or be switched to it mid-play. One
mislabelled track anywhere therefore refuses direct play, whichever track is
selected; the reason says "another audio track is labelled …" when the judged
track is sound. The Jellyfin facade narrows the file to the chosen track
before it asks the decision, so `PlaybackInfo` applies the same whole-file
check itself before answering `SupportsDirectPlay`. A copy delivery carries
only the tracks its packager maps, each under the entry the muxer writes for
its samples, so the rule needs nothing further from the copy routes.

Catalogued rows receive the label from their saved probe by a one-time walk
(`store::audio_sample_entry_backfill_page`). The store lists only ISO-BMFF
rows whose audio document still lacks the label, so a row a fenced write
missed, or one an older node rescanned unlabelled during a rolling deploy, is
found again; the walk is stamped complete only by a pass that meets nothing
it could label, and rows whose saved probe has no usable tag are stepped over
without keeping it alive. The label is left out of the Jellyfin play
fingerprint, so the walk does not end a negotiated play.

No cell above changes. E-AC-3 is already carried by the muxed remux, the
rolling copy pipe and the split rendition, and their writer (FFmpeg's MP4
muxer, with `delay_moov` so the `moov` is written from the packets) emits
`ec-3` with a `dec3` that declares the dependent substream; the same copy
without `delay_moov` fails rather than mislabel. FFmpeg through 9.0, the
shipped Jellyfin 8.1 builds included, records an Lrs/Rrs pair in that `dec3`
as Lsd/Rsd (`chan_loc` 0x10 rather than 0x02; 9.1 writes 0x02). The channel
count is the same and the copied frames keep their own channel map; whether
any receiver reads the box's location instead is part of the owed receipt. The copy pipe's own argv is
proved on a synthetic fixture of this shape in `fmp4/tests.rs`
(`a_copy_of_ac3_labelled_eac3_is_written_under_an_ec3_entry_for_all_eight_channels`)
and the progressive remux end to end in `plurxd-http`. No other
label/essence pair is inferred, and a row with no recorded label keeps its
direct play.

Owed: the device receipt on the Amlogic box for the copy delivery
(passthrough of the relabelled 7.1 stream, seek and sync), recorded here when
it is taken. A peer's shared catalogue does not carry the label
(`SourceAudioTrack` is a closed wire type), so a decision made from a shared
catalogue row has no label to judge and is unchanged.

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

## DTS core extraction lab (2026-12-17)

Rank 4a remains unqualified. Five short DTS-HD clips included stereo, 5.1,
7.1, DTS:X and IMAX DTS:X. Each carried 564 core packets of 512 samples at
48 kHz. All three eight-channel sources carried six-channel cores. With
FFmpeg stream copy and `-bsf:a dca_core`, the extracted bytes matched the
source prefixes but the MP4 sample entry still declared eight channels.
Reading decoded stream properties alone missed the mismatch. Both muxes
produced identical mpv PCM from start and a two-second seek on each clip.
This says nothing about receiver output.

For a short raw DTS-HD excerpt, build the `plurx-core` example
`dts-core-proof`. Use a fresh scratch directory and run

```sh
dts-core-proof --extract source.dts > core.dts &&
ffmpeg -f lavfi -i color=black:s=320x180:r=25:d=6 -i core.dts \
  -map 0:v -map 1:a -c:v libx264 -g 50 -bf 0 -c:a copy -use_editlist 0 \
  -movflags +delay_moov+default_base_moof+frag_keyframe mux.mp4 &&
dts-core-proof source.dts mux.mp4
```

The verifier requires one extension after each big-endian core, stable
stereo or 5.1, a matching `mp4a.A9` entry, continuous timestamps from zero,
exact core bytes and a terminal `mfra` box. The index contents are unchecked. It rejects plain DTS and edit lists.
Raw extraction alone discards container timing. Check the same zero-origin
excerpt with `dts-core-proof --source source.dts packets.json INDEX TIME_BASE`.
Use the original stream index and time base and ffprobe's JSON packet list
with SHA-256 data hashes, flags, side data, PTS, DTS, duration and size.
The check shares the encoded VOD clock tolerance and requires exactly one
matching HD frame per packet.

On the first 564 packets of each original Matroska track the DTS differed
from the ideal 512-sample grid by up to 64 samples for the four surround
tracks and 96 for stereo. The container tick allowed only 48. A playback
action still needs source identity, full-length timing and device receipts.
Never infer a core from a DTS-HD label or signal DTS:X on the core.
