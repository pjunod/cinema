# Split HLS as the default — inventory, client matrix and baseline method

**Status:** live support matrix and qualification record, 2026-11-28.

Compatible browser, Apple, Android, and Linux clients advertise
`hls-split-av-v1` in ordinary playback requests. The server offers split
HLS when the source and route qualify. An explicit `split_audio: false`
disables ordinary split negotiation and selects muxed output for new
native Profile 7 FEL starts from split-capable clients. Tokenless native
FEL requests still use the legacy admission rule. The
[rendition contract](SPLIT-HLS-RENDITION-CONTRACT.md) defines the producer
and client interface.

**Owner:** Codex · **Effort:** `E-5F2C2E9EA4` ·
**Written:** 2026-11-26 against `main` @ `8724851ba`

Goal: every supported HLS surface plays directly published, separate video and
audio renditions on one film timeline by default, with an explicit, working
muxed fallback for incompatible clients, unsupported inputs, startup refusal
and recovery. Muxed HLS stays supported, and direct play stays direct play.
The starting inventory and implementation gaps preserve the original
baseline. The qualification and support matrix describe the default rollout.

`P/` = `crates/plurxd/src`, `C/` = `crates/plurx-core/src`.

## Current qualification

| Surface | Verified behavior |
|---|---|
| Indexed VOD copy | Chrome played aligned split and muxed controls. The four-track server regression preserves issued audio URLs on recovery and covers muxed fallback before publication. |
| Encoded VOD | The opening-window tests cover SDR, HDR10, and processed Dolby Vision Profile 8.1. Chrome played cold and retained SDR and HDR-input transcodes in both layouts. |
| Rolling HLS | Recovery retains rendition IDs and advances the media sequence epoch on takeover. After the split-master fix, production Safari received native rolling FEL split masters and presented frames on cold start and resume. |
| Live TV and Shared Source | The production Live TV writer and finite and growing Shared Source HTTP fixtures served both verified child roles. The growing Source soundtrack retains its terminal audio flush. |
| Jellyfin | The typed grammar verifies owner-authorized video and audio URLs and rejects cross-rendition paths. The device profile controls split negotiation. |
| Physical players | Apple TV advanced for 41 seconds on one split 1080p HDR10 attachment with a PQ stream grade. It also played split SDR and native Profile 5 muxed Dolby Vision. On the Pixel 10 Pro Fold, the muted instrumented test rendered split 720p and held one attachment through a 45-second seek. The iPhone 17 Pro Max played 51 seconds on one split attachment. A real mpv run switched AAC tracks in place. |

Production Safari verified the split startup position after #2072. On the
cold start, the first film frame was at 0.190 seconds. On a later split
Resume requested at 449.023 seconds, the first film frame was approximately
449.143 seconds on the same active copy attempt. A separate open-GOP
Resume used the muxed fallback before any layout was issued.

The [45-second copy comparison](../performance/evidence/split-hls-copy-qualification-20261128.json)
records the request count, bytes, first-frame time, producer generations,
and sampled CPU and scratch. The sampled split CPU was higher for the
single-viewer primed fixture. Chrome also completed 20 decoded soundtrack
switches on one attachment with the aligned AAC fixture.

The [encoded playback comparison](../performance/evidence/split-hls-encoded-qualification-20261128.json)
records four passing Chrome attachments on the default worker stack. The
first attachment used one encoder generation in each layout. The retained
attachment used no new encoder generation. Split requested 31 HLS objects
per attachment and muxed requested 15, with about 12.46 MB delivered in
either layout.

In the [retained soundtrack comparison](../performance/evidence/split-hls-retained-soundtrack-20261128.json),
the second language added 3,792 KiB of sampled allocation with split and
149,484 KiB with muxed. Both versions played continuously at 1.000×. In the
[four-viewer comparison](../performance/evidence/split-hls-concurrent-copy-20261128.json),
all split viewers passed and one muxed viewer exceeded the hitch limit.
Split allocated 155,920 KiB versus 300,432 KiB muxed, made about twice
the requests, and used more sampled CPU.

