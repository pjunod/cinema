# Audio carrier qualification matrix

**Status:** open. Qualified so far: encoded FLAC 7.1 and side 5.1 at 48 kHz on the
muxed remux and its rolling copy fallback for AVPlayer on tvOS (receipts
below, effort E-292F8E56AD), for WebKit on macOS, for AVPlayer on iPhone and
iPad, and for Media3 on Android. The Apple apps, the Android app and the web
player in Safari on macOS declare it; no other player receives it.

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
| rolling copy pipe | flac, alac | muxed | lossless copy on rolling HLS (AC-2) | encoded FLAC 7.1 and 5.1(side) at 48 kHz qualified on AVPlayer tvOS 27 as the copy session's fallback (receipt below); copied FLAC, ALAC and other players not run |
| rolling copy pipe | truehd, dts | muxed | copy on rolling HLS for passthrough receivers (AC-2) | not run |
| split audio rendition | eac3 with JOC | audio-only | Atmos to the Hisense U7 and Sonos Arc (AC-7) | not run |
| split audio rendition | flac | audio-only | lossless split (AC-2) | encoded FLAC 7.1 and 5.1(side) at 48 kHz carried only by the native Dolby Vision splice, run in WebKit on macOS 27.3 (receipt below); copied FLAC and other split starts not run |
| split audio rendition | object render, `pcm_s24le` 7.1.4 (`ipcm`) | audio-only | the native Dolby Vision splice | synthetic PCM at 48 kHz run in WebKit on macOS 27.3 (receipt below); a real render, a seek, other players and other split starts not run |
| split audio rendition | dts | audio-only | DTS-HD MA copy on split (AC-2) | not run |
| encoded VOD companion | AAC-LC at 44.1 and 48 kHz, AC-3 and E-AC-3 at 48 kHz | audio-only | brief 3.1, encoded VOD | existing split writer, player receipts pending |
| encoded VOD companion | other codecs | audio-only | brief 3.1, encoded VOD | needs a qualified writer |
| muxed remux | encoded ALAC (lossless rank) | muxed HLS and progressive | TrueHD/DTS-HD MA at a verified speaker layout | standard 7.1 refused, see below |
| muxed remux | encoded FLAC (lossless rank) | muxed HLS and progressive | the same for clients that decode FLAC multichannel | 7.1 and 5.1(side) at 48 kHz qualified on AVPlayer tvOS 27, muxed HLS (receipt below), declared by the tvOS build; also WebKit on macOS 27.3.1 (receipt below), declared by the web player in Safari; Media3 1.10.1 on Android, HLS and progressive, and AVPlayer on iOS 26.5 and 27.2 (receipts below), declared by those apps; other players not run |
| muxed remux | object render, `pcm_s24le` 7.1.4 (`ipcm`) | muxed HLS | TrueHD Atmos heights on a 12+ channel route (plan 3.2, rank 2b) | 48 kHz on AVPlayer tvOS 27, muxed HLS (receipt below), declared by the tvOS build only; other players, 9.1.6 and E-AC-3 JOC sources not run |

**Who meets the open copy cells (2026-12-27).** A session that copies the
picture keeps the muxed remux's audio answer when it falls back to the rolling
copy, and a split start keeps the muxed copy when its own rendition cannot copy
the track. So a player that takes TrueHD, DTS, FLAC or ALAC in fMP4 already gets
the copy there. The open copy cells apply only to sessions that re-encode the
picture, and to progressive TrueHD and DTS. In 1,766 real starts over 30 days,
no Linux start (the one client that names the TrueHD and DTS entries) re-encoded
the picture. Ten starts were progressive with TrueHD or DTS, all on Android,
whose player claims neither entry until a receiver has qualified it.
DTS core extraction waits for the same receipt: only a receiver that takes DTS
but not DTS-HD MA would use it.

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

Each entry in `LOSSLESS_ENCODE_CELLS` covers a specific writer, codec,
speaker map and rate, with player and device receipts for every route that
would receive it.

A lossless encode needs two halves of qualification, and the rank uses it
only when both hold:

- **The server half** is the `LOSSLESS_ENCODE_CELLS` entry: this writer
  produces exact samples and the right speaker map in this packager.
- **The player half** is the client's own sink evidence,
  `lossless_encode_layouts` on its FLAC or ALAC sink: this player build
  played that encode on a device. The server accepts the field only on a
  decoded `flac` or `alac` sink, with names from the rank's own layout list.

