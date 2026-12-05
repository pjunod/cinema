# Audio: pass through when possible, best supported quality otherwise, on every transport

**Status** Proposal for review · **Date** 2026-12-05 · **Effort** E-7C1CCB6AAD
(umbrella; slice E-13ACC64C38 owns draft PR #2267) · **Author** Claude (Fable)

This is a plan, not an implementation. It extends
[AUDIO-RESOLVED-INDEPENDENTLY.md](AUDIO-RESOLVED-INDEPENDENTLY.md), which
stays the design of record for what already landed (M1–M5). Nothing here has
been built or tested. The survey behind section 2 was read from main at
`7d0ccbebd` and from `4239cc93f` (#2267); device behaviour is quoted from the
E-13ACC64C38 evidence, not re-measured.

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
| Split HLS (`split_soundtrack_should_copy`) | aac, ac3, eac3 after a packet proof; TrueHD through a prepared artifact; E-AC-3 JOC refused (`transcode/vod.rs`, "copied E-AC-3 JOC requires HLS channel signaling") |
| Rolling HLS | aac, ac3, eac3, mp3 |
| Encoded VOD | nothing; always AAC on the film-global lattice |

The same track and the same client therefore get different audio depending on
what the video needed. Other route-specific refusals: Dolby Vision conversion
or native FEL split drops the muxed claim (#2267 narrows this); a non-zero
`audio_offset_ms` forces an encode; a non-default track forces a remux.

### 2.2 The fallback is a fixed ladder

After a refused copy `resolve_audio` encodes E-AC-3 (≤6 ch, 640k), else AC-3,
else AAC. Encodes never exceed 6 channels and never stay lossless. No other
source track is considered, and no embedded core is extracted (`truehd_core`
and `dca_core` appear nowhere in the tree). Clients that send no sink claim
get stereo AAC at 160–256k.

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

### 3.1 One audio decision, then a carrier

Resolve audio once per playback from (source track facts, client claim,
sync offset). The result names an **essence**: the source packets, a derived
essence (core extraction, prepared derivative), or an encode recipe. The
video route is not an input.

A second, small question is then asked of the chosen transport: can this
container, as this client's player reads it, carry that essence? That is a
property of (container, sample entry, player), not of a route enum. Every
fMP4 packager (muxed, split rendition, rolling, encoded VOD) uses one shared
carrier table and one sample-entry writer: `mp4a`, `ac-3`, `ec-3` (with the
JOC extension and HLS `CHANNELS` signalling), `mlpa`, DTS entries, `fLaC`,
`Opus`, `alac`. Where a player cannot read an entry in one packaging but can
in another, the transport choice follows the audio decision, not the reverse.

Consequences:

- Encoded VOD audio leaves the video lattice and becomes an audio rendition
  resolved like any other. This removes the "never copies" row.
- Muxed and split deliver the same essence; muxed is the same packets
  interleaved. `MuxedFmp4CopyClaim` and `hls_truehd_sample_entry` collapse
  into the general sink claim plus a per-carrier sample-entry claim.
- A sync offset is applied as a timestamp shift on copied audio where the
  carrier allows it, so it no longer forces an encode.
- Parity is testable: one table-driven test asserts the same
  `delivered_audio` for the same (track, claim) across every route.

### 3.2 Quality-ranked fallback

When the source essence cannot be delivered, rank candidates for that
receiving end and take the first admitted:

1. Lossless re-encode keeping the layout (FLAC, or PCM where the carrier
   allows), for a client that decodes it at that channel count.
2. Embedded core extracted without re-encoding (AC-3 core of TrueHD where
   present, DTS core of DTS-HD MA).
3. A same-language sibling track that can be copied, when it is not a
   commentary or description track and is not lower quality than the best
   encode available. Live TV's `select_audio_track` already does a version
   of this.
4. Lossy encode at the source layout up to the sink's channel ceiling
   (E-AC-3 7.1 at a higher rate, then 5.1).
5. Today's ladder.

The rank is by fidelity to the selected track, so a sibling never outranks a
lossless re-encode of the selected one. The legacy stereo defaults go away:
an absent claim resolves through the same ranking with a conservative
stereo-decoder claim.

### 3.3 Object audio and profiles as facts

- **Probe:** add `profile` and `object_audio` to `AudioStream` (TrueHD
  presentation with Atmos, E-AC-3 JOC, DTS-HD MA, DTS:X) from stream
  parameters, not titles.
- **Claim:** each sink entry states its evidence — local decode, qualified
  hardware offload, or receiver passthrough — and whether it renders objects
  for that codec. Android's `E_AC3_JOC` encoding and Linux's `iec958`
  formats already supply some of this.
- **Decision and identity:** `AudioDelivery` records essence provenance and
  whether objects survive; both enter `byte_identity`.
- **Diagnostics:** `delivered_audio` and each client's info panel show
  delivered essence, reason, and device output; badges come from the probe.

### 3.4 Atmos for receivers without TrueHD

The only common format for the two measured setups is E-AC-3 JOC. No
qualified encoder is deployed. Candidate chain, from the projects' READMEs
only: `truehdd` or `oadec` (TrueHD → DAMF/ADM BWF; decode only; Apache-2.0 /
GPL-3.0-only) into JOCForge (ADM BWF → E-AC-3 JOC; Apache-2.0; file-based;
5.1 is its validated path; its README records a silent-playback case on the
iOS system decoder). None claims hardware recognition.

So: a spike on one excerpt, qualified on both setups, before any production
path. If it qualifies, it ships as a **prepared derivative** using the
existing prepared-TrueHD soundtrack artifact machinery, keyed to source
generation, track index, recipe and tool versions. A prepared derivative is
just another essence in 3.1, so it is available on every transport. Live JOC
encoding is out of scope until a streaming chain is shown to exist.

### 3.5 Clients

Each client reports the three kinds of evidence for its current route in the
one sink claim, and re-reports on route change so the server can renegotiate
the running playback. Android additionally needs the Media3 fMP4 TrueHD
items qualified; Linux sends its route claim on any mpv; Apple replaces the
HDMI heuristic with the best evidence AVFoundation offers.

### 3.6 Relation to #2267

#2267 admits the muxed TrueHD claim during Dolby Vision conversion when
native FEL is ruled out. Its open issue is that planner
(`could_use_native_fel`) and worker (`native_fel_split_requested`) use
different predicates: the worker honours an explicit `split_audio=false`,
the planner does not. A single shared predicate over (caps, transport,
explicit split choice) fixes that. Under 3.1 the question disappears, since
audio no longer depends on whether video goes split.

## 4. Proposed order

1. This design, reviewed and ratified.
2. Probe and claim facts (3.3), additive on the wire.
3. Single decision and shared carrier table (3.1) with the parity test,
   one packager at a time behind the same decision.
4. Ranked fallback (3.2).
5. Clients (3.5) and diagnostics.
6. JOC spike (3.4), independent of 2–5.

## 5. Open questions

1. Is "essence then carrier" sound against the split-HLS rendition contract,
   shared-video multilingual VOD, prepared successors and replay identity?
2. Can encoded VOD audio leave the film-global AAC lattice without breaking
   segment alignment, seek and the cache producer claim?
3. Which fMP4 sample entries do AVPlayer, Media3 1.10.1, hls.js/MSE and mpv
   actually read in muxed versus audio-only renditions? Where they differ,
   is "transport follows audio" acceptable?
4. Is the fallback rank right, in particular sibling track versus encode of
   the selected track, and FLAC 7.1 in fMP4 on each player?
5. Is a timestamp shift a safe replacement for the offset-forces-encode
   rule on every carrier?
6. Should mid-playback renegotiation reuse the existing re-plan path, and
   what bounds it so a flapping route cannot thrash a session?
7. Is there a better route to JOC than the chain in 3.4, and what is the
   minimum evidence to call Atmos delivered on each setup?
