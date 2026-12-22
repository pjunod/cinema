# Dolby Vision two-track reader and Matroska seeks

The existing FEL helper selects one HEVC stream, discards other streams and
splits each access unit with `dovi_split`. The source probe reads the first
video stream. A source whose Dolby Vision configuration belongs to a separate
enhancement track needs stream association before route selection and a
two-track reader before composition. This plan covers backlog P57 and
E-F50C4EBE88 AC-3.

**Status:** open (2026-12-21). The reader exists as an
[offline diagnostic](../../tools/dv_processing/diagnostics/two_track_reader/README.md)
and passes the authored cold-seek comparison below. Nothing in the product
uses it. Next is a count of dual-track titles in the library, which decides
whether scanning and composition should follow. Real media stays open.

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

Read from `scan/probe.rs` at `c71a514517` and from FFprobe on the authored
source. No session was played.

- The scanner and the `0:v:0` maps take the first video stream. When the
  enhancement track comes first, that is the picture they select.
- When the base comes first and has its own configuration record, that record
  says Profile 7 with no RPU and no enhancement layer. The label follows the
  record's presence, so it still reads Dolby Vision.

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
establish container metadata and stream layout. Real-media seek, pairing and
playback evidence remain open, as do separate-track Matroska and SDR-base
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