A client that decodes FLAC but declares nothing keeps the lossy ladder, so a
cell's receipt never extends to a player it did not cover. Today the Apple
apps (tvOS, iPhone, iPad), the Android app and the web player in Safari 27.3 or
later on macOS declare `5.1(side)` and `7.1` on FLAC (receipts below). Other
browsers and the Linux player declare none. Media pool
protocol 29 carries the field (`media_pool.rs`, with its rollback note).

The cells name the muxed remux, which both the HLS muxed copy and the
progressive `stream.mp4` use. The Apple client sends its claim only with HLS
session requests and decisions, never on `stream.mp4`, and a request
without a claim never reaches the lossless rank. Its declaration therefore
covers exactly the HLS route the receipt ran on. The web player likewise adds
its layouts only to an HLS create, for native HLS and hls.js. A client that declares a
layout and also requests progressive audio with its claim needs its own
progressive receipt first. Android does, and has one.

### Receipt: encoded FLAC on the muxed remux, AVPlayer tvOS (2026-12-17)

Effort E-292F8E56AD. Cells `(MuxedRemux, flac, 7.1, 48000)` and
`(MuxedRemux, flac, 5.1(side), 48000)`.

- **Player and route:** AVPlayer, tvOS 27.3, Apple TV 4K (AppleTV14,1) over HDMI
  into a Sonos Arc. The route reported 32 output channels; the Arc reports Dolby
  Atmos (MAT) for all app audio.
- **Server:** plurxd built from `effort/apple-lossless-audio`, FFmpeg 9.1. The
  session was created with the Apple client's caps v2 document (versioned sink
  claim including `flac` decode, max 8). The decision chose the lossless rank
  on the muxed fMP4 VOD route.
- **Sources (synthetic, 180 s, HEVC 1080p):**
  - A: `pcm_s24le` 7.1 at 48 kHz in MOV; delivered as FLAC 7.1.
  - B: TrueHD `5.1(side)` at 48 kHz in MKV; delivered as FLAC 5.1(side).
