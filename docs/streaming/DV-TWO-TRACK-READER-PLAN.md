# Dolby Vision two-track reader and Matroska seeks

The existing FEL helper selects one HEVC stream, discards other streams and
splits each access unit with `dovi_split`. The source probe reads the first
video stream. A source whose Dolby Vision configuration belongs to a separate
enhancement track needs stream association before route selection and a
two-track reader before composition. This plan covers backlog P57 and
E-F50C4EBE88 AC-3.

**Status:** open (2026-12-30). The library's one two-track film starts as
Dolby Vision 8.1 through the API from both a rolling copy and a copy index,
at the beginning and an hour in ([results](#the-film-in-production)).
The display mode on a physical device still needs verification. A film
whose layers are in two tracks scans as Dolby Vision and plays through the
same converting copy and FEL renderer as a single-track Profile 7 film. The
[offline reader](../../tools/dv_processing/diagnostics/two_track_reader/README.md)
stays as the reference the seek design was checked against.

## Source association

Bind the base layer (BL), enhancement layer (EL) and metadata roles to stable
stream identities at source open. Use the dependency signaled by MP4 or the
transport-stream program when available. For Matroska, prefer a validated
demuxer stream group when the runtime exposes one. Matroska's Dolby Vision
block addition mappings carry decoder configuration for a track. On files
without an explicit cross-track association, require one unambiguous BL/EL
candidate and corroborate both roles with bounded access-unit inspection
before admitting the source. Refuse missing or ambiguous associations,
including an unrelated second video stream or competing EL candidates.

Pass the association into the source-reader contract. The reader owns a
single demux cursor and dispatches packets in file order to the two layer
decoders. Keep each track's decode order, source time base and packet identity.
Use signed rational timestamp conversion relative to the common source origin
when comparing track times. A single-track source continues to use its
existing access-unit split.

Real Matroska files often set the base-layer flag in the enhancement track's
record, so that record alone does not separate a split source from a
single-track one. The access units do.

## Seek and preroll

The reader finds the start by reading forward from each candidate seek point
instead of comparing cluster positions. A demuxer seek can drop the other
track's packets even within the cluster it lands in, so a computed position
does not prove which packets will be read.

1. Choose the requested base presentation time. For each selected track,
   resolve the decoder-safe random-access point needed to reach the requested
   picture. Validate cue candidates with packet and codec evidence. If cues
   are missing or sparse, look back within the reader's bounded seek budget.
   A cluster timestamp alone cannot establish a random-access point.
2. Resolve each track's start to its containing cluster and block. Begin
   demuxing at the earlier **file position** of the required clusters, even
   when the EL starts in a cluster before the BL cue. Read forward once and
   start submitting each track at its own resolved block. A seek to the BL
   cue alone can skip the EL's only usable keyframe. Fail the seek explicitly
   if the required earlier cluster cannot be reached or validated.
3. Advance the seek generation, flush both decoders and discard queued
   packets, pictures and metadata from the old generation. Decode preroll
   independently for each layer, honoring leading-picture rules. Suppress
   preroll output until the requested base picture can be paired.
4. Establish correspondence using codec picture order in each track,
   anchored to a verified common presentation timeline. Independent
   random-access points reset picture-order counters independently. Equal
   raw counters, equal timestamps and arrival rank cannot individually prove
   correspondence. Carry each packet's identity through decoder reordering.
   Require a unique, consistent mapping in the bounded decode window and
   preserve the typed refusal when it cannot be proven. Keep exact pairs,
   wrong pairs and base-only pictures separate in qualification.

The cue and block rules are specified in
[RFC 9559](https://www.rfc-editor.org/rfc/rfc9559.html), and the track-local
Dolby Vision records are described in
[Matroska's block addition mappings](https://www.matroska.org/technical/block_additional_mappings.html).

## What the product does today

- **Scan** (`scan/dv_layers.rs`). The source needs exactly one HEVC track whose
  record is Profile 7 with an enhancement layer and no base layer, and exactly
  one other picture of the same or twice the size and the same rate. The base
  must be the first video track, PQ, and on the same time base. Anything else
  keeps the label of its first picture. The choice is stored with the probe as
  `plurx_dv_layers_v1`, and the catalogue walk relabels files scanned earlier.
- **Converting copy** (`fmp4/metadata_track.rs`). FFmpeg copies the picture and,
  as a second video track, the enhancement track cut down to its RPUs. The
  fragment reader puts each RPU into the picture that presents and decodes with
  it, then drops the extra track. A picture without its own RPU, or an RPU
  without a picture, ends the copy. The result converts to Profile 8.1 like any
  other Profile 7 copy.
- **Seeks.** FFmpeg's MP4 demuxer moves the enhancement track to the keyframe
  before the one the picture starts at. The reader drops that lead-in and gives
  every track the times it has without the enhancement track. In other
  containers a seek can land between two enhancement keyframes. The copy keeps
  the packets before the next one (`-copyinkf`), because an RPU needs no
  keyframe, and the reader drops any that come before the picture.
- **FEL rendering** (`--enhancement-track`, `layer_join.h`). The helper reads
  both tracks through one demuxer and joins their access units by time before
  the split it has always used.
- **Other clients** get the base picture as HDR10.

Limits:

- A file with its enhancement track first stays HDR10, because every copy maps
  the first video track.
- Starting part-way into a two-track film uses the ordinary converting copy.
  The immediate FEL start is only offered from the beginning.
- A seek in a transport stream whose layers have keyframes at different times
  can still lose the first picture's RPU, and the copy then ends.
- Transport streams convert, but the helper's FFmpeg has no transport stream
  demuxer, so they get no FEL rendering.
- Permanent disk conversion, generated HDR10+ and the FEL refit read both
  layers from one track, so they leave these files alone.

### The new path on a real film

*13 Hours* (MP4, 3840×2160 base, 1920×1080 enhancement track) was read on
2026-12-21. The library file was not changed.

| Check | Result |
|---|---|
| FEL renderer at four places, against the same pictures joined into one track by `dovi_tool` and `mkvmerge` | 192 of 192 pictures identical. All 192 differ from the base-only render. |
| Converting copy from 25 seek points in a 24-second excerpt, with copied and with encoded audio | Fragments, times and audio equal the same copy without the enhancement track. |
| Measured range copy from the same 25 points | Rows, clocks and durations equal it too, and the measured and served pictures agree in size. |

### The film in production

*13 Hours* on the deployed build `b42c66ad66`, 2026-12-26, played through the API
with the Apple TV capability document. The pictures were checked in the
returned bytes, not on a device. The film had no copy index, so both starts
used the rolling copy.

| Check | Result |
|---|---|
| Start from 0 s | Dolby Vision 8.1 with E-AC-3. All 177 pictures checked carry Dolby Vision metadata. First segment after 35 s. |
| Start from 3600 s | The same. All 215 pictures checked carry it. First segment after 38 s. |
| FEL upgrade during play | Measured, then declined after 183 s of play: mean ΔE ITP 5.53 reconstructed against 3.79 without the enhancement layer, p99 18.74 against 19.34. A second node also holds a refusal. |

The decline is the ordinary quality rule
([FEL-P81-RECONSTRUCTION.md](FEL-P81-RECONSTRUCTION.md)): on the measuring
server's encoder, the reconstruction's mean error is higher than with the
enhancement layer dropped, although its p99 is slightly lower. The film keeps
playing as Profile 8.1.

### Starts from a copy index

On 2026-12-27, build `613514677a` served *13 Hours* as Dolby Vision 8.1
with E-AC-3 using the same Apple TV capabilities. The session response
identified the indexed route (`vod: true`). The earlier decision response
reported `vod_indexed: false` even when the session used an index.

| Requested position | First segment | Pictures with Dolby Vision metadata | Spacing between pictures |
|---|---|---|---|
| 0 s | 2.7 s | 201 of 201 | 41.708–41.709 ms |
| 3600 s | 4.3 s | 311 of 311 | 41.708–41.709 ms |

Route selection varied by server and attempt. A separate start from zero
on the same build used the rolling copy. The indexed samples verify metadata
delivery. The TV's output mode still needs a device check.

## Qualification

- Compare a cold seek with a linear decode oracle on a two-track Matroska
  fixture with the required EL random-access point in an earlier cluster.
  Run the inverse order too. Assert the first requested BL/EL pair and its
  metadata match the oracle, then check the rest of the window and drain.
- Exercise sparse and absent cues, an unreachable earlier cluster,
  duplicate timestamps, independent picture-order resets, leading pictures,
  and an in-flight seek replaced by another. Positive cases require zero
  wrong pairs. Unprovable cases require a typed refusal. Report packets to
  the first correct pair and peak live frames.
- Keep authored seek fixtures separate from real-media evidence. Record
  source association, route, and actual reader or player behavior for
  dual-track MKV/MP4, dual-PID TS, Profile 10 AV1 and SDR/HLG base layers.
  Profile 10 is a separate single-layer AV1 case.

### Stream selection and decoded metadata

On 2026-12-29 the scanner's layer selection and configuration parser read
FFprobe stream documents for the five samples below. They selected video
stream 0 as the base and stream 1 as the enhancement in both the MP4 and
the transport stream. They selected no separate enhancement track for
the single-track Matroska control, the iPhone capture or the AV1 encode.

FFprobe also decoded the first 18 pictures of the AV1 and iPhone samples.
All 18 in each carried Dolby Vision metadata. The parser reported Profile
10 with compatibility ID 6 on AV1 and Profile 8 with compatibility ID 4
on HLG. [Mac AVPlayer results](#mac-avplayer-check) are below. Playback in the
apps on a physical device remains open.

### AV1 Profile 10 fallback

The Profile 10.6 sample below has a PQ base that an HDR10 decoder can use.
On a server with the HEVC strip filter, the Android capability document
admitted an AV1 remux and the planner reported that it removed Dolby Vision.
The copy recipe only installs that filter for HEVC. The first 60 pictures of
a plain AV1 copy all retained Dolby Vision metadata.

Applying `dovi_rpu=strip=1` to the complete AV1 sample with FFmpeg 9.1
left 115 of 379 Dolby Vision metadata units in the bitstream. A temporal
unit can contain several pictures. Counting decoded pictures alone missed
most of the surviving metadata.

Automatic playback now re-encodes the compatible base for clients that
cannot use the source profile. The output grade follows the existing client
and server limits. A client that accepts the original can still copy it.
This check covers the decision and the copy bytes. Native Profile 10 playback
and selective removal of AV1 metadata remain open.

### Mac AVPlayer check

On 2026-12-30 AVPlayer on a Mac read local files and playlists made from the
two samples, with sound and display output off. The count is the pictures
that reached its video output.

| Source | Pictures |
|---|---|
| iPhone Profile 8.4 copy for Apple TV, Dolby Vision kept | 1,299 of 1,299, HLG |
| The same capture, HLG base only | 1,299 of 1,299, HLG |
| Profile 10.6 re-encoded for Apple TV, through the segmenter as HLS | 264 of 264, PQ. A seek to 6 s played to the end in order. |
| Profile 10.6 AV1 in MP4 with its Dolby Vision record | None, error -11821 |
| Profile 10.6 AV1 in MP4 without that record | 264 of 264, PQ |

An earlier MPEG-TS HLS recipe, and the Apple TV pipe output opened directly as
a file, reached the end without a picture.

A remux that loses the Dolby Vision record therefore plays and hides the
failure. The check did not cover the server's session code, an app or a
display's reported mode.

### Initial source probes

FFprobe 9.1 probed all streams and stream groups on the public FATE fixtures
and the first video stream on the iPhone sample.

| Sample | Observed result |
|---|---|
| [FATE dual-track MP4](https://fate-suite.ffmpeg.org/mov/) (`dovi-p7.mp4`) | Two HEVC tracks. Profile 7 configuration is on track ID 2 only, with EL and RPU present and BL absent. |
| [FATE dual-PID TS](https://fate-suite.ffmpeg.org/mpegts/) (`dovi-p7.ts`) | HEVC PIDs `0x1011` and `0x1015`. Profile 7 configuration is on the second PID only. FFprobe groups the two as split Dolby Vision layers. |
| [FATE Profile 7 Matroska](https://fate-suite.ffmpeg.org/mkv/) (`dovi-p7-hvce.mkv`) | Single video track with BL, EL, RPU and an enhancement-layer configuration. Useful as a single-track control. |
| [iPhone 13 Pro capture](https://www.photographyblog.com/reviews/apple_iphone_13_pro_review) (`4K60p.mov`) | HEVC, BT.2020, HLG transfer, Profile 8 configuration with compatibility ID 4 and no EL. Establishes an HLG sample for route verification. |
| [Public AV1 test encode](https://github.com/jellyfin/jellyfin-androidtv/issues/3578) (`awaken-girl.4K.HDR.DV.AV1.Profile10.6.mkv`) | AV1, 3840×2160, PQ and a Profile 10 configuration with RPU and BL present, EL absent and compatibility ID 6. This records the file's signaling. |

The MP4 and TS fixtures establish that inspecting only the first video
stream misses the Dolby Vision configuration in those files. The probes
establish container metadata and stream layout. Real-media evidence for the layouts
probed here remains open, as do separate-track Matroska and SDR-base
source probes.

### The reader on the public samples

Run on 2026-12-21 with FFmpeg 9.1. The two
dual-track fixtures hold ten pictures each and one keyframe per layer, and
both layers decode to the same flat picture. They test structure, not
whether the right pictures were paired.

| Sample | Reader result |
|---|---|
| `dovi-p7.ts`, from the start | Associated through the container's dependency. Seven pairs with equal times, each with one RPU on the EL. Then refused: the last access unit of each layer has no presentation time. |
| `dovi-p7.ts`, seeks just after the start and to 0.2 s | The pairs asked for, from the first keyframe of each layer. |
| `dovi-p7.mp4` | Refused. The file has no `vdep` track reference and FFmpeg forms no group. |
| `dovi-p7-hvce.mkv` | Refused, as it should be: it has one track. |

- The transport stream first failed in two ways, both fixed in the reader. Its
  descriptor sets reserved bits to ones, which FFmpeg reads as metadata
  compression, so the strict decoder dropped every RPU. And a seek to the first
  keyframe landed at byte 2068, past the BL's keyframe at byte 752, because the
  demuxer seeks by decode time.
- Authored transport streams of 90 s with frequent keyframes, and of 35 s with
  keyframes 25 to 29 s apart, were sought at 239 targets. Every result equalled
  the linear decode, in at most 11 attempts. The same targets passed in
  Matroska.
- The shipped helper's FFmpeg is built without transport streams
  (`tools/dv_processing/build-dependencies.sh`). Product use of a dual-PID
  source needs that demuxer, and the helper sets the same strict flags.
- An MP4 with two tracks and no reference is refused by design. Accepting one
  needs another proof of which track is the base.

### Authored Matroska seek probe

Created a four-second Matroska file with two HEVC tracks at four pictures per
second, B pictures disabled and a 240 ms cluster time limit. The first track
has forced keyframes at 0 and 2 s and the second at 0, 1 and 3 s. These are
authored seek controls without Dolby Vision metadata.

| Demux operation with libavformat 63.16.100 | Keyframes seen on readback at the target |
|---|---|
| Read from the beginning | EL at 1 s in cluster 15435, then BL at 2 s in cluster 23463. |
| Seek on BL at 2 s | Starts at BL at 2 s. The next EL keyframe seen is at 3 s. |
| Seek on EL at 1 s, then read both tracks | Starts at EL at 1 s and later reaches BL at 2 s. FFmpeg also reports a keyframe indexing warning. |

Each seek used `avformat_seek_file` with the chosen stream, a lower bound of
`INT64_MIN`, both target and upper bound set to the requested stream tick,
and `AVSEEK_FLAG_BACKWARD`. The probe temporarily discarded the other stream
during the seek and restored it before reading. This demonstrates which
packets the two seek points expose. Decoder-safe preroll and pair parity
still need to be verified through the two-track reader.
