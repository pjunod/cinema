# Streaming path map and start times

**Status:** open · **Effort:** E-1632026A9A · **Latest fleet reading:** 2027-01-02 · **Checked against the code:** 2026-12-29

Every path a title can take from Play to a picture, what selects each one, how
long each takes on the fleet, and which are broken or off their intended path.
The rule-by-rule inventory of each fork is in
[PLAYBACK.md](../PLAYBACK.md#routing-inventory--every-fork-has-one-owner-and-one-regression-pin);
this page is the view across them. The target is a first frame within 3 s.

The initial reading covers 821 starts from shipped clients between 26 November
and 10 December 2026 at main `a793afb9c`. The December 17 reading in §3.4
adds first-playlist timing. Both use `GET /api/v1/activity/starts`.
The benchmark reads `PLURX_ADMIN_TOKEN` from its environment.

```
scripts/start-matrix --base http://media1:32400 --days 14
```

`--save FILE` keeps a reading and its fleet coverage. `--compare FILE` prints
each path against a saved reading and flags missing nodes on either side.
Adding `--check` gives a verdict: it exits 1 when a path got slower or a kind of
start fell back to a worse one, and 2 when the readings cannot tell. It judges
only groups with enough starts, so compare 14-day readings taken 14 days apart.
Each start-path change cites the before and expected after readings
([AGENTS.md](../../AGENTS.md)).

## 1. The short version

Start time is decided by which **server engine** serves the title, not by SDR vs HDR.

| Engine | Starts | Median | p90 | Over 3 s |
|---|---|---|---|---|
| Copy HLS from the fragment index (`vod`) | 257 | 2.5 s | 7.2 s | 45% |
| Copy HLS from the rolling writer (no index) | 129 | 14.5 s | 33.9 s | 98% |
| Transcode, indexed engine | 11 | 3.9 s | 10.2 s | 73% |
| Direct play (Android only reports it) | 20 | 9.8 s | 16.4 s | 90% |
| Progressive remux (session-less, on an indexed title) | 23 | 2.2 s | 3.9 s | 30% |

SDR looks slow because SDR titles are mostly watched once, so their first play has no
index and lands on the rolling writer. The Dolby Vision titles are replayed (and tested)
heavily, so they are warm. Of titles started in the window: 23 SDR titles were only ever
served by the rolling writer against 10 only by the index; for HDR/DV it was 15 against 4,
but the replayed HDR titles account for most HDR starts.

## 2. The path map

A start is four choices in a row. Each row of the tables is one choice and what picks it.

### 2.1 Verdict (server, `server.verdict` in docs/PLAYBACK.md)

| Verdict | Picked when | Typical media |
|---|---|---|
| direct | codec, container, audio all playable as stored | H.264/AAC MP4 in a browser; almost anything on the Linux player and Android |
| remux | video is fine; container, audio or A/V offset is not | any MKV in a browser or Apple app |
| transcode | codec, height, bitrate or dynamic range fails | HEVC on a browser without HEVC; HDR on an SDR display; DV Profile 5 on a client that does not list it; MPEG-4/VC-1 |

### 2.2 Transport (client)

| Client | direct | remux | transcode |
|---|---|---|---|
| Chrome / Firefox / Edge | range request; with 2+ soundtracks and no proven default, the remux route instead | copy HLS through hls.js; progressive `/stream.mp4` if the server does not prefer segments, MSE refuses the codec pair, the viewer chose one stream, or the index is pending. A copy the server marks `requires_hls` never takes the progressive route: it plays as copy HLS or fails | HLS through hls.js |
| Safari (web) | range request; with 2+ soundtracks and no proven default, copy HLS instead | HEVC: copy HLS, native player. H.264: copy HLS through hls.js | HLS through hls.js |
| Apple app (iOS, tvOS, macOS) | AVPlayer on the file, only with one audio track, no subtitle session; Dolby Vision never, it always takes the remux route | copy HLS, native | HLS, native |
| Android / Android TV | Media3 on the file | progressive `/stream.mp4`, or copy HLS when the server says `requires_hls` or a text subtitle needs a native session. A direct title keeps its embedded text tracks and stays direct | HLS; a burned subtitle always lands here |
| Linux player (mpv) | claims HEVC, H.264 and AV1 video, so direct for most titles | copy HLS | HLS |
| Jellyfin clients | same direct handler | copy HLS, index only, no rolling fallback | same |
| Plex-compatible clients | the original file with byte ranges, always: this route makes no decision, so a file the client cannot decode is served anyway | none | none |

**Ways into a start.** The tables apply to every start; these entries reach them differently.

| Entry | What selects it | Effect on the start |
|---|---|---|
| Linux browser to the plurx player | the browser's "open in" preference is the plurx Player, the title is local Dolby Vision, and it is a cold Play with no player open; audiobooks and library channels stay in the browser | the page opens a `plurx-player://` link and the mpv row above applies. The app launch and the code exchange come first; not measured |
| Next episode | web, Linux, Apple, Android and Android TV: autoplay or the Next button | an ordinary new start. The web player can fetch the next title's details ahead; a shared title is authorized again by its owner. Android can start the next playable episode in picture-in-picture |
| Apple TV Top Shelf Play and Cinema Remote | a Play link or a remote play command | Apple opens the detail page and resolves the file and resume point before ordinary playback. The web remote plays the open item or opens its details with autoplay. Android accepts the command on the current detail page |
| Binge | Start, Join or Pick Up opens the queue | Up Next starts the selected title through the ordinary player |
| Audiobook | the item has several parts; the resume point picks the part | each part is its own start, so the listener pays one at every part boundary |
| Another server address | Android, when a media request fails because the node cannot be reached | the same session is attached again through the next address; no new decision or create |
| Linux player, a title with one copyable soundtrack | tried first as a single muxed stream; if the server would re-encode the sound, that session is deleted and the split form is created | up to two creates in one start |
| Linux player, a burn the server refuses for HDR | HTTP 422 | created again without the subtitle, with a notice |

### 2.3 Server engine for an HLS session

| Engine | Picked when | What must exist before the first picture |
|---|---|---|
| Indexed copy (`vod`) | a fragment index matches this source and this output recipe | nothing; the whole playlist exists, first segment is cut on request |
| Rolling copy | a preferred native FEL or browser HDR10 split route, or an index attempt that declined with a code that may fall back (`vod_index_pending`, `vod_index_unavailable`, `vod_source_unsupported`, `vod_transcode_unavailable`, `vod_subtitle_burn_unavailable`, `hevc_configuration_unverified`, `hevc_configuration_unsupported`, `vod_frame_cadence_unknown`, `vod_video_geometry_unknown`, `vod_disabled`). Any other code is a refusal. Index-only requests, and servers with live recovery off, never fall back | produced media: 16 s for hls.js, **48 s for native HLS** (Apple app, Android app, Safari native), or the [mpv reload budget](MPV-LIVE-STARTUP.md) for the Linux player, which returns to 48 s when the producer's speed is unknown or below playback rate |
| Indexed encode | transcode verdict, encoded-VOD available | first 2 s segment; a 5 s held-source probe is paid per start |
| Rolling encode | encoded-VOD declined | the same startup window as the rolling copy row (16 s, 48 s or mpv's), after a first check for 2 segments and 4 s of media; hardware start has 12 s before software takes over |
| Completed cache | an identical finished encode exists | nothing |

### 2.4 Variations that change the recipe

A copy index is keyed by the source and the video recipe only. Rows that need an index of their own say so.

| Variation | Effect on start |
|---|---|
| Audio the client cannot take (TrueHD, DTS; AC-3 on some browsers) | the video is still copied and uses the same index as the plain copy; only the soundtrack is encoded, and the produced segments are cached separately. The codec follows what the client declares: 7.1.4 PCM for TrueHD Atmos, FLAC for a 5.1 or 7.1 lossless track (both only on the muxed remux Apple sessions take), then E-AC-3, AC-3, else AAC (always AAC for a client that sends no audio capability claim) |
| Split audio and video | the web, Apple, Android and Linux players all advertise it for any title, but an indexed split carries H.264 video only. Each soundtrack is probed at start: a 48 kHz AAC-LC, AC-3 or E-AC-3 track the client accepts is copied once a packet scan proves it, a TrueHD track prepared earlier is served as it is, and the rest are encoded. A client that would lose its original soundtrack this way keeps the muxed copy |
| Continuous quality (SDR transcode on web and Android) | extra serial calls before the player attaches: see section 4, item 9 |
| DV Profile 7 for a Profile 8 client | conversion runs in the copy pipe; its own index identity |
| DV Profile 5 on a client that does not list Profile 5 (Android, browsers and the Linux player list it when their decoder takes it) | transcode with a per-source pixel proof, up to 2 x 30 s, repaid after every daemon restart |
| HEVC, first play of a file revision | parameter-set census, up to 6 s |
| Processed DV / HDR10-E | normally an upgrade after the first frame, off the start path. Two exceptions, both Dolby Vision FEL on a Linux server: a start from 0:00 that names the FEL quality rung renders and verifies its first processed window inside the start; and a qualified title that takes the native FEL split route starts on the rolling engine, using a cached FEL opening when one is ready in time |
| Burned subtitle | forces a transcode, and the start waits up to 5 s for the track. A track this node extracted earlier is ready at once. A stored styled track first waits up to 4 s for the film's embedded fonts, and starts without them if they do not arrive. Otherwise a Matroska track is read through the file's cue index, and a file without a usable index waits for another node's copy, a queued pass, or a read of the whole file; see section 4, item 11. If the track is not ready the start answers `startup_timeout` while the extraction carries on, and the players retry three times, giving up after about 27 s. Refused only when the play would otherwise deliver HDR; an HDR title already tone-mapped to SDR can burn |
| Which subtitles burn | picture formats (PGS, VobSub, DVB) in browsers and, off direct play, on the Linux player. The Apple and Android apps draw PGS themselves when the server's overlay is on, and burn the other picture formats. ASS burns on Apple and on Android off direct play; browsers and the Linux player fetch it as text |
| Resume (start mid-file) | same engine, but slower: see 3.2 |
| Explicit live request | not a start path. A client that asks for `presentation: "live"` is refused with 410 `live_presentation_removed`. The server asks for it itself in two cases, both for a session already playing on the rolling engine: a prepared quality or track change, and a takeover after the owner node is lost. Both need live recovery to be on |
| Audio offset (the viewer's A/V sync correction) | never part of a first start: each playback begins at 0. Setting one in the web or Android player reopens the title at the same position, so the viewer pays a second start. A direct title moves to remux, or to transcode if the client cannot take that codec repackaged. Copied video keeps the same index, with its segments cached separately; the soundtrack is normally encoded to apply the shift. The native FEL and browser HDR10 split routes are not used. The Apple app has no such control. The Linux player's Audio sync is applied inside mpv, so it reopens nothing and the server never sees it |
| Shared-library title, direct play | the original file, with no playlist, index or conversion. The viewer's server asks the owner for a decision, then for a start in which the owner repeats that decision and refuses anything but direct play. Every byte range is relayed through the viewer's server, so the link between the two servers is part of the start. All three clients require a direct verdict, at most one soundtrack and no audio offset. The web player rules out a subtitle that needs burning. Android and Apple require no selected subtitle or explicit audio choice. Android also rules out audio conversion. Apple requires Auto or Original quality, a default soundtrack if the plan specifies one, and no Dolby Vision in the source or delivery. Otherwise the title takes the next row, or an encoded HLS session on the owner for a transcode verdict or a burn. The Linux player does not play shared titles. Not measured |
| Shared-library title, copy HLS | owner node builds a growing copy from the requested position with the same 16 s / 48 s rule, and never reads the whole film first. A title whose HEVC picture settings (PPS) change near the start plays when the copy keeps them in the stream and every keyframe it serves carries one; other changes to its HEVC settings are refused, and the viewer is asked to convert it |
| Downloaded title (iPhone and iPad; Apple TV has no downloads) | played from the Downloads screen, from storage, with no decision, session or server request. The app checks that the package is complete, attaches it and seeks to the saved position; an incomplete one fails with "Download incomplete". The package is an H.264/AAC SDR encode of at most 1080p, made before the download, so none of that work is in the start. Android plays its own downloads the same way, from a cache-only player. The Apple app does not report first-frame times for these starts, so they are not measured |
| Live TV | a new tuner probes the channel, a second viewer can join an open transport, and a returning viewer can use a cached plan. The server checks that plan before publishing and probes again on disagreement. Each viewer gets a copy or encode per track, together or split. Publication needs at least two segments spanning at least two target durations. Long gaps between keyframes can delay a copy. One tuner took 18.1 s for the first HEVC segment and 7.04 s for MPEG-2 (server observations in `live_tv.rs`, first frame unmeasured) |
| Library channel | an ordinary HLS session on the scheduled title, started at the schedule's position; not measured separately |

## 3. Measured start times by path (14 days)

### 3.1 Client x media x engine

| Client | Media | Engine | Starts | Median | p90 |
|---|---|---|---|---|---|
| Chrome | DV P7 | indexed copy | 16 | 1.1 s | 2.0 s |
| Chrome | DV P8 | indexed copy | 7 | 1.3 s | 1.9 s |
| Chrome | SDR H.264 | indexed copy | 3 | 1.3 s | 1.5 s |
| Firefox | DV P7 | indexed copy | 90 | 1.4 s | 4.4 s |
| Android | DV P7 | indexed copy | 36 | 3.2 s | 8.9 s |
| Android | DV P7 | progressive on indexed title | 11 | 2.6 s | 4.0 s |
| Apple app | DV P7 | indexed copy | 19 | 4.1 s | 12.3 s |
| Apple app | SDR H.264 | indexed copy | 17 | 5.1 s | 9.8 s |
| Safari | DV P7 | indexed copy | 32 | 4.7 s | 6.3 s |
| Safari | DV P8 | indexed copy | 13 | 4.7 s | 6.6 s |
| Safari | SDR H.264 | rolling copy | 9 | 5.4 s | 22.2 s |
| Safari | DV P7 | rolling copy | 56 | 8.8 s | 27.2 s |
| Android | DV P7 | rolling, session-less | 6 | 9.0 s | 32.9 s |
| Android | DV P8 | direct play | 14 | 9.9 s | 12.2 s |
| Apple app | DV P8 | rolling copy | 5 | 17.0 s | 37.4 s |
| Apple app | SDR HEVC | rolling copy | 8 | 21.2 s | 33.9 s |
| Apple app | SDR H.264 | rolling copy | 29 | 21.4 s | 38.1 s |
| Safari | DV P8 | rolling copy | 6 | 23.0 s | 35.6 s |

### 3.2 Cold start vs resume, same engine

| Engine | Cold start | Resume |
|---|---|---|
| Indexed copy | 1.5 s (114) | 3.9 s (138) |
| Rolling copy | 14.9 s (41) | 13.9 s (86) |

### 3.3 Outcomes of the 821 starts

| Outcome | Count |
|---|---|
| First frame reported | 483 |
| Refused by the server | 182 |
| No report reached the node (`unobserved`) | 134 |
| Client reported failure | 22 |

### 3.4 First rolling playlist and first frame (17 December)

Activity returned 172 starts over four days with every advertised member
answering. All three voters reported build `fe6439fad9`, which includes the
first-playlist instrumentation. The learner's direct build read returned 503.
Of 64 rolling starts, 58 recorded when the server first had a playlist to serve.

| Startup policy | Publication samples | First playlist p50 / p90 | Median media in first playlist | Median bytes in first playlist |
|---|---:|---:|---:|---:|
| Native | 47 | 6.315 s / 26.883 s | 50 s | 62.3 MB |
| hls.js | 10 | 3.329 s / 4.082 s | 20 s | 77.4 MB |
| mpv | 1 | 2.066 s / 2.066 s | 33.492 s | 87.7 MB |

| Client | Starts with both timings | First playlist p50 | First frame p50 | Median per-start remainder |
|---|---:|---:|---:|---:|
| Apple TV | 6 of 17 | 23.215 s | 24.042 s | 0.827 s |
| iOS | 7 of 30 | 16.408 s | 17.074 s | 1.216 s |
| Web (hls.js) | 8 of 10 | 3.329 s | 4.091 s | 0.893 s |
| Linux (mpv) | 0 of 1 | — | — | — |

Most of the wait in the measured Apple pairs was before playlist availability.
The paired Apple TV median sum of reported create phases was 0.918 s. The
remainder subtracts each start's server interval from its reported first-frame
time, so it includes work before create and after publication, such as client
and network time. Apple TV and iOS had 34 publication samples without a
first-frame report, which limits how far the paired results can be generalized.
The two paired Apple TV HEVC HDR10 starts reached first frame at 40.051 s
and 50.179 s.

### 3.5 Seven days to 25 December

359 starts from shipped clients, every node answering.

| Path | Starts | With a first frame | Median | p90 | Over 3 s |
|---|---|---|---|---|---|
| Rolling copy | 133 | 75 | 12.5 s | 31.5 s | 72 |
| Indexed copy | 100 | 78 | 2.9 s | 9.1 s | 37 |
| Indexed copy, cold start | 16 | 16 | 1.6 s | 3.0 s | 1 |
| Indexed copy, resume | 60 | 60 | 3.7 s | 10.7 s | 35 |
| Indexed encode | 47 | 16 | 5.2 s | 11.7 s | 11 |
| Direct | 19 | 17 | 2.3 s | 6.7 s | 5 |

133 of the 141 rolling starts name `vod_index_pending`: the title had no index
when it was played. The January reading below revisits that wait.

### 3.6 Seven days to 2 January 2027

**168 of 251 reported first frames took more than three seconds.** All four
nodes answered. The seven days ending at 03:35 UTC included several builds.
The comparison uses the separate week in §3.5. The mix of films, clients and
resumes changed, so the difference between weeks cannot measure a patch by
itself.

| Path | Starts | With a first frame | Median | p90 | Over 3 s |
|---|---:|---:|---:|---:|---:|
| Rolling copy | 266 | 106 | 7.4 s | 23.9 s | 85 |
| Indexed copy | 1,256 | 91 | 4.0 s | 16.2 s | 59 |
| Direct | 66 | 29 | 3.7 s | 8.8 s | 17 |
| Progressive | 14 | 13 | 1.3 s | 3.0 s | 1 |
| Indexed encode | 28 | 10 | 1.6 s | 10.0 s | 5 |
| Rolling session, engine unknown | 48 | 1 | 2.5 s | — | 0 |
| Indexed session, engine unknown | 34 | 1 | 3.8 s | — | 1 |

Of 1,753 attempts, 41 were refused, 9 failed and 1,452 had no first-frame
report. On 31 December, a single film accounted for 1,023 web indexed copy
requests without a frame report in 140 s. Of these, 1,022 sessions ended as
`superseded`. The timing and title match the Safari reopen loop fixed in
#3385. The table counts every request. Even excluding those 1,023 requests,
429 of 730 attempts lacked a report. Only 45 of 71 combinations of path,
media and client had even one first-frame report.

**SDR and missing indexes.** Of 42 Apple TV SDR HEVC attempts, 37 took the
rolling copy route because the index was pending. Just two films accounted
for all 37. Nine of those starts reported a frame, eight over budget, with a
median of 5.7 s. Across all clients and media, 261 of 266 rolling copies
cited a pending index. The rolling copy median fell from 12.5 to 7.4 s. Even
cold starts took 6.1 s at the median (22 first frames), versus 7.4 s for
resumes (82).

**Indexed Dolby Vision profile 7.** The benchmark flagged slower indexed
copies on Android (1.9 to 4.4 s) and web (3.6 to 20.6 s). Android had 22
reports in 91 starts. The web had 10 in 1,038, or 10 in 15 outside the
burst. Subtracting each session's creation time from its first-frame time
left over 3 s on all 10 web plays and 16 of 22 on Android. The remainder
includes work before creation, fetching the media and presenting it. Nine of
the ten web starts were resumes. A client trace would separate those steps.

**Session creation can time out after playlist publication.** On 2 January
the server fell back to a rolling copy (`vod_index_pending`). It published
51.2 s of media at 3.298 s, hit the HTTP deadline at 10 s and recorded
`rolling_start` at 11.750 s. The server returned HTTP 503. After the
replacement index was published, the same probe received an indexed first
fragment in 1.528 s. Both probes stopped before display. A rolling
publication timestamp alone cannot tell when a viewer could request the
playlist.

## 4. Broken or not on the intended path

Ordered by measured cost.

1. **First play of an unindexed title waits for 48 s of produced media on native players.**
   `RollingStartupPolicy` (crates/plurxd-media-core/src/transcode/rolling/publication.rs) gives
   the 16 s window only to `transport: "hlsjs"`. The Apple and Android apps send no
   transport, so they take `NativePresentationWindow` (3 x 16 s). This is the 21 s Apple TV
   SDR start. It is the designed admission rule (A1-N, added because Safari stalled on a
   shorter window), so the window itself should not be shortened; the defect is that first
   plays reach it at all.

   **For most titles that wait was a read limit, not the window (found 2026-12-28).** Only the
   web player declares film telemetry. Until its first control, any other client's rolling
   start had its source held to three times the film's bitrate per five-second epoch, after
   16 MiB for the container index. For a 20 Mb/s film on a local SSD the first playlist took
   15-16 s; a title under about 4 Mb/s mostly fitted in the 16 MiB. Rolling starts now read
   `playback.hls_burst_secs` of film at source speed first (`rolling_source_request`), as
   indexed starts already did, and the same film takes 1.0-1.5 s. The window is unchanged.

   A controlled reading on 2026-12-10 timed cold starts of unindexed 1080p
   SDR titles (H.264 and HEVC) from the create request to
   the first media playlist with a segment. Each title was started once, so no start could
   reuse another's output:

   | Policy | Starts | Create answered | First playlist, median (range) | Media in it |
   |---|---|---|---|---|
   | hls.js (16 s) | 4 | 2.0 s | 4.7 s (3.0-7.4) | 20-26 s |
   | Native (48 s) | 5 | 1.8 s | 9.0 s (5.8-12.9) | 50-56 s |

   Production is burst, not paced: 50 s of media existed within 4-10 s of the create
   answering. So on a native client the server owns about 9 s, of which the wider window
   is about 4 s and the rest is common to both policies (a create of about 2 s, then the
   first segments). A separate matched sample of 55 cold rolling Apple TV starts had
   a median of 17.2 s to first frame and 0.9 s in the create request. The 15.6 s median
   paired difference spans work outside the create request, including the first
   playlist and client startup. A second start from retained output published in
   about one second. New rolling sessions record the interval to the first playlist
   (`first_publication_ms`), the startup window, and the playlist's media duration
   and output bytes when one node recorded both the create and the publication.
   The benchmark reports how many rolling starts have an observed first playlist
   and how many of those also have a usable first-frame duration. Creates and
   publications recorded on different nodes do not enter the paired sample.

   **A source read below 1.6 times its bitrate cannot start on a native client at all.**
   A sixth native start, a 69 Mbit/s 4K HDR title, failed: the producer had 15 s of media
   after 24 s (about 6 MB/s read), and the 30 s producer startup budget
   (`PRODUCER_STARTUP_BUDGET`, crates/plurxd-playback/src/playback_control.rs) retired the
   session with `StartupDeadline` before the 48 s window could fill. 48 s of media in 30 s
   needs the source at 1.6 times real time, so the window and the budget together refuse
   any title its storage cannot deliver that fast. The same start on the 16 s window
   would have published.

   **One library mount is that slow for every title on it.** The server's own storage
   probe (`POST /api/v1/system/storage?sustained=5`), run on three nodes on 2026-12-10,
   read one shared mount at a sustained median of 52-74 Mbit/s (317 ms median seek on the
   node that holds the disk) against 330 and about 2,150 Mbit/s for its two neighbours.
   At that rate a native start of an 8 Mbit/s title takes about 8 s to fill its window and
   anything over about 40 Mbit/s fails. Four Dolby Vision title scans, one per node, were
   reading full 4K files at the time; whether they or the device are the cause is not
   settled, because host access to the node was refused while it ran CI jobs. Nothing
   in the start path reads the probe (`storage.ran` was false on every node), and
   the scan on the node that served the failed start ran straight through it.

2. **The index does not exist for most of the library at first play.** 58 of the titles
   started in the window were served only or first by the rolling writer. Plan lanes A1
   (first play produces the index) and C1/C3 (queue coverage) are still open. Two causes
   have fixes: index work now takes turns on a full disk (PR 2960, live since
   26 December), and the HEVC census no longer spends its read limit on bytes that a seek
   discards (PR 3036). On 29 December, only one of the ten titles checked on
   v0.13.0 had every route ready. Four requests were cancelled when a node was
   removed, four were queued and one was pending. All ten files had current
   sources and completed probes. The nine incomplete titles still need a fresh
   index result before we can judge the read limit.

   On 30 December we matched the same ten files against the individual
   fragment requests on the serving build. Six already had work in the
   queue. Two of those six showed a cancellation because a removed node's
   result was newer than another node's live request. Preparation now shows
   a running request first, then a waiting one, then the latest outcome for
   the component. A verified index for every required route still wins, and
   so does a refusal the serving node recorded itself. A request handed to a
   build job reads as waiting until that build settles, even while the build
   runs.

   The three files without a live build each got a normal index request
   through the file analysis endpoint. One published and the other two
   joined the build queue. The two-hour-old job labelled playback had a
   cancelled viewer and a background reader still waiting. Count pending
   viewers from the job's waiters when measuring admission.
3. **Titles shown as indexed can have used the rolling writer.** The initial
   reading had 14 HDR titles alternating between indexed and rolling starts.
   In the December 17 reading, 59 of 64 rolling starts recorded
   `vod_index_pending`. Activity showed the title as indexed at read time for
   39 of those 59. The ingress looks up that index badge when reading the
   history. A title can complete indexing after its start, and a playback
   request can need a different recipe. The current badge does not distinguish
   these cases.
4. **Android direct play takes about 10 s** (20 reports, 18 over 3 s, mostly resumes of
   DV P8). Direct is meant to be the fastest path. Candidates: TV display-mode match
   (up to 2 s), serial detail then decision, Media3 seeking an MKV without a seek index.
5. **Safari and the Apple app are 3 s slower than Chrome on the same indexed engine**
   (4.1–5.1 s against 1.1–1.4 s). The cost is client side: Safari fetches master, media and
   audio playlists serially before assigning the source; the Apple app awaits the
   predecessor's delete and waits on AVPlayer's own stall-avoidance buffer.
6. **Resume costs 2.4 s more than a cold start on the indexed engine.** One cause is fixed:
   a resumed title first started a producer at the previous stopping point, which the
   first request then killed (PR 3037, live since 26 December). The January
   reading (§3.6) still shows a gap.
   Indexed copies took 2.0 s from the beginning (6 reports) and 4.2 s on resume
   (79 reports, 54 over budget). The cold sample covers five files,
   four of which also appear in the resume sample.
7. **182 refused starts, 113 never recovered within a minute.** 59 codeless `http_500`
   (39 on 30 Nov), 80 `media_owner_transition`, 24 `startup_timeout` at the 10 s create
   budget, 12 `transcode_capacity_pending`.
8. **Android DV P7 on the rolling route fails outright**: 12 `playback_error` out of 16.
9. **SDR transcodes on web and Android make three serial calls** (candidates, session,
   family) before the player attaches. The session call replaces the ordinary create, so
   two are extra; HDR10 transcodes and all copies skip it. From
   the code; too few SDR transcodes in the window to measure.
10. **Safari + H.264 with no index and no rolling fallback** drops to progressive
    `/stream.mp4`, which Safari cannot play from MKV sources. From the code; reachable only
    on index-only starts or on a server with live recovery off.
11. **A burned subtitle could not start a cold film.** The extraction read the whole file to
    find one track: 402 s for a 79.5 GB remux, against the 27 s the players keep asking.
    On 19 December a web viewer of a 4K remux was refused three times in 13 s and gave up on
    the subtitle. In a sample of 373 library files, 42 had picture subtitles and 31 had
    nothing else. The extractor now tries the cue index for picture tracks too.
    On 29 December a cold request for 720p SDR with an embedded PGS track on v0.13.0
    exhausted the 27 s budget. Three requests for the same start returned HTTP 503
    (`startup_timeout`) at 10.0, 20.8 and 27.0 s. The server twice reported that
    the track was still being built. Extraction failed after 202.4 s waiting to
    claim a queued job. The cue reader then reported cancellation. This measures
    the wait for a track, not the speed of a completed cue read. Background reads
    took 12–70 s on 27 December. A track already extracted here skips that wait.
    A second start on another node with a different PGS track from the same film
    also exhausted 27 s. The two nodes logged the same queue failure after 162.3
    and 165.7 s. Neither start returned a playlist.

## 5. What the reading can and cannot see

Each start row now carries its engine (`engine`, `encoder`), its media kind
(`source`), whether it was a cold start or a resume (`start_kind`), and for a
rolling start the refusal that kept it off the index (`rolling_reason`,
`rolling_detail`). Rolling reasons exist only for starts made after that
change deployed; older rolling rows read `not recorded`.

| Still missing | Consequence |
|---|---|
| Session served by another node | A newly published session records the owner's chosen copy or encode engine on the ingress attempt. An earlier build or a replay without a local session event can still say only `session`. The encoder label, rolling reason and first playlist still need the local events. |
| Client milestones before create and after first playlist | the paired remainder includes client and network work without timing each phase |
| First-frame reports from the Linux player | all 15 Linux starts in the initial reading were unobserved |
| Reports for every Apple start | 13 of 47 native starts with a recorded publication had a pair in the latest reading |
| Exact index availability when the start was routed | current badge and historical reason can differ |
| Enforced fleet start-time budget | `--check` reports a path that got worse, not one that was always over 3 s |