- **Sample entry:** `fLaC`/`dfLa` with STREAMINFO 24-bit, 48 kHz, 8 or 6
  channels. Blocks are 4096 samples.
  - The first device run of B failed (AVFoundation -11829/-12848, "Cannot
    Open"). Without `-frame_size`, FFmpeg's FLAC encoder took TrueHD's
    40-sample frames as its block size, and Apple's decoder refuses that.
  - The writer now passes `-frame_size:a 4096` for FLAC
    (`push_audio_delivery_args`).
- **Bit-exactness:** the complete delivered stream decodes to the source's
  decoded PCM sample for sample over all 8,640,000 frames, for both A and B.
  The low byte of the 24-bit samples is carried. Segments 1, 7, 15, 29 and 30,
  each decoded on its own from the init segment, match the source exactly at
  their `tfdt`. Seek starts lose no samples. This is unlike the FFmpeg HLS
  muxer control above.
- **Device:**
  - Both titles played with video (`hvc1` 1920x1080) and audio (`fLaC` at 8
    or 6 channels, 48 kHz) on the HDMI route.
  - Three exact seeks (to 95 s, 30 s and 150 s) completed. Playback resumed
    within 0.2 s, with no stalls and no dropped video frames.
- **Not covered:** a listener check of the speaker order. FLAC and FFmpeg
  share the 7.1 channel order (FL FR FC LFE BL BR SL SR), and the decoded PCM
  is identical. The Arc has no discrete surrounds to confirm placement by ear.
  The split audio rendition, other players, and FLAC above 8
  channels (impossible) remain unqualified.
- **Result:** pass.

### Receipt: encoded FLAC in WebKit on macOS (2026-12-28)

Effort E-7C1CCB6AAD. The web player uses two engines in Safari: native HLS for
HEVC and hls.js for H.264. Both were run.

- **Player and output:** a `WKWebView` on macOS 27.3.1 (26C91), the system
  WebKit that Safari 27.3.1 uses, with the vendored hls.js 1.6.19. The
  output was a Studio Display, which reports 8 channels. Playback was muted.
- **Sources (synthetic, 60 s, 1080p):** HEVC and H.264, each with FLAC 7.1 and
  `5.1(side)`, 24-bit, 48 kHz, 4096-sample blocks, one tone per channel in turn.
  FFmpeg 9.1's HLS muxer wrote the fMP4 segments, with the FLAC arguments the
  server uses.
- **Playback:** HEVC and H.264 on native HLS and H.264 on hls.js, at both
  layouts (six runs). Each played 6 s at normal speed and did three seeks
  (41.3 s, 9.7 s, 50.2 s), done in under 0.1 s. No errors.
- **Channels:** WebKit's `decodeAudioData` and AVFoundation's `AVAssetReader`
  each decoded 6 and 8 channels, with every tone on its own channel. The other
  channels read zero in WebKit.
- **Control:** the same film with 40-sample FLAC blocks fails with a media
  error, so an unreadable soundtrack is not silently skipped on native HLS.
- **Spelling:** WebKit's `MediaSource.isTypeSupported` refuses
  `codecs="flac"` and accepts `codecs="fLaC"`. The player asks for both.
- **Source FLAC on hls.js:** the spelling fix also lets the server copy a FLAC
  source to Safari's hls.js route. 48 kHz mono, 44.1 kHz stereo, and 96 kHz
  stereo and 7.1 played and seeked without errors. At 96 kHz the clock lost
  about half a second at the start, then ran at full speed.
- **Listener check:** in Safari, on a Studio Display XDR that reports eight
  output channels, 12-second MP4 clips of FLAC 7.1 and 5.1(side) were heard
  with sound in every channel pair: front, side and rear for 7.1; front, centre
  and surround for 5.1. LFE was not in the clips, and this was a file, not HLS.
- **Not covered:** HLS in the Safari application, segments from plurxd, the
  rolling copy fallback (it keeps the muxed answer, so Safari can get FLAC
  there too), long play, stereo outputs (they keep the lossy
  answer), iPhone and iPad. An H.264 film with several audio tracks uses split
  audio, which re-encodes to AAC and has no lossless form.
- **Result:** pass for the player half.

### Receipt: encoded FLAC in the native splice's split rendition, WebKit on macOS (2026-12-30)

Effort E-3E6673B4C7. The rolling copy that splices the reconstructed Dolby
Vision picture into one player projects the muxed remux's FLAC packets,
unchanged, into their own rendition (`copyseg::selected_split_audio`).

- **Player:** a `WKWebView` on macOS 27.3, native HLS.
- **Source (synthetic, 30 s, 1080p24):** 10-bit HEVC under `hev1`, with FLAC in
  the server's own arguments: 48 kHz, 4096-sample blocks, 24-bit 7.1 and
  `5.1(side)`, and the 16-bit 7.1 those arguments give a 16-bit source.
- **Result:** playback across a change to a second, different HEVC encode at
  12 s lost at most 1 ms in all three. The longest gap between pictures was
  67-69 ms, against 67 ms for an unchanged stream.
- **Not run:** a real title, a seek, audible output, and AVPlayer on tvOS or iOS.

`carrier.rs` has no cell for this. The splice alone reads the answer resolved
for the muxed remux, so no other split start offers FLAC.

### Receipt: 7.1.4 PCM in the native splice's split rendition, WebKit on macOS (2026-12-31)

Effort E-3E6673B4C7. The same splice, with the object render as its own rendition.

- **Player:** a `WKWebView` on macOS 27.3, native HLS.
- **Source (synthetic, 30 s, 1080p24):** 10-bit HEVC under `hev1`, with 48 kHz
  24-bit 7.1.4 `ipcm` noise from FFmpeg 9.1. Not the server's own render.
- **Result:** three plays across a change to a second, different HEVC encode at
  12 s lost at most 1 ms. The longest gap between pictures was 67 ms, the same as
  an unchanged stream.
- **Not run:** a real Atmos title, segments from plurxd, a seek, audible output,
  and AVPlayer on tvOS or iOS.

### Receipt: encoded FLAC in Media3 on Android (2026-12-28)

Effort E-7C1CCB6AAD. HLS and progressive fragmented MP4.

- **Player:** Media3 1.10.1 in a test app, on an API 37 arm64 emulator. The FLAC
  decoder was Android's own (`c2.android.flac.decoder`, 8 channels).
- **Sources (synthetic, 60 s, HEVC 720p):** `pcm_s24le` 7.1 and TrueHD
  `5.1(side)`, one tone per channel in turn over independent noise. FFmpeg 9.1
  encoded them with the server's FLAC arguments.
- **First run failed.** A fragmented MP4 states no sample size, so the decoder
  kept its 32 KiB input buffer. A 7.1 block was 64 KB and a 5.1 block 48 KB:
  `InsufficientCapacityException`. The app's sound renderer now sizes the buffer
  from the FLAC header (`flacMaxInputSize`).
- **Samples:** with that, all four streams played to the end. Every decoded sample
  equals the source's top 16 bits, on its own channel. Android's decoder gives
  16-bit sound unless asked for float, which the app does not ask for, so the
  low 8 bits do not reach the output. FFmpeg's HLS muxer placed the first block
  before zero and Media3 skipped it; the progressive stream lost nothing.
- **Seeks:** three on HLS at each layout, exact, 0.03 to 0.11 s. A progressive
  seek is a new request, as in the app.
- **Output:** channel masks 7.1 surround and 5.1. The emulator folded both to
  stereo; the recorded output had every 7.1 channel, LFE included, on its side.
- **Not covered:** a physical television or receiver (declined, A-62081754),
  tunnelled playback, a vendor's own FLAC decoder, segments from plurxd, long
  play. The app claims no more channels than the device's decoders report.
- **Result:** pass for the player half.

### Receipt: encoded FLAC on iPhone and iPad (2026-12-28)

Effort E-7C1CCB6AAD. Muxed HLS, the only route the Apple client claims it on.

- **Player:** AVPlayer in the iPhone 17 Pro (iOS 27.2 and 26.5) and iPad Pro
  11-inch (iPadOS 27.2) simulators, with the same media as the Android receipt.
- **Playback:** both layouts reported `fLaC` at 8 and 6 channels, played at normal
  speed and did three exact seeks (41.3, 9.7 and 50.2 s) in 0.06 to 0.09 s, with no
  stalls and no errors.
- **Samples:** `AVAssetReader` returned all 2,880,000 frames equal to the source at
  24 bits, with every channel in place.
- **Not covered:** a physical iPhone or iPad (declined, A-62081754). The simulator
  uses the Mac's decoders. The physical Apple TV receipt above ran the same player
  on the same family of chip. The fold to stereo or to spatial headphones was not
  recorded.
- **Result:** pass for the player half.

### Receipt: encoded FLAC on the rolling copy fallback, AVPlayer tvOS (2026-12-26)

Effort E-292F8E56AD. When the VOD path refuses a copy session, for example
while a new film's HEVC preparation is queued, the session falls back to the
rolling copy pipe. It keeps the audio answer planned for the muxed remux
(`claim.muxed_copy_route()`), so a tvOS session gets FLAC there too. An object
render becomes the FLAC bed. `LOSSLESS_ENCODE_CELLS` has no rolling entry, on
purpose: `AudioRoute::RollingHls` also plans sessions that re-encode video
through another muxer, and this receipt does not cover those.

- **Player and route:** the same Apple TV 4K and HDMI route as above, on
  tvOS 27.2.1 (24K157) as `devicectl` reports it; 32 output channels.
- **Server:** plurxd at main 739a8a1a93, FFmpeg 9.1, the tvOS caps document
  with its `lossless_encode_layouts`. Every session was refused by VOD and
  answered `vod: false`.
- **Sources:** 180 s of rotating tones with 1080p HEVC, as TrueHD 5.1(side) and
  24-bit PCM 7.1.
- **Bit-exact:** the segments served in the first 40 s decode to the source PCM
  exactly, from the start of both films and from a 63 s start (picture origin
  62.563 s, first audio sample 62.573 s). The 7.1 bed of a TrueHD Atmos excerpt
  is exact to its last sample.
- **Device:** TrueHD 5.1 from the start and from 63 s, and PCM 7.1 from the
  start, played with `hvc1` 1920x1080 and `flac` at 6 or 8 channels. Each did
  one exact seek, done in under 0.2 s. No stalls, dropped frames or errors. The
  playlist is held until about 48 s of media exists, so playback began about
  15 s after the request.
- **Not covered:** the Atmos excerpt on the device (compared, not played there);
  long play (each case ran about 14 s, seek included); sessions that re-encode
  video (all three copied HEVC); takeover by another node; retained output;
  ALAC; other players.
- **Result:** pass.

### Receipt: object render 7.1.4 PCM on the muxed remux, AVPlayer tvOS (2026-12-18)

Effort E-292F8E56AD. Cell `(MuxedRemux, pcm_s24le, 7.1.4, 48000)` in
`OBJECT_RENDER_CELLS` (plan 3.2, rank 2b).

- **Player and route:** AVPlayer, tvOS 27.3, Apple TV 4K (AppleTV14,1) over HDMI
  into a Sonos Arc. The route reported 32 output channels. The Apple TV carries
  all app PCM inside Dolby MAT, so the Arc's input reads Dolby Atmos whatever
  plays; that indication is not evidence of objects and is not used here.
- **Server:** plurxd built from `effort/apple-object-render`, FFmpeg 9.1. The
  session used the tvOS caps v2 document with the new `pcm_s24le` sink
  (decode, `decode_max_channels` 16, `max_channels` 16 on this route,
  `object_render_layouts: ["7.1.4"]`). The decision chose the object render on
  the muxed fMP4 VOD route. The session's first create was refused by the VOD
  path while the new file's HEVC preparation was queued; that fallback
  (rolling copy) never carries the render. In this run it sent E-AC-3 5.1;
  since #2639 it sends the FLAC bed (receipt above).
- **Source:** a 28.5 s excerpt of a commercial TrueHD Atmos title (7.1 bed,
  12 decoded channels: one LFE bed and 11 dynamic objects), muxed with
  synthetic HEVC 1080p video. The excerpt is not committed.
- **Sample entry:** `ipcm` with `chnl` (7.1.4) and `pcmC` (24-bit little
  endian), 12 channels at 48 kHz.
- **Render fidelity:** the served PCM, decoded from the delivered segments,
  equals the independent spike render of the same excerpt within one 24-bit
  LSB on every channel, at zero lag (cross-correlation 1.0). Per-channel RMS
  (FL FR FC LFE BL BR SL SR TFL TFR TBL TBR, dBFS): -27.2 -27.7 -21.7 -31.0
  -42.3 -42.9 -33.4 -33.8 -81.1 -78.3 -69.4 -66.6. Heights are quiet because
  the scene's high objects carry little signal, not because of the map. The
  speaker map itself is covered by the panner unit tests (each speaker
  position renders to its own channel at unit gain).
- **Device:**
  - The title played with video (`hvc1` 1920x1080) and audio (LPCM, 12
    channels, 24-bit, 48 kHz as AVFoundation reports the track) on the HDMI
    route, with no stalls and no dropped video frames.
  - Three exact seeks (to 20 s, 6 s and 14 s) completed. Playback resumed
    within 0.2 s.
  - A cold first run started late: the first sample reached 2.6 s after 12 s.
    The master declared the source container rate (4.7 Mb/s) for a variant
    that carries 13.8 Mb/s of PCM alone. The copy master now adds the
    render's rate (`object_render_bandwidth`; 18.5 Mb/s for this title), and
    the rerun with it played from 0 and through the same three seeks with
    the same results.
- **Listener:** the near-field A/B on the same route (DEVICE-PROBE, effort
  scratch) placed a 7.1.4 PCM top-left burst on the Arc's up-firing driver, so
  height channels survive the MAT link. The Arc has two up-firers and no
  discrete surrounds, so only height versus bed is audible.
- **Not covered:** other players, 9.1.6, E-AC-3 JOC sources, the rolling copy
  (it sends the FLAC bed instead, receipt above) and split audio (the render is
  never planned there), a full-length film.
- **Result:** pass.

### Receipt: object render layout 7.1.4 PCM in WebKit on macOS (2026-12-28)

Effort E-7C1CCB6AAD. Same cell as the tvOS receipt above; this one covers the
player's `object_render_layouts` claim for Safari 27.3 and later on macOS, on
native HLS, on an output that reports at least 8 channels
(`browserHeightSinks`).

- **Media:** synthetic, written by FFmpeg: 12-channel 48 kHz 24-bit `ipcm` at
  7.1.4 beside HEVC (HLS, fMP4) or H.264 (MP4). Not the server's own render of a
  title.
- **WebKit engine** (macOS 27.3.1, WKWebView, muted): the HLS form played at
  1.0x with no waits; three seeks took under 0.05 s each, with no errors.
- **Listener:** in Safari on a Studio Display XDR, a 12-second MP4 alternated
  the front pair with the four height channels alone. The heights sounded higher
  than the fronts. On MacBook Pro speakers both were heard.
- **Outputs:** the Studio Displays report 8 channels, which CoreAudio labels
  5.1 plus top-middle left and right. CoreAudio's mix map sends the 7.1.4
  heights to those two, and folds them into the front and rear channels on a
  plain 7.1 output. Safari reports only the count, so both get the render.
- **Not covered:** a real Atmos title, segments from plurxd, HLS in the Safari
  application, a real 7.1 output (mix map only), hls.js, outputs under 8
  channels (they keep the answer they had), iPhone and iPad. A 5.1.2 `ipcm` file
  was silent in Safari on the display; the server never sends that layout.
- **Result:** pass for the layout claim.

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