The [sustained comparison](../performance/evidence/split-hls-sustained-capacity-20261128.json)
used one pinned lab runtime and 16 matched 60-second cases. Each layout
sustained two and four Chrome viewers at normal playback speed with zero stalls and hitches across shared and
distinct copy and encoded workloads. Media bytes differed by less than
0.4%. At four viewers, split made 96 more copy requests and 256 more
encoded requests in each matched pair. Split used more sampled CPU and
had higher cold first-frame times in all four-viewer pairs. Shared-copy
peak scratch fell from 294 MiB to 154 MiB. Shared copy also had the
largest cold-start shift, from 0.78–0.81 seconds muxed to 2.40–2.55
seconds split. The distinct runs used two source titles across the
attachments. These results establish equivalent playback capacity
at the tested load on this lab profile.

The [release shared-copy repeat](../performance/evidence/split-hls-release-shared-copy-20261129.json)
qualified the subtitle-aware shipping-profile daemon at the default
thread stack. All four viewers played normally for 60 seconds in the
muxed run and both split runs, with zero stalls, hitches or dropped
frames. Split first frames took 1.88–2.51 seconds versus 1.48–1.51
seconds muxed. Split used 154 MiB of peak scratch versus 296 MiB
muxed. It made 188 requests versus 92, transferred 0.39% more bytes,
and used more sampled CPU. An earlier release split startup failed
and its cause remains unknown.

The [isolated three-voter rollout](../performance/evidence/split-hls-mixed-protocol-20261128.json)
reported remote placement ineligible with protocol 12 and 16 peers. The
directory reported ready after all three voters ran protocol 16. The
test kept remote placement disabled. Install the native FEL muxed-retry
fix on every eligible media owner before enabling the split advertisements
in a deployed fleet. The worker rollout uses protocol 17 on both the
older and fixed owners.

Roll back the four ordinary advertisements if the qualifying scope shows a
repeatable startup, continuity, fallback, or sustained capacity regression.
Use the standard promotion gate for the rollback. The Safari player requests one muxed
retry when it detects separate audio on the current startup attempt. Keep
already-issued split objects
available under their retained identities.

## 1. Starting release inventory

Three split-shaped layouts exist, and they share no contract.

| Layout | Where | Video | Audio | Admitted when |
|---|---|---|---|---|
| P49 split copy family ([plan](SHARED-VIDEO-MULTILINGUAL-VOD.md)) | `C/transcode/vod.rs` `VodSplitCopyFamily`, `P/vod/serve/split.rs` | Indexed copy with `-an` | One AAC re-encode per soundtrack (`VodSharedAudioRecipe`, 3 CPU threads each) | The web hls.js player sends `split_audio`, and the title is an AVC copy without DV on VOD with 2–3 soundtracks, no burn (`P/transcode/manager/create.rs` `prepare_vod_split_soundtracks`) |
| Continuous-quality family | `C/transcode/vod.rs` `VodPresentationFamily` | Encoded video-only AVC rungs | One shared AAC | Web hls.js or the Android continuous extractor |
| Native Safari FEL split ([build](FEL-SERVER-SPLICE-BUILD.md)) | `P/copyseg.rs` `NativeSplitAuthor`, `P/http/hls/playlist_text.rs` `native_split_master_text` | Projected out of the copy mux | Projected out of the same mux, with no extra encode | `transport == "native"` with caps `hev1`, P7 FEL→8.1, many decline reasons (`P/transcode/manager/start.rs`, `P/copyseg.rs`) |

Everything else is muxed:
- VOD copy with 1 or ≥4 soundtracks, and HEVC/DV copy outside the native FEL path.
- VOD transcode and processed DV windows.
- Rolling copy, and rolling transcode (MPEG-TS, `C/transcode/mod.rs` `hls_args`).
- Live TV (TS or fMP4, hand-written master in `P/http/live_tv.rs`), and DVR (VOD of a file).
- Sharing, offline packages and Jellyfin.

## 2. Gaps a split default has to close

1. **Capability.** Caps v2 (`C/playback/caps.rs` `DeviceCaps`) has no split
   or alternate-audio field. The only signal is the create flag `split_audio`,
   which only the web hls.js copy path sends. `transports` already carries
   tokens such as `hls-bounded-range-v1`.
2. **Audio cost.** Per-soundtrack AAC re-encoding bounds P49 by encoder
   capacity (`vod_family_capacity`, at most 3 roles). The native split shows
   the other way: project the audio out of the copy it already produces. A
   default has to copy or project audio the client can decode, and encode AAC
   only when it cannot.
