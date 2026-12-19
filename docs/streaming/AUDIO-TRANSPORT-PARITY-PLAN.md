# Audio: pass through when possible, best supported quality otherwise, on every transport

**Status** In progress · Review R-A5127D4B round 2 · Updated 2026-12-17 · Effort E-7C1CCB6AAD

The [original audio design](AUDIO-RESOLVED-INDEPENDENTLY.md) covers M1–M5.
The versioned claim and shared resolver landed in #2321. Split JOC
signalling (#2410), object-aware prepared switches (#2411) and measured
sibling selection (#2419) also landed. The [carrier matrix](AUDIO-CARRIER-QUALIFICATION.md)
tracks outstanding player qualification. #2592 corrected fractional lag scoring.
The first encoded companions and per-path limits landed in #2594 (3.1 and 3.3).
The scanner retries queued measurements between discoveries (#2598).
Cold seeks, writer limits, muxed tails and route recovery landed in #2607.

Section 2 records the original survey at `7d0ccbebd` and `4239cc93f` (#2267).
Device observations there come from sibling E-13ACC64C38.

## 1. Required behaviour (owner, 2026-12-05)

1. Deliver the selected soundtrack untouched whenever the receiving end can
   take it. "Receiving end" is the client's own decoder, or the device its
   current output route feeds (TV renderer, AVR, soundbar).
2. When it cannot, deliver the best quality that receiving end supports.
3. Every transport offers the same audio functionality: direct play,
   progressive remux, muxed HLS, split HLS, rolling HLS and encoded VOD.

## 2. Where main falls short

### 2.1 The copy table is per transport

`route_admits_copy` in `crates/plurx-core/src/playback/audio.rs`:

| Route | Copies |
| --- | --- |
| Progressive, muxed fMP4 copy | aac, ac3, eac3, mp3, flac, alac |
| Muxed fMP4 copy with `MuxedFmp4CopyClaim` | plus TrueHD (decoder or passthrough sink) and DTS (decoder only) |
| Split HLS (`split_soundtrack_should_copy`) | aac, ac3, eac3 after a packet proof; TrueHD through a prepared artifact; E-AC-3 JOC was refused ("copied E-AC-3 JOC requires HLS channel signaling"), copied since slice 6a (3.4) |
| Rolling HLS | aac, ac3, eac3, mp3 |
| Encoded VOD | nothing; always AAC on the film-global lattice |

The same track and the same client therefore get different audio depending on
what the video needed. Other route-specific refusals: Dolby Vision conversion
or native FEL split drops the muxed claim (#2267 narrows this); a non-zero
`audio_offset_ms` forces an encode; a non-default track forces a remux.

### 2.2 The fallback is a fixed ladder

After a refused copy `resolve_audio` encodes E-AC-3 (≤6 ch, 640k), else AC-3,
else AAC. Encodes never exceed 6 channels and never stay lossless. No other
source track is considered, and no core is extracted (`truehd_core` and
`dca_core` appear nowhere in the tree). A client that sends no sink claim
keeps the legacy contract (`resolve_audio`, `audio.rs`): compatible copy and
remux audio is preserved; a six-channel copy-video conversion encodes AAC 5.1
at 320k, other copy-video conversions keep the source channel count at 256k;
only a full video transcode is stereo AAC at 160k.

### 2.3 Nothing models object audio or DTS profiles

`AudioStream` (`plurx-core/src/domain.rs`) has codec, channels, rate, layout,
language, title, default. It has no profile, so DTS, DTS-HD MA and DTS:X are
one codec and Atmos is invisible. `AudioSink` has no object-audio claim. Every
UI derives its Atmos badge from the track title.

### 2.4 Client claims are uneven

| Client | Gap |
| --- | --- |
| Android / Google TV | Detects TrueHD/DTS/JOC on the route but claims sinks only for ac3 and eac3; sends none of the muxed/split TrueHD claims; folds JOC into eac3; codec list mixes decoder and route evidence; no route listener (re-plans only after an AudioTrack error); Media3 1.10.1 fMP4 TrueHD grouping and `mlpa` discovery unqualified |
| Apple iOS / tvOS | Static codec list; ac3/eac3 passthrough claimed from "HDMI and more than two channels"; AVPlayer cannot carry TrueHD or DTS; route change pauses but does not re-report |
| Web | `passthrough:false` by construction; no renegotiation |
| Linux (mpv) | Route claim sent only when the binary is the companion mpv, while `audio-spdif` follows the route on any mpv; server choice fixed at session start |

TrueHD/DTS claims are also spread over three wire fields by route
(`hls_audio_sample_entries` + `hls_audio_sinks`, `hls_truehd_sample_entry`,
`audio_sinks`).

## 3. Proposal

Revised after Astra review R-A5127D4B round 1; the finding each change answers
is given in brackets.

### 3.1 One audio decision per offered soundtrack, then a carrier

Resolve audio from (source track facts, client claim, sync offset). The
result names an **essence**: the source packets, a derived essence (core
extraction, verified companion track, prepared derivative), or an encode
recipe. The video route is not an input to the ranking.

**Granularity and replay [F-1].** The decision is frozen per *offered
soundtrack* and *playback generation*, not once per session. Split VOD
already seals a vector of (source index, rendition ID, init ID, production
mode) in `vod_copy_layout.rs`; each alternate is resolved before the master
that names it is published, and a language switch or a replayed URI consumes
that sealed binding. A session-global "selected track" is never consulted
when serving an issued rendition, so an old URI can never regenerate
different bytes. Video stays shared across languages.

**Carrier selection under constraints [F-2].** The chosen transport is then
asked whether it can carry the essence, as a property of (container, sample
entry, player build), not of a route enum. Every fMP4 packager uses one
carrier table and one sample-entry writer (`mp4a`, `ac-3`, `ec-3` with the
JOC extension and HLS `CHANNELS` signalling, `mlpa`, DTS entries, `fLaC`,
`Opus`, `alac`). Picture and request constraints come first: subtitle burn,
the native FEL path, an explicit muxed retry, a live window and direct play
(original bytes) each restrict the packagings available. The planner picks
the highest-ranked feasible (essence, carrier) pair inside those
constraints; it never changes a picture decision to admit audio. When no
feasible pair preserves the ranked essence it falls back down the ranking
(3.2) and records the excluding constraint as the reason.

*Built (slice 3a):* `playback/carrier.rs` holds the table, keyed by packager
(muxed remux, which also writes the muxed VOD copy; the rolling copy pipe;
the split audio rendition; the encoded VOD lattice) and source codec. Each
cell is carried, carried only with a named sample-entry claim (`mlpa`,
`mp4a.A9`), or refused. The four codec lists that lived at call sites
(`route_admits_copy`, the muxed TrueHD/DTS claim, the split copy predicate
and the split TrueHD predicate) now read it, with exactly their previous
answers. `carrier::refusal_reason` names the excluding packager.
The resolver includes it in `AudioDelivery.reason` when the current sink
could reproduce the source but this route cannot carry it. The sample-entry writers are not yet unified.

**Carrier qualification [F-2].** A carrier-table cell is advertised only
after it is qualified on a versioned player build, separately for muxed and
for audio-only renditions: AVPlayer (iOS/tvOS), Media3 1.10.1, hls.js on
each browser's MSE, and mpv/libavformat. Parser support is not
qualification; the receipt is decoded or passed-through output with correct
grouping, master signalling, seeks and picture mode, checked on actual
packets. Unqualified cells stay refused and fall back.

**Encoded VOD [F-3, F-12].** Keep the canonical producer, `EncodedSplitV1`
sealing and muxed AAC fallback. Use that producer only when it emits the
selected audio essence with the required packet timing. Every other selection
needs a versioned companion rendition, including untouched AAC. For example,
a 44.1 kHz AAC-LC copy cannot inherit the canonical 48 kHz encoder's
1024-sample cuts or preroll.

Map the companion's verified packet or derivative index onto the video
presentation clock. Preserve its own priming, packet boundaries and end trim.
Key init and segments independently by source generation, selected track,
rendition version, recipe and index identity. A legacy cache hit may serve
only the canonical fallback. Until a companion is available, report the
actual fallback and its reason.

The first implementation keeps the paired AAC output available. A
split-capable transcode can select an independently indexed source copy
of AAC-LC (44.1 or 48 kHz), AC-3 or E-AC-3 (48 kHz). The source census
requires contiguous whole packets from the held origin. It rejects unproved
priming, trim and edits. The audio recipe hashes each packet and size,
the native clock, cuts and encoded video grid. The versioned layout seals
the child and init alongside the projected video. Reopening an issued
companion requires the same identities. A fresh request without proof
retains the canonical fallback. Derivatives and other carriers remain open.

**Long-form sources.** A timed-out two-second packet probe on a 46-minute
Matroska episode returned 2,468 of roughly 87,400 expected E-AC-3 packets.
A partial census cannot justify sending a source copy. When the bounded
probe has not finished at an advisory share of the startup deadline, or
overflows, a Unix cache node requests a local packet proof. Only a verified
proof replaces the bounded probe; a queued or failed job never does. The
foreground keeps its existing startup deadline and fallback. A whole-file
read that exceeds the worker's wall limit fails for a day, not an hour. The
idle soundtrack worker shares one admission slot with TrueHD preparation.
It reads the held source under the background job budget and applies
the same whole-packet, edit, payload and clock checks. A compact record
stores each packet's hash and size under a 32 MiB per-track bound. The
normal 64 MiB per-title proof allowance still applies.

A later start checks the completed job, source object, stream ordinal and
index, codec, layout width, clock, origin, engine and digest. A different
source or damaged cache cannot supply proof. The encoder still verifies
the child and init before publication. An issued layout remains exact.
This does not qualify a new codec, an edited track or a new player.

Protocol 26 lets a versioned client take a proven same-program copy on
this independent child when the selected track would require a lossy
encode. Check the indexed writer's codec, channel and sample rate limits
before ranking these copies. A decoder that takes E-AC-3 at 44.1 kHz can
still use a proven 48 kHz sibling if the writer cannot copy the first
track. A changed winner invalidates the sealed selection on replay. The paired fallback keeps the selection. The master names the
actual track, and the delivery records its index. A fresh request without
proof falls back. Recovery refuses a sealed substitution when current
evidence no longer selects that track.

Protocol 27 ranks a proven JOC track ahead of a plain companion or
lossless bed for TrueHD Atmos when the renderer claims objects and the
carrier admits the exact copy. A source copy still wins. The worker
protocol keeps the ranking consistent across placement and recovery.

**Cold recovery.** The video producer hashes every byte of its subtitle
input. FFmpeg used to assign fresh Matroska identifiers after eviction.
Make source extraction, stored PGS derivation and styled text capture
deterministic. Use the v3 burn cache while keeping the existing digest
check. Distinct inputs or engines can still require a fresh decision.

The prepared TrueHD copy path binds its proof to the indexed video
artifact and the full plan. New timelines also bind the timescale, entry
indices, starts and durations. An encoded rendition needs its own proof
of presentation origin, composition offsets, cuts and init before it
can carry that track. Equal segment counts cannot establish alignment.

**Muxed copy end of stream.** The 12 s AVC fixture exposed an audio
difference at 48 kHz. The encoded companion kept all 564 AAC packets.
Indexed muxed HLS kept the first 563 and dropped the last 298 bytes at
12.011 s. Its segmenter split off a tail too short to get a playlist entry.

Protocol 28 keeps up to 50 ms of extra audio in the last video entry
when the plan names no audio tail and the policy ceiling and advertised
target permit it. This applies only after complete indexed output.
Separate planned tails, encoded grids and strict rolling bounds retain
their existing cuts. A new muxed rendition key isolates earlier outputs.

**Prepared switches.** Compare the proposed source clock and profile
as well as codec, channels and object signalling with the incumbent.
An unknown AAC profile cannot establish an LC transition. The paired
encoder stays in the recipe. Reserve the proposed copy in the unpublished
response and allow the paired answer only when it also matches. The worker
checks the actual delivery under the attachment owner fence. The store
seals the chosen response and layout together, dropping the alternative.
When neither answer fits, reopen. These checks do not cover every
codec-specific initialization field.

**Independent E-AC-3 encoding experiment.** At 48 kHz, six channels
and 640 kb/s, FFmpeg 9.1 delayed synthetic impulses by 256 samples.
Adding 1,280 silent samples makes the first packet preroll. Dropping it
lost an impulse at sample zero. Decoding it and discarding its 1,536
output samples preserved the impulse. A cold seek 32 samples before an
impulse reduced its amplitude from 22,022 to 11 in signed 16-bit PCM.
One preceding packet restored it. Four lengths required 0, 223, 1 and
1,280 samples of end trim. A derivative needs its own timing identity,
preroll and end trim proven on each player. Keep the paired fallback
until those checks pass.

With mpv 0.42.0 and libavformat 63.16.100, a synthetic audio-only HLS
playlist started 1,536 samples late. Its boundary seek reproduced the
impulse loss. A master with 25 fps AVC preserved that impulse. At 6.048 s
it started audio at the 6.040 s video frame. On-frame seeks lined up.
The master still emitted the extra 223, 1 and 1,280 samples at the end,
even with exact playlist and edit durations and a shorter final sample
in the fragment run. These are decoded PCM measurements. Physical receiver
tests remain open.

**Edited AAC experiment (2026-12-17).** Synthetic 44.1 and 48 kHz
files primed by 1,024 samples (FFmpeg) or 2,112 (AudioToolbox) kept every
packet hash across default fMP4 HLS stream copy. The first PTS became
zero and the first impulse arrived late by the entire priming count.
Preserving timestamps and the edit restored all four normal starts on
mpv. A two-second seek on the 48 kHz AudioToolbox master was still
1,921 samples late. Disabling clock rebasing fixed that seek but lost an
impulse 31 samples after the seek on 44.1 kHz FFmpeg audio. Explicit
preroll restored it with one sample of residual offset. In the E-AC-3
experiment an explicit player end adjusted by the edit still cut off the
last one or two samples. Keep the paired fallback for unproven edits.

Force video encoding with subtitle burn and compare a copied 44.1 kHz AAC
track against split copy. Check packet hashes and first and last presentation
times across overlapping windows, cold and warm seeks, producer restart and
remote replay. Repeat with 48 kHz source AAC whose priming differs from the
encoder's. Seed a legacy cache and verify both the copy and canonical fallback.

**Sync offset [F-4].** A non-zero `audio_offset_ms` stays an encode on the
existing filter path (`transcode/mod.rs`: silence for positive, trim and
rebase for negative) unless a carrier is shown to reproduce exact
presentation. Copy with an offset is admitted per carrier only with a
receipt for start, a mid-file seek and the final segment, including preroll
and duration, and only for shifts that move whole frames or are positive
(an edit list or an initial gap the player is shown not to normalise away).
A negative sub-frame trim always encodes.

Muxed and split deliver the same essence where both are qualified for it.
`MuxedFmp4CopyClaim` and `hls_truehd_sample_entry` collapse into the general
sink claim plus per-carrier sample-entry claims (under the versioning in
3.3). Parity is testable: one table-driven test asserts the same
`delivered_audio` for the same (track, claim, constraints) across every
route where the constraints admit the same carriers, and the recorded reason
where they do not.

### 3.2 Quality-ranked fallback [F-5, F-6]

Candidates are compared for the *selected program* and the *current
renderer*. Ranking, first admitted wins:

1. The source essence (copy).
2. **Object-preserving** forms when the renderer renders objects: a
   verified-equivalent JOC companion track, or a prepared JOC derivative
   (3.4). Objects outrank channel count, so TrueHD Atmos on a JOC-capable
   route takes an equivalent JOC track before FLAC 7.1.
   2b. **Object render (built, protocol 30).** Below every object-preserving
   form and above the lossless bed: the server decodes TrueHD Atmos with the
   `truehd`/`oamd` crates (`plurx-object-render`), places its objects on a
   7.1.4 layout and sends 12-channel 24-bit integer PCM (`ipcm`) in the
   muxed fMP4. It is a channel render, not object carriage
   (`carries_objects` stays false), and every surface names it
   "7.1.4 PCM (object render)", never Dolby Atmos. It is admitted only for
   a 48 kHz TrueHD Atmos source, a `pcm_s24le` sink that decodes 12
   channels on a route of at least 12 and declares
   `object_render_layouts: ["7.1.4"]` (the tvOS build, from its device
   receipt), and the `OBJECT_RENDER_CELLS` carrier cell. The render is live
   only: about forty times realtime on one core, fed to the producer on
   fd 9 by a second demux of the source; a stored output withholds the
   declaration (`AudioClaim::profile_without_object_render`) and keeps the FLAC bed,
   because a 12-channel film is about 12 GB. Any decode or render error
   ends the producer, never a silent bed. The upstream decoder is
   experimental; its versions are pinned exactly and an upgrade repeats the
   render golden check.
3. Lossless re-encode keeping the layout (FLAC, or PCM where the carrier
   allows), for a client that decodes it at that channel count, with the
   encoder qualified for that target layout. The channel count is the
   client's decode ceiling (below), not its output's.
   The 24-bit FLAC and ALAC writers require a measured source map,
   known channel count and source precision bounded by the codec.
   The snapshot carries the map through to FFmpeg. The qualification
   list remains empty after the speaker map and cold seek checks in
   the [carrier matrix](AUDIO-CARRIER-QUALIFICATION.md).
4. A core extracted without re-encoding where the bitstream really embeds
   one: `dca_core` for DTS-HD MA/DTS:X carrying a compatible DTS core.
   TrueHD has no embedded AC-3 core (`truehd_core` only strips Atmos
   extensions and still emits TrueHD), so the Blu-ray **AC-3 companion** is
   modelled as its own candidate: an independently identified AC-3 track or
   packet stream with matching program and timing.
5. A sibling track, only when established as the *same program*: same
   language and role (not commentary or description), confirmed sync, and
   equivalence recorded from stream facts. An ordinary same-language
   alternate is a different program until then and is not a fallback.
6. Lossy encode at the source layout up to the sink's channel ceiling
   (E-AC-3 7.1, then 5.1), with the encoder qualified for that layout.
7. Today's ladder.

**Decode ceiling.** A sink's `max_channels` is what the output route
reproduces, and what a receiver takes when the bitstream is passed through.
A client that decodes a codec itself folds the decoded layout to its output,
so its output's channel count does not bound what it can be sent. Its
evidence states `decode_max_channels`, the most channels its decoder takes
for that codec, and every rank above judges a decoding client by it: the
split TrueHD rendition, the lossless rank, the E-AC-3 and AC-3 layouts and
the AAC tail. A stated ceiling also bounds a copy. A versioned claim that
does not state it keeps `max_channels` for an encode, no ceiling for a copy
and no decoded split TrueHD rendition, so a client's answers change only
when it sends the field. A qualified split TrueHD decoder takes the
untouched source even if the receiver supports another codec. When copy is
unavailable, the fallback ranks prefer a codec the route plays at the
layout (such as AC-3 5.1 to a receiver beside a stereo PCM output) over one
the client would decode and fold. The Linux player sends 8; web, Apple and
Android do not send it yet. A client that
sends it no longer matches the stereo AAC artifacts the producers plan
under the canonical claim for multichannel sources, so those sessions
encode live.

**Absent claims [F-7].** Clients that send no claim keep the legacy contract
exactly (copy/remux preserved, AAC 5.1 320k on six-channel copy-video
conversion, stereo AAC 160k on full transcode), including the legacy untyped
key and old snapshot replay. The ranking applies only to callers that opt in
with the versioned claim in 3.3.

**Built (slice 4, decided 2026-12-06, ask A-D798AAB1).** A delivery may
name the stream whose bytes it carries (`AudioDelivery.source_index`, absent
for the selected stream; protocol 22). `resolve_program_audio` takes a
companion only on deterministic proof, a shared container stream id (an HDMV
TrueHD stream and its interleaved AC-3), and only to replace a lossy encode
for a versioned claim. Dispositions (`commentary`, `descriptions`) only
exclude. The intent keeps the selected index; byte identity includes the
source. Not yet: rank 2 and rank 5 candidates wait for a recorded
equivalence fact (measured content correlation with a confirmed lag), since
language, role and duration do not prove the same program. Rank 4a has an
[offline DTS core verifier](AUDIO-CARRIER-QUALIFICATION.md#dts-core-extraction-lab-2026-12-17).
The five original excerpts exceeded the clock tolerance. The full-file
fact and playback action remain open. The original split rendition seals
the selected index. The independent
encoded child can now carry a proven sibling (§3.1). Rank 6 is today's ladder: FFmpeg's
AC-3/E-AC-3 encoders stop at 5.1.

**Built (slice 6b part 1, the equivalence fact as an input; decisions
A-3BB547CF, revised by A-A30056E5).** Ranks 2 and 5 now have their proof:
a measured equivalence, recorded per file as a probe-document graft
(`plurx_audio_equivalence_v1`, `scan::audio_equivalence`). Storing it as a
graft rather than a table gives the right invalidation for free. The
record names both tracks by index, codec, channels and profile, and track
indices only mean something against the probe revision they were measured
on, so a probe republish drops the record.
- **Measurement.** The centre channels of both tracks are decoded at 8 kHz
  over 12 windows of 30 s, spread over 3 to 97% of the title. A coarse lag
  comes from log-energy envelopes (±2 s, 10 ms hops), then a fine lag from
  waveform correlation with parabolic interpolation.
- **Verdicts.**
  - Agreement is judged on 2 s blocks at the window's lag; a window reports
    its worst block.
  - A window where either track decoded short, where one side has signal
    and the other is silent, or with a non-finite value counts against
    equivalence. Only a window silent on both sides is no evidence.
  - *Equivalent* needs at least 8 windows with signal, every block with
    NCC ≥ 0.85 and a gain-matched residual ≤ −12 dB, and every lag within
    1 ms of the median.
  - Too few windows with signal is *inconclusive*, which is terminal for
    the algorithm revision.
  - Anything else is *different*.
- **Candidates.** Same stated language, different codecs, neither
  commentary nor description (by disposition or by title), a provable front
  centre, and at least one carrying object audio.
- **Consumption.**
  - Every file read projects the graft into `MediaFile::audio_equivalence`,
    keeping only *equivalent* pairs whose identities still match the
    probe and whose lag is at most 10 ms.
  - A sync offset forces an encode, so the lag is tolerated, not applied.
  - Every `resolve_program_audio` call site therefore passes the same proof
    from the file it already holds, and a decision and its later re-proof
    cannot disagree.
  - `same_program_companions` accepts a measured sibling alongside a shared
    stream id; dispositions still exclude.
- **Production.** A background job, `audio_equivalence_scan`, measures and
  grafts. It is modelled on the Dolby Vision levels pass and shares its
  maintenance lane, admission and preemption. The first free turn tries
  DV levels first. After either pass starts, the other gets the next
  first attempt. A blocked or failed attempt lets the other pass try in
  the same tick. Title scans and F+ fits still preempt both. A turn
  grants no additional worker or admission, and cannot guarantee a
  completion while higher-priority work keeps arriving.
  - One durable job per source generation, keyed by file, size, mtime and
    algorithm revision.
  - Candidates are paged by one SQL predicate (`needs_measure_sql`), which
    also gates enqueue demand and the publication graft.
  - Discovery alternates with opportunities to retry queued measurements.
    A blocked file can get another turn before discovery reaches the end
    of the library. A retry checks the algorithm, source generation and
    outstanding demand before using the ordinary admission and claim path.
    Each turn inspects at most four queue entries, stopping at the first
    current source. An obsolete key advances the cursor without claiming
    or cancelling its job. The next eligible job keeps its place.
  - The graft and the job's completion commit atomically under the claim.
  - Each pair and window is one admitted, source-fenced FFmpeg run; a pair
    the decoder refuses is recorded inconclusive. An accurate input
    seek and `first_pts=0` keep the tracks on the container's timeline.
  - Every source the pass reads gets a record, so none is selected again
    under the same algorithm: a source with no candidate pair is recorded
    with no pairs, and a title too short for the windows as inconclusive.
  - A source that keeps failing is recorded as unreadable.
- **Library evidence.** With the same thresholds, standalone algorithm 2
  measurements matched Wicked and Bring Her Back. The Wild Robot exceeded
  the lag limit. Published records and listening checks are still pending.
  The split rendition and encoded VOD still seal the selected index.

### 3.3 Object audio and profiles as facts

- **Probe:** `AudioStream.profile` stores ffprobe's bounded, opaque audio
  profile spelling (for example `Dolby TrueHD + Dolby Atmos`,
  `Dolby Digital Plus + Dolby Atmos`, `DTS-HD MA + DTS:X`). Object audio is
  derived from (codec, profile) by `AudioStream::object_audio()` rather than
  stored, so the classification can improve without a rescan; an absent
  profile is unknown, never "no objects", and titles are never read. The
  E-AC-3 JOC complexity index and DTS core presence are not in ffprobe's
  output and come from the packet parse in the carrier slice.
- **Claim (versioned) [F-7]:** `DeviceCaps.audio_sink_version = 2` opts a
  client in. Every `audio_sinks` entry then carries `evidence` (`decode`,
  `offload`, `passthrough`, `objects`), all or nothing; the legacy
  `passthrough` flag must agree with it so older readers reach the same
  answer. Without the version, documents keep their current fields, meaning
  and serialized bytes. The muxed-HLS `hls_audio_sinks` claim keeps its own
  shape until the claim fields collapse.
- **Profile and path limits [F-13], required before merging the claim fields.**
  Version the detailed claim separately from v2. For each codec and profile,
  report independent tuples of path (local decode, hardware offload or
  receiver passthrough), accepted layouts, sample rates and object support.
  Match the complete source against one tuple on the current route. Never
  combine a decoder's layout with a receiver's rate. A sample entry proves
  carriage only. Unknown profiles and missing evidence grant no new copy
  capability. Keep existing v2 and unversioned readers compatible, with no
  inference of HD passthrough from generic DTS. Include the canonical tuples
  in the route comparison and replace them on route change.
  Test DTS core and DTS-HD MA at identical 5.1 and 48 kHz. Only a receiver
  claiming MA may take the full MA bitstream. A core-only receiver needs
  verified core extraction or the next ranked fallback. Independently test
  a local MA decoder at 7.1 and 96 kHz with a stereo output, a 48 kHz-only
  offload path and a 5.1 receiver. Remove each path in turn and verify the
  reason, delivered format and route reopen. Repeat with unknown profile.
- **First implementation (F-13).** A v2 sink can carry optional
  `limits` with `version` 1. Each row in `paths` binds one `profile`,
  `path`, `layout`, `sample_rate_hz` and `objects` flag. The row must fit
  the corresponding evidence. The claim preserves distinct 5.1 side and
  rear layouts. Android checks the single active HDMI output and Media3
  together. DTS-HD alone cannot authorize MA. Missing device evidence
  stays unclaimed. A detailed AAC claim must include 48 kHz mono and
  stereo for the canonical fallback. Apple and mpv distinguish the
  six-channel AC-3 and stereo MP3 decoder ceilings from route capacity.
  The browser caps these formats on the route. MIME support alone does
  not establish a decoder tuple. Detailed claims remain incomplete. A versioned sink’s decode and offload evidence takes
  precedence over legacy codec names. Android refreshes those names with
  each route and keeps receiver-only Dolby support in sink evidence.
- **Decision and identity [F-8]:** `AudioDelivery` records essence
  provenance and whether objects survive. Byte identity includes everything
  that changes bytes. Decoder compatibility for prepared handoffs is
  versioned separately from byte identity: `presentation_identity` grows
  from (codec, channels) to the actual init/configuration plus the
  advertised profile and object contract (for E-AC-3: JOC or not, and the
  master `CHANNELS` value). `preparation.rs` admits a successor across a
  splice only when that matches; otherwise the master is reissued. Rendering
  evidence (what the TV did) stays out of byte keys.
- **Built (F-8, object contract).** Whether a delivery carries objects is
  derived, not stored, like `object_audio()`: `AudioDelivery::carries_objects`
  reads the delivered stream's probe facts (a copy keeps its stream's
  objects, an encode has none, an unknown profile counts as none). The
  prepared-successor check compares `presentation_identity_in` (codec,
  channels, objects), so an Atmos copy no longer splices to a plain encode
  with the same codec and bed. No wire or byte-identity change: the source
  and action already determine the bytes.
- **Diagnostics:** `delivered_audio` and each client's info panel show the
  delivered essence, the reason, and the device output; badges come from the
  probe.

### 3.4 Atmos for receivers without TrueHD [F-9]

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

### 3.5 Clients and route changes [F-10]

Each client reports the three kinds of evidence for its current route in the
versioned claim. Android adds TrueHD/DTS/JOC claims and qualifies Media3 fMP4
TrueHD; Linux sends its route claim on any mpv; Apple replaces the HDMI
heuristic with the best evidence AVFoundation offers; web reports decode
evidence for the selected native or MSE path.

On Android 13 and later, playback info follows the active media output
even when paused or switching between two connected devices. The channel
count next to the route is its capacity. An unchanged claim keeps the
current session. Older devices cannot establish the selected route from
inventory. A separate AudioTrack reading follows the installed Media3
player through promotion and rollback. It reports encoding, sample rate,
offload and PCM channel count. A compressed channel mask describes the
carrier. The receiver can still process the signal further.

Client progress through protocol 27

- Stock and scoped mpv use the current PipeWire route. A changed claim
  replaces a server session after the route settles. A direct file keeps
  playing and refreshes its next decision. Generic DTS-HD grants no MA
  passthrough claim. A route reversal during replacement discards the
  pending session and restores the incumbent if necessary.
- Web probes native playback for direct decisions and the chosen MP4
  engine for HLS. A retry retains its claim until the request settles.
  Attachment rechecks the route in case the output changed during create.
  Playback Info labels the default destination's reported maximum as
  capacity. A failed probe leaves it unknown. Only negotiation defaults
  to stereo. The next device change clears either cached answer.
- Apple keeps route capacity in negotiation and shows the active session
  channels and rate in both playback panels. A spatial-enabled route
  alone cannot establish Atmos output. A direct item compares its installed
  claim with the settled route. A new decision can keep that item or prepare
  an unbound HLS session. The client releases a stale response and restores
  the incumbent decision before replaying any queued seek. Simulator tests
  cover both outcomes. Receiver output still needs physical verification.
- Android keeps receiver-only Dolby formats out of decoder names. Direct
  and progressive attachments own a local revision. On a changed claim
  they request a fresh decision with the current selection. An unchanged
  direct file stays attached. A replacement plays muted until the selected
  track and timeline are ready. A first HLS create has no predecessor ID.
  The player discards stale decisions and releases refused candidates.
  Device overlap, audio focus and output still need physical verification.

Route changes replace the running generation:

- The client canonicalises and deduplicates its evidence and coalesces
  churn (HDMI and Bluetooth notifications arrive in bursts) before
  reporting.
- Each report carries a monotonic route generation; the server fences on it,
  so a delayed preparation for an older claim can never be installed after
  a newer one.
- The successor keeps position and selected track; the incumbent retires
  only after the successor has started.
- The first real carrier slice ships with one client doing this plus its
  diagnostics. Tests: disconnect, flapping, and replay of a stale successor.

*Mechanism (decided 2026-12-06, ask A-583464C3, Fable consulted):* a route
change is a typed reopen, `reopen_reason = "route"`, whose `caps` carry the
new claim, on the same make-before-break path as other typed reopens. It is
not a failure cause. The generation is client-local: the client coalesces,
keeps at most one route reopen in flight, and after it settles (or loses with
a 409) compares its current canonical claim with the installed session's and
reopens again if they differ. The server fence is the predecessor CAS that
every activation and every prepared commit already performs, which is
stronger than a counter. Every activation also cancels the playback's staged
preparations, so a quality successor staged against the old claim cannot
install. Direct play and progressive remux have no playback pointer; there
the client loop is the only ordering. Apple reports decode and objects, never
passthrough (tvOS decodes E-AC-3 JOC itself), so on Apple TV "verified JOC"
means JOC delivered untouched to AVPlayer with the route reporting Atmos.

*Web:* every browser sink carries `evidence {decode: true, offload: false,
passthrough: false, objects: false}` under `audio_sink_version = 2`, at the
`AudioContext` destination's channel count (unknown is stereo, clamped to
2–8). `navigator.mediaDevices` `devicechange` is coalesced for one quiet
second; when the canonical claim (`PlaybackPolicy.audioSinkClaimKey`)
differs from the running session's caps snapshot, a transcode or copy-video
HLS session is replaced through the ordinary media-change path with
`previous_session_id` and `reopen_reason = "route"`, keeping position and
tracks, one at a time, re-compared after each settles, and a refused
(session, claim) is not retried. An open still waiting for its session asks
its decision again. Local direct play and progressive remux use
a same-file decision with native decode evidence and no previous session ID.
The old element supplies the current position until attachment. An unresolved
seek defers the change. A refusal restores ownership only for the same
element, source and open generation. Shared direct and Live TV are outside
this replacement path. Browser output still needs a physical route test.

### 3.6 Relation to #2267 [F-11]

For a preserved Dolby Vision copy with no conversion, a generic split
preference on a multi-track title can coexist with a qualified muxed audio
claim. The catalogue and session creation use the same selected track and
carrier checks. A positive claim retires the split preference before recipe
selection. Unqualified audio keeps its normal fallback.

The native copy writer has a separate hard limit on one published segment.
Before adding a GOP, account for the merged sample table, track boxes and
payload. Cut before a GOP that would exceed the slot even below the preferred
duration. Keep the pending-input budget and publication guard independent.

#2267 admits the muxed TrueHD claim during Dolby Vision conversion when
native FEL is ruled out. At `4239cc93f` the planner (`could_use_native_fel`)
treats an absent or invalid transport as possibly native, while the worker
additionally requires automatic mode, an effective native transport, `hev1`
and `(split_audio || !plays_split_av())`, so an explicit `split_audio=false`
suppresses split only for split-capable clients. The fix is one normalised
native-FEL eligibility predicate shared by planning, the worker and intent
identity, computed *before* the audio carrier is chosen. Tests: automatic
and manual; `split_audio` omitted, false and true; tokenless `hev1`; and the
effective transport. Picture eligibility stays a constraint under 3.1; the
new audio policy does not remove it.

## 4. Proposed order

1. This design, reviewed and ratified.
2. Probe facts and the versioned claim (3.3), additive on the wire.
3. Single per-soundtrack decision, shared carrier table and carrier
   qualification matrix (3.1) with the parity test, one packager at a time;
   the first carrier slice ships with one client's route-change handling and
   diagnostics (3.5).
4. Ranked fallback (3.2), including the AC-3 companion and `dca_core`.
5. Encoded-VOD companion rendition (3.1) and remaining clients.
6. JOC acceptance (3.4), independent of 2–5.

## 5. Open questions

Round 1 answered the original seven; their answers are folded into section 3.
Still open, to be settled by measurement rather than review:

1. The carrier qualification matrix (3.1): which (sample entry, muxed or
   audio-only, player build) cells pass.
2. Whether any carrier reproduces exact presentation for a copied offset
   (3.1, sync offset), or offsets stay encode-only.
3. Whether a JOC source or encoder chain passes the 3.4 receipt on both
   setups.