3. **One contract.** There are three master generators, three child naming
   schemes and three identity schemes. P49 uses
   `audio/{rendition_key}`. Continuous uses `GROUP-ID="shared"`. Native uses
   `video|audio/{sha256(init)}` with `VIDEO-RANGE=PQ` hard-coded.
4. **Rolling and recovery.** Takeover disables the segmenter and the native
   split, and VOD refuses takeover (`vod_reopen_required`). No path carries
   split state through takeover or cross-node failover. Seek and reopen
   decline the native split.
5. **Cross-node wire.** Media-pool protocol 12. Offers carry the literal
   `output_contract: "hls-mpegts-v1"` (`P/media_pool.rs`). A split contract
   needs a protocol bump and a dated rolling-upgrade note in
   [OPERATIONS](../OPERATIONS.md).
6. **Closed grammars.** The sharing grammar accepts only subtitle
   `EXT-X-MEDIA` (`C/sharing_resources.rs`), and the shared receivers pin
   `audio_alternates = false`. Jellyfin `rewrite_manifest`
   (`crates/plurx-compat-jellyfin/src/hls.rs`) rejects audio `EXT-X-MEDIA`
   and role URIs.
7. **Clients.** See §3.
8. **Unchanged by design.**
   - Direct play on every client.
   - The progressive `/stream.mp4` remux.
   - Plex, which is direct only.
   - Offline downloads, which stay one muxed variant
     ([offline plan](../clients/OFFLINE-VIEWING-PLAN.md)).
9. **Measurement.** Before S1 there was no per-object HLS request count, no
   per-role byte count and no running stored-versus-produced ratio, and no
   committed muxed baseline beyond P49's ledger (§5).

## 3. Client × surface × layout matrix

| Client | HLS layout and controls |
|---|---|
| Browser MSE | Eligible split with in-place hls.js soundtrack selection. An explicit muxed request bypasses the continuous HLS family. |
| Safari native HLS | Eligible split with a manifest check scoped to the current attachment. After refusal the player requests one muxed retry if the master declared separate audio. It reports the selected rendition where available. |
| Apple app (iOS, tvOS) | Eligible split with AVPlayer audible-media selection. Attempt fences keep late callbacks scoped to the owning attachment. |
| Android (Media3) | Eligible split with a Media3 track-selection override. Startup selection can wait for the expected group. |
| Linux player (mpv) | Eligible split with in-place AAC selection verified against a real playlist. |
| AirPlay | Uses the native playback route. |
| Jellyfin clients | Split when the compatibility device profile allows it. Otherwise uses muxed HLS. |
| Offline (Apple, Android) | Downloads remain muxed. |
| Desktop remote, Plex, Kodi | The remote has no playback. Direct-client routes remain direct. |

| Surface | Layout |
|---|---|
| Indexed VOD copy and DVR playback | Split when the indexed opening and selected audio clocks qualify. Copy decodable tracks independently and encode AAC where needed. |
| VOD transcode | Split when the encoded opening window proves both roles. SDR, HDR10, and processed Dolby Vision Profile 8.1 use the same validation. |
| Rolling copy and transcode | Split for eligible fMP4 windows with bounded opening verification. The native FEL path verifies the in-band init. |
| Recovery, reopen, and takeover | Retain the issued presentation and child identities. A fresh sequence epoch distinguishes regenerated rolling objects. |
| Live TV | Split when the writer verifies paired fMP4 media. The muxed route handles refused openings. |
| Shared playback | Compatible authenticated receivers can follow typed child links for finite or growing Source. |

## 4. Slices

Each slice is one batched pull request into `main`.

| # | Slice | Acceptance |
|---|---|---|
| S1 | Metrics and muxed baselines (§5), this document | Baseline half of the capacity criterion; the matrix |
| S2 | One rendition contract and one writer for every split master; caps v2 token `hls-split-av-v1` with `split_audio: false` as the muxed opt-out; one split eligibility predicate; protocol 13: a split copy offer names its audio-free video ([contract](SPLIT-HLS-RENDITION-CONTRACT.md)) | Contract, identity |
| S3 | VOD copy split by default: audio copied or projected when decodable, AAC otherwise; AC-3/E-AC-3 init facts; audio cuts on the packet nearest each video boundary (moved from S2); lifts the 2–3 limit; atomic group publication; muxed admission fallback before exposure | Capacity, identity |
| S4 | VOD transcode and processed DV/HDR windows on the contract | Contract |
| S5 | Rolling copy and transcode, recovery, reopen, takeover, cross-node relay; seek and reopen onto the native splice; stop writing the native split's muxed copy ([readers](NATIVE-SPLIT-MUXED-READERS.md)) | Identity, recovery; the native split's write-saving acceptance ([§3](NATIVE-SPLIT-MUXED-READERS.md#3-what-the-split-only-change-has-to-do)) |
| S6 | Live TV, sharing and Jellyfin | Matrix |
| S7 | Apple, Android, web native Safari and Linux clients; diagnostics name the audio rendition | Player matrix |
| S8 | Qualification on physical devices, failure paths, rolling upgrade, capacity against S1, then the default | All |

S2 and S3 started after P49's pull request #1888 landed (2026-11-27), because
it changed the split video key.

## 5. How the baseline is measured

**Series added in S1.**

| Series | Labels | Answers |
|---|---|---|
| `plurx_hls_requests_total` | `surface` (session, live_tv, offline), `resource` (master, media_playlist, init, segment), `role` (none, muxed, video, audio, subtitle), `status` (200, 206, 304, 4xx, 5xx, other) | Requests a presentation costs per object class, revalidations and ranged resumes |
| `plurx_hls_response_bytes_total` | `surface`, `resource`, `role` | Bandwidth per rendition role |
| `plurx_vod_segment_answers_total` | `source` (stored, produced) | Running cache reuse of VOD segments: stored bytes versus bytes a GET waited for |

The labels come from the matched route template, plus path values the routes
accept from a fixed vocabulary, so no session, rendition or object name can
become a label (`P/http/hls_request_metrics.rs`). Only GETs are counted.

Two caveats:
- For a relayed session, the HLS series are counted on the edge node and the
  segment answers on the owner. A cluster reading must sum both nodes; a
  single-node lab reading sees both.
- A `stored` answer is counted when the bytes are opened. In the rare case
  that delivery then refuses them (a cached child over its delivery budget),
  it is still counted. This overstates reuse by those refusals only.

**Existing series used with them.**
- `plurx_create_seconds` and `plurx_start_outcomes_total`: startup.
- `plurx_vod_producer_generations_total`: producer spawns.
- `plurx_vod_gets_serving` and `plurx_vod_blocked_gets_*`.
- The playback cache and scratch ledger gauges.
- The playback lab's client timings ([PLAYBACK-TESTING](../PLAYBACK-TESTING.md)).
- The benchmark sampler's CPU, RSS and network columns
  ([BENCHMARKING](../BENCHMARKING.md)).

**Method.** For each representative title, take a `/metrics` reading before
and after one scripted play: start, 60 s, one seek, one audio change, stop.
Use the same client and the same title in muxed and (once it exists) split
layout. Record the deltas, the first-frame time, the scratch high-water mark
and the CPU seconds of the producers.

Representative titles:
- 1080p AVC with one AAC track.
- 1080p AVC with three tracks, including AC-3.
- 4K HEVC HDR10 with E-AC-3.
- DV Profile 8.1, and DV P7 FEL.
- A Live TV channel.

Results go under `docs/performance/evidence/` as JSON. The split default (S8)
must meet or beat each figure, or the shortfall is a recorded decision.

**First reading (2026-11-26).** The data is in
[split-hls-baseline-20261126.json](../performance/evidence/split-hls-baseline-20261126.json).
It is copy-HLS VOD in desktop Chrome on a debug build. Transcode is not
measured yet, because the lab host lacks the pinned media runtime.

| Same 1080p AVC title, steady 60 s | HLS requests | HLS bytes | Producers |
|---|---|---|---|
| Muxed copy | 8 (1 master, 1 playlist, 1 init, 5 segments) | 22.77 MB | 1 copy |
| P49 split | 21 (1 master, 2 playlists, 2 inits, 5 video + 11 audio segments) | 22.73 MB | 1 copy + 2 AAC encodes |

The bytes are equal. The split costs about 2.6× the requests, because its AAC
segments are about 2 s against copy video segments of up to 6 s, and it adds
an encoder per soundtrack. S2's contract should align audio segment
boundaries with the video plan; it is a producer change, so S3 carries it with
the audio copy or projection that removes the encoders. Both claims are checked
against this reading.
