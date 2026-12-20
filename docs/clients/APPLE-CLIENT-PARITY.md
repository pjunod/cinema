# Apple client feature parity

**Status:** live · **Reconciled:** 2026-09-20

The web client remains plurx's reference viewer and administration surface.
The iOS/tvOS app should reach viewer parity without duplicating browser-only
server administration. This document records the boundary so “parity” means a
testable set of behaviors rather than a general impression.

The implementation history, deployment evidence, and resolved copied-Dolby-
Vision investigation are recorded in
[APPLE-NATIVE-SUBTITLES-HANDOFF.md](APPLE-NATIVE-SUBTITLES-HANDOFF.md).

> Status (2026-10-13): source is v0.11.0; the Apple build number is derived at
> build time by [`scripts/build-number`](../../scripts/build-number). Timer-only
> presentation stalls stay explicitly unknown and use one bounded same-recipe
> repair without a legacy quality-reduction ticket. The repair preserves the
> selected quality, HDR, tracks, offset, film position and pause intent; actual
> AVPlayer item failures retain their existing transport and compatibility
> ladders. Native text subtitles, the cinematic detail surface, truthful
> delivered-range badges, and app-managed offline viewing on iPhone/iPad have
> also landed.
>
> Per-build release notes live in
> [`apple-builds/`](../apple-builds/README.md). Builds through 78 are archived in
> [`history-through-build-78.md`](../apple-builds/history-through-build-78.md).
>
> The default-off `pgs-v1` overlay client is staged but is not a release claim
> until the server gate and physical matrix pass. Copied Dolby Vision was
> resolved on the physical Apple TV 2026-08-03; the historical `-12927`
> investigation is superseded by
> [APPLE-NATIVE-SUBTITLES-HANDOFF.md](APPLE-NATIVE-SUBTITLES-HANDOFF.md)'s
> resolved status. Repository evidence still says build 70 has not reached
> TestFlight and the deployment ledger still ends at server `787eaa6`, so
> publishing plus the broader real-hardware/offline matrix remain release
> gates.

**Continuous-quality acceptance (2026-10-13).** The corrective batch remains
under qualification. Preserve the earlier phone and TV partial campaigns and
failed deadlines; they do not prove the newly integrated tree. The public
initial-parking and loaded-window rendezvous correction compiles without unit
execution. Private QA capture retains real frame and wire ownership evidence;
its diagnostics are not production release claims. Full native Auto and
3 Mb/s down/recovery, independent optical/audio continuity, final adversarial
review and the external Fable checkpoint remain open. The canonical findings
and failure history are in
[CONTINUOUS-QUALITY-BUILD.md](../playback-control/CONTINUOUS-QUALITY-BUILD.md#10311-restored-verifier-and-native-first-switch-diagnosis--october-12)
and [the acceptance status](../playback-control/CONTINUOUS-QUALITY-STATUS.html).

**Display matching and audio-session implementation (2026-09-20).** Apple
build 175 restores the `AVPlayerLayer` behavior that `AVPlayerViewController`
normally supplies: the finite and Live TV players now apply the committed
asset's preferred display criteria to the active tvOS window when the viewer's
Match Content setting permits it, and clear the criteria on every teardown.
All three player stacks distinguish a system interruption from viewer pause,
keep stall recovery idle during the interruption, resume only when both iOS
and the retained viewer intent permit it, and turn loss of the old audio route
into a real pause. Simulator policy tests and iOS/tvOS compilation pass. The
physical HDMI observations for the Library-channel inline `VideoPlayer` and
fullscreen surface have **not** been made; the plan's Apple TV prompt remains
the required evidence, so this paragraph records implementation and the open
measurement rather than asserting that either surface switches modes.

## What parity means

- **P0 — correct playback.** A person can find a server, sign in once, browse,
  start a title, pause, seek, choose tracks, understand playback health, and
  finish an episode without switching to the web client.
- **P1 — daily-driver comfort.** Search, efficient subtitles, sync correction,
  adaptive quality, polished next/skip behavior, and Apple platform features.
- **P2 — breadth.** Offline media, playlists, advanced library controls, and
  accessibility/localization hardening.
- **Web-only administration.** Libraries, users, jobs, integrations, system
  diagnostics, and destructive server operations stay in the web app. Porting
  those would add two admin surfaces without improving living-room playback.

## Current matrix

| Area | Web client | iOS / tvOS now | Remaining work |
|---|---|---|---|
| Settings choice labels | Setting names remain visible beside values | tvOS uses a named, full-width menu row for Playback, Appearance and Live TV choices; iPhone/iPad retain native Form pickers | Physical Apple TV acceptance pending |
| Live TV delivery details | Source and delivered codecs appear separately | The preview and fullscreen overlay name the playback method from the server's start response: direct stream with no transcoding, audio transcoding, video transcoding, or both. Info separates copied/transcoded video and audio, output geometry, channel count, HLS packaging, and the reported video encoder. Missing delivery metadata displays “Playback method unavailable.” | Verify these labels on a physical Apple TV; simulator compilation and tests do not establish device playback |
| Server setup | Manual address | Bonjour `_plurx._tcp` first; manual fallback; port 32400; resolution runs on the main run loop and always returns or fails within its own deadline | Validate discovery on bare metal, host-network Docker, iPhone, and Apple TV; eventual `NWBrowser`/`NWConnection` migration (`NetService` is legacy) |
| Local-network permission | Browser permission model | Bonjour starts before auth; URL requests wait while the iOS prompt is open | Add UI that distinguishes Denied from multicast unavailable |
| Session | Local login and remembered token | Local login, silent reconnect, bearer token in the Keychain (`TokenVault.swift`) so a new build does not sign the viewer out | — |
| Home and browse | Hubs, libraries, hierarchy | Hubs, libraries, show → season → episode | Sorting, filters, denser iPad/tvOS layouts |
| Session | Local login and remembered token | Local login and silent reconnect; bearer in the Keychain; origin and token are written together, so changing servers cannot leave the previous server's credential on disk; a 401/403 on any request after bootstrap clears the token and returns to the login screen instead of printing "Server returned 401" on every screen | Verify Keychain behavior across device restore and app replacement |
| Home and browse | Hubs, libraries, hierarchy | Hubs, libraries, show → season → episode; in a season listing, artwork plays that episode while the copy opens its detail page on iOS/iPadOS, and tvOS keeps one focus target whose Select action plays; sort and watch-status filters, with containers classified from the server's `rollup`; hubs/libraries/Coming Soon fetched in parallel, shelves and library pages published as they arrive, spinner only over an empty screen, and a refresh on player dismissal and on `scenePhase == .active` | Denser iPad/tvOS layouts; a device pass on very large libraries |
| Books and ebooks | In-app EPUB plus external PDF handoff | iPhone/iPad read EPUB online/offline and PDF online; PDFKit uses exact-revision temporary bytes, page locators, local search, and explicit completion. tvOS exposes no text reader. | Physical VoiceOver and representative PDF/device acceptance; PDF offline remains external handoff |
| Search | Global search | Native API-backed search | Improve keyboard, history, and tvOS focus polish |
| Playback decision | Runtime caps, server delivery plan | Runtime VideoToolbox/display caps; executes `delivery`, including the `delivery.audio` a selection-aware `/decision` puts in the plan (§6) | Real-device codec/HDR matrix, especially Dolby Vision profiles |
| Transport | Play/pause, ±10, full seek | Explicit play/pause, ±10, full-film slider; on tvOS the progress bar is an ordinary focus stop until Select engages scrubbing, so left/right cross between the transport and option groups without seeking, engaged left/right step by ±10 seconds, and Select/Menu leave scrubbing. Up reaches a visible skip marker above the bar and is deliberately inert when none is present. Hidden controls retain the separate four-direction remote seek path. A seek inside the growing playlist's advertised window moves the item's own clock instantly (`seekRoute`, mapped through `media_origin_ms`, held 1.5 s off the live edge), while out-of-window targets reopen the session at the film position after a 350 ms coalescing pause so a press burst costs one create; a copy-HLS replacement that starts on the preceding keyframe seeks its newly attached item forward by the origin delta, preventing a short replay after stall recovery. A seek or track change issued during a stream change is queued and replayed once, last writer wins, instead of being dropped, and the predecessor item's supersession 404s no longer advance the recovery ladder mid-change. In a full-screen iOS window, the status bar and Home indicator stay while any player overlay is visible and retire after the last one leaves; windowed iPad status bars remain system-owned. | Device-verify in-window scrubs land without a spinner, out-of-window scrubs recover cleanly, iPad full-screen/Split View chrome, iPhone portrait/landscape, engage-to-scrub feel and hammered tvOS step-seeks during a quality change on a physical Siri Remote, and long transcodes |
| iOS Now Playing | Not applicable | Known duration, elapsed time, pause/play/seek commands, `isLiveStream = false` | Add artwork and series/episode metadata |
| Audio tracks | Select and restart when needed | Select and restart at the same position in the player; the detail screen also lists every track with language, codec, and channel layout, marks the server's `playback_defaults` pick, and lets a viewer choose one before pressing Play (§6) | Validate TrueHD/DTS fallback |
| Subtitles | Text WebVTT stays client-side; bitmap tracks burn in | SRT/SubRip/WebVTT use native HLS renditions, chosen by the server's `native` flag rather than a local codec guess; PGS can use the staged default-off `pgs-v1` overlay while VobSub, `mov_text`, styled ASS/SSA, and unrecognized overlay versions retain burn-in/refusal; the menu labels Overlay and Burn-in separately; automatic selection never starts a burn except a forced track (see §2); the detail screen lists every subtitle track with language, format, and Forced/SDH markers before playback and lets a viewer pick one — or Off — up front (§6) | Run [the physical acceptance procedure](APPLE-PGS-OVERLAY-ACCEPTANCE.md) on iPad Pro, then complete the separate iPhone and Apple TV rows |
| Quality | Auto adaptation, Original, explicit rungs | Server Auto plus explicit ladder rungs; a change that fails to create its session leaves the current stream playing. A sustained stall on a growing session now reopens *bound*: the create names the exact `previous_session_id` with `reopen_reason: "stall"` under one `request_id` minted for that stall, so the server answers one rung down and a transport replay returns that same persisted answer instead of stepping twice. Every create also states `quality_auto`, so the promise height a subtitle burn posts is not misread as a sticky manual pick. The ladder floor is bounded here, not on the server: two consecutive reopens that fail to buy a strictly lower rung end in the ordinary stall failure, and a minute of recovered film starts a fresh episode so one blip does not disable recovery for the rest of the title. Direct play, VOD, and offline recovery stay unbound, a stall ticket is dropped once a seek or track change has superseded the session it names, and a refused bound create (`400`) is retried once unbound under a fresh `request_id`. The server-truth delivery watchdog shares this arm, so a wedge the player never reported also names its predecessor and stops at the floor with the delivery-specific message. Two independent bounds now guard it and their order matters: the ladder floor is consulted first because the rolling automatic-reopen storm cap records a timestamp when it admits, and a reopen the floor refuses must not spend a rolling slot a later unrelated stall would then be missing. | Continuous adaptation and an honest Original option when compatible; device-verify the step-down and the floor bound on a physically starved link, including a stall the player itself never reports |
| Playback info | Mini, Standard, and Debug views with detailed source, output, network, encoder, and stall data | All three use compact typography and spacing. Mini keeps the picture visible; Standard retains the organized ten-foot tvOS Source/Playing/Server dashboard; Debug is bounded to the available canvas and groups every build, transport, player/access-log, and live server-session field into three columns on TV. Severity colors call out starvation, stalls, idle delivery, slow encoding, and unhealthy player state. Selected-subtitle route/state remains explicit (`PGS overlay · preparing`, ready overlay, unavailable, native WebVTT, or burned in). Sustained and self-recovered stalls reach the bounded server log with HLS session and per-item attempt identity, contiguous loaded runway, AVPlayer wait/buffer flags, access-log request/transfer counters, and the aged last successful server supply snapshot; live ingest replaces it with fresher session state when possible. Recovery TTFF is a separate attempt. | Add frame presentation rate where AVPlayer exposes it; validate correlated stall ingest on physical iPad |
| Playback surface | One `#ploading` element is loading, buffering, failure and prompt at once; 35 call sites paint it and none is told the surface it painted has gone stale | One `PlaybackSurfaceModel` on `PlayerController` replaces `failed`, `playbackError`, `playbackFailureTitle` and `playbackNotice`. Every writer raises a typed fault whose class the shared fixture picks; a blocking surface is only ever drawn over a player its recovery owner has already stopped, and presentation evidence from the periodic observer demotes one that disagrees with a moving picture, logging `surface_disagreement`. Playback debug carries the SURFACE section and the last sixteen faults. The reducer runs all 60 of `tests/playback/playback-surface-contract.json`'s ordered-event cases in `AppleClientTests` ([contract](PLAYBACK-SURFACE-CONTRACT.md)). One thing draws the progress pixel: the staged open is a `client_preparing` fault and `waitingToPlayAtSpecifiedRate` is a `media_waiting` fault, so `buffering` is reachable on this client and the legacy spinner flags are gone. A readiness deadline with a rung left raises row 14 by name; prepared-successor abandonment, a failed control exchange and an unanswered status poll raise `log_only` and draw nothing. A viewer who pauses under a wait retires it (`playback_requested`, ruled 2026-09-13), wired to `wantsPlayback` so the owner's own stop cannot. The notice strip draws the fault's own actions through the same button the full screen uses, so a `refused` change offers the Try again that re-issues it and a demoted fault keeps the recovery it was demoted with | The §6 simulator and device recipes, none of which has run; and row 14's proof is a source-shape pin rather than a behavioural one, because `retryAfterReadinessTimeout` is reachable only over a decoding player |
| Media badges | Source badges on detail pages; source-vs-delivered dynamic range in the player | Same shape: detail pages carry resolution/codec/dynamic range source-only; the player's chip dims and names what is actually being delivered (§5) | Extend the same mechanism to audio (Atmos → AAC) and resolution (4K → rung), each with its own truth table |
| Intro/credits | Manual and automatic skip | Manual marker button | P1: persisted auto-skip and next-episode handling for end credits |
| Autoplay and Up next | Next episode, then next season; default on. The Up next card at an episode's end: a 10 s countdown with autoplay on, or Almost ready, Not available yet and Waiting on the group with their reasons, Skip and Close | Same traversal and default. An online episode's natural end raises the same Up next card whatever the autoplay setting, which only decides whether its 10 s countdown runs; its states, lines and Skip come from the shared fixtures in `tests/contracts/binge/`, and it re-reads the plan and the episode every 30 s so Almost ready turns Ready when the file lands. Focus starts on the card's first action (Play now, or Close); on tvOS Back leaves the player as Close does | Episode artwork on the card; simulator and physical Apple TV walkthroughs of the card |
| Binge plans | The show strip (start, join, accept or decline, leave, end, pick up, take back an invitation), episode badges and Skip, the start and join cards, the Binging Home rail | The same screens on iPhone, iPad and Apple TV from the same fixtures and provisional copy: the strip on show and regular season pages, a badge with a symbol on each episode row, Skip beside an episode's watched controls (on tvOS in its More panel), the start and join cards as a sheet on iPhone and iPad and a remote-owned panel on Apple TV with focus moved in and returned to its opener, and the Binging rail after Next Up (with an Open to join card for each plan the owner opened, and Join instead of Ask to join on the strip for such a plan). Reads poll every 30 s only while the page is on screen and the app is in front; a failed read keeps what is shown; refusals appear in the card or the strip's own message line and are announced to VoiceOver | The owner's copy pass against the mockup; simulator and physical walkthroughs of each frame on iPhone and Apple TV |
| Audio sync | Persisted per-file ±ms correction | Missing | P1: expose the existing server offset endpoint and restart at position |
| Progress/Trakt | Periodic and final progress | Every 10 seconds, exit, and natural end | Verify app interruption/background transitions |
| PiP/AirPlay | Browser/platform dependent | Explicit iOS PiP control on the AVPlayer surface; source coverage proves unavailable AVKit and in-app-only PGS states remain tappable and explain themselves instead of becoming inert. The not-ready explanation clears after five seconds instead of pinning the player banner or iOS system chrome; an AVKit start failure is a `degraded` fault in the playback surface, so it shares that five-second banner and is cleared by the presenter rather than by the next PiP event (the surface contract's row 17). A physical non-PGS H.264/AAC baseline on iPhone Air (iOS 26.6) and iPad Pro 13-inch (M4, iPadOS 26.6) recorded `isSupported=true`, an attached controller, `isPossible=true`, the tap and start request, `isActive=true`, and clean return or stop. While a PGS application overlay is active, PiP and external playback are refused with a visible explanation because those outputs do not carry the sibling overlay layer, and the app never substitutes an SDR burn. | Confirm the documented PGS refusal on iPad Pro; add a dedicated AirPlay affordance and remote-device session tests for non-overlay playback |
| Offline/downloads | Missing | App-managed HLS packages on iPhone/iPad; durable background transfer, local-only playback, progress merge, quota/activity UI; `/private/var` and `/var` spellings of the same app container persist as one relaunch-safe asset path, and rejected locations leave a local diagnostic without exposing the path; hidden on tvOS | Physical background/process-death, airplane-mode, selected-subtitle, midpoint-seek, and removal-reconciliation matrix |
| Accessibility | Browser semantics and keyboard controls | SwiftUI labels and tvOS focus basics | P2: VoiceOver, Dynamic Type, Reduce Motion, contrast, and focus audit |

## Recommended sequence

### 1. Prove the P0 path on real hardware

Use the same movie that exposed the `LIVE` problem and verify all delivery
modes, not merely one compatible MP4:

1. Direct-play MP4: pause, lock-screen pause, full-film seek, progress.
2. Copy/remux MKV: same controls, HDR preserved, audio switch.
3. Transcode: full-film seek restarts correctly; stats show encoder speed and
   server-ahead reserve.
4. Text subtitle and PGS subtitle, which behave differently on purpose. A text
   track (SRT/SubRip/WebVTT) and Off apply **inside the running player** — no
   restart, no new session, no quality change, no video encoder — and the cues
   stay with the picture across a seek and a resume. The one restart is the
   first native selection on a file that was direct-playing, which enters a
   session once (§2); every selection after it is in place. A PGS track carrying
   recognized `overlay: "pgs-v1"` stays on the existing video item and draws
   positioned images without an encoder; without that capability it retains the
   legacy SDR burn or HDR refusal. Use
   [the iPad Pro procedure](APPLE-PGS-OVERLAY-ACCEPTANCE.md) to prove which path
   ran and whether HDR/Dolby Vision stayed unchanged.
5. Episode ending: next episode begins; season rollover begins the first episode
   of the next season; a finale stays stopped.

This is the release gate because simulator builds cannot validate hardware
decode, HDR, background Now Playing, multicast discovery, or a real Siri Remote.

### 2. Native subtitles, the session tradeoff, and who decides it

Implemented for SRT/SubRip/WebVTT. The server advertises those tracks as HLS
WebVTT renditions, including language, title, forced, default, and accessibility
metadata. AVPlayer selects and disables the renditions in place, so switching a
text track does not replace the player item, change quality, add an FFmpeg
subtitle filter, or encode video. Resume and seek offsets are reflected in the
rendition segment timeline.

PGS with recognized `overlay: "pgs-v1"` instead uses the staged application
overlay and never reopens or re-encodes video. PGS without that advertised
capability, VobSub, MP4 `mov_text`, and styled ASS/SSA retain the legacy reopen
and source-height burn on SDR; the client refuses that burn while HDR/Dolby
Vision is already being delivered. Those formats cannot be represented as
ordinary WebVTT without losing pixels, timing, or important styling, and the
server correctly refuses to publish them as text renditions.

Merely *containing* native text tracks no longer costs a file its direct play.
Until 2026-08-02 it did: any playable file with a text track opened through a
copy-HLS session even when its video could have used the raw direct URL, so
every such title paid for a segmenter session whether or not the viewer ever
opened the subtitle menu — and on the Bedroom Apple TV that path degrades
further, to a compatibility transcode, through the unresolved `-12927` failure.
Paul chose the alternative on 2026-08-02: stay on true direct play, and enter a
session at the moment a native subtitle is actually selected. The cost is one
reopen at that boundary, paid only by viewers who turn subtitles on, and every
selection after it is in place. Automatic selection cannot trigger it either —
it is constrained to native formats, so it can never start a burn on its own,
the single exception being a forced track, which burns at source height.
#### The session tradeoff is a setting, defaulting to today's behavior

**Decision, v0.2: make it changeable.** The tradeoff below is real in both
directions, so Settings → Subtitles → **Subtitle switching** decides it, and
its default is exactly what the app has always done.

| Setting | What a play does | What it costs |
|---|---|---|
| **Instant** (default) | Any file carrying an SRT/SubRip/WebVTT track opens through a copy-HLS session even when its video could have used the raw direct URL | A server session plus a segmenter for that title, on every play, where the web and Android clients serve raw bytes over an HTTP range request |
| **After a short pause** | The same file direct-plays, and rebuilds as a copy-HLS session at the same film position the first time a subtitle is chosen | One clean restart, and only for viewers who actually use subtitles |

The whole of the setting is one pure function,
`PlayerController.needsNativeSubtitleSession(hasNativeTextTrack:readiness:subtitlesInUse:)`;
`open()` reads nothing else about it. A file with *no* native text track
direct-plays under both settings — there is nothing a session could publish, so
a PGS or `mov_text` track can never cost a direct play.

*What Instant costs.* A session and a segmenter per play, and nothing else:
`copy: true` means the video is repackaged untouched, so resolution, HDR, Dolby
Vision, and bitrate are identical to direct play, and no encoder is attached.

*What Instant buys.* Every text track exists as an HLS rendition before the
viewer opens the subtitle menu, so turning subtitles on, switching between two
languages, and turning them off again are all AVPlayer media selections on the
item that is already playing. No reopen, no reseek, no black frame, no lost
buffer. Subtitles are most often reached for *mid-scene*, after a line was
missed — which is exactly when a restart is most expensive to the viewer. That
is why it remains the default.

*What the alternative gives back.* Most plays never open the subtitle menu at
all, and on those the server does no work: the Apple client behaves like the web
and Android clients and pulls raw bytes. The first selection takes the same
clean reopen a bitmap burn already takes, at `realPositionMs()`, so the film
resumes where it was.

Three rules keep the alternative from degrading into repeated restarts:

- The choice is read **once, when playback starts**. Changing it mid-film never
  rebuilds the stream under the person watching.
- A subtitle chosen automatically at cold start (the policy below) counts as
  in use, so an auto-applied track is visible from the first frame rather than
  after a restart.
- Once a text track has been asked for, the stream **keeps** its renditions for
  the rest of the title, including after subtitles are turned off again.
  Dropping back to direct play would be a second restart nobody asked for.

Both branches are pinned by
`testSubtitleReadinessDecidesWhetherAPlayInvolvesTheServerAtAll` and
`testFirstSubtitleChoiceDuringDirectPlayRebuildsTheStreamOnceAndNoMore`.

#### Which tracks can be a rendition: the server's `native`, not `text`

`SubTrackDto` carries two booleans that are easy to confuse. `text` is
`!is_bitmap_subtitle` — "there are characters in here". `native` is
`is_native_text_subtitle` (`subrip|srt|webvtt|vtt`) — "this can be an HLS WebVTT
rendition". They disagree on MP4 `mov_text` and on styled ASS/SSA, and the
server's segmenter enforces `native`: a non-native track is absent from the HLS
master, and an explicit pick of one is answered with 400.

The Apple client used to derive that answer locally from the codec string. It
now decodes `native` and prefers it, falling back to the local codec list only
against a server that does not send the field — one property,
`SubtitleTrack.isNativeHLS`, read by every site that asks "can this be a
rendition?": the master ordinal (`nativeSubtitleOrdinal`), the burn test
(`subtitleRequiresBurn`), the automatic-selection policy, the session guard
above, and the player-menu route label (`Overlay` for recognized `pgs-v1`,
`Burn-in` for the fallback).

**That native-classification change did not alter Apple playback**, and that is
worth stating plainly rather than claiming a fix that did not happen. The
client's hardcoded list and `is_native_text_subtitle` name the same four codecs,
so the shape that
motivated this — a 2160p WEB-DL MP4 with 23 `mov_text` streams, every one of
them `text` and none of them in the HLS master — was already routed to burn-in
by iOS/tvOS and already labelled "Burn-in" in the menu. The client that listed
those tracks as ordinary selectable text is the one reading `text`, not this
one.

What the change buys is that the two can never diverge. The client no longer
holds an opinion about a policy the server owns: if the segmenter ever learns to
convert `mov_text`, or the list is corrected, Apple follows without a client
release, and a track the server declines to publish can never shift the ordinal
a viewer's pick resolves to. That is the same reason this client executes
`delivery` rather than re-deriving policy from `method`.

#### The staged PGS overlay reports its actual path

Build 58 corrects the one remaining contradictory diagnostic. The playback-
info panel already separated `PGS overlay · preparing`, ready overlay,
unavailable overlay, native WebVTT, and burned-in subtitles, while its Method
and Dynamic range rows independently showed whether video stayed direct/remuxed
and HDR/Dolby Vision. The subtitle menu still appended `Burn-in` to every
non-WebVTT track, including a recognized `pgs-v1` overlay. It now appends
`Overlay` for that one protocol and keeps `Burn-in` for missing or unknown
overlay capabilities.

The output-mode limitation is deliberate. The custom `AVSynchronizedLayer` is
part of the in-app player and is not carried by Apple's system PiP or external-
playback video surfaces. With PGS active, the app blocks PiP and disables
external playback. If AirPlay is already active, selecting PGS is refused. Each
case shows the same explanation and leaves the existing HDR/Dolby Vision video
unchanged; neither silently starts a burn.

[APPLE-PGS-OVERLAY-ACCEPTANCE.md](APPLE-PGS-OVERLAY-ACCEPTANCE.md) names build
58, the operator-owned server gate/restart and TestFlight upload, the exact PGS
codec check, the diagnostic strings, 100/150 ms timing bounds, item-replacement
trigger or explicit `Not run`, and Yes/No PiP/AirPlay observations. A direct-
play title with one audio track cannot satisfy the replacement row merely by
seeking: the operator must choose another qualifying title with a second audio
track, because without the visible stream-change spinner no item replacement
was observed and the iPad slice remains incomplete. Until that physical matrix
is recorded, the client remains staged behind the server's default-off gate.

#### What automatic subtitle selection is allowed to do

Automatic (cold-start) selection never starts a burn — **except a forced track,
which may, always at source height**. The whole policy is one pure function,
`PlayerController.automaticSubtitleIndex`, and the carve-out is one line of it:

| Track shape (within the viewer's preferred language) | Cold start |
|---|---|
| Forced — disposition flag *or* "forced" in the title, any codec | apply; bitmap forced tracks are the one permitted automatic burn, at source height |
| Default-flagged and native text (SRT/SubRip/WebVTT) | apply through the free rendition path |
| Default-flagged but bitmap (PGS/VobSub), `mov_text`, or styled (ASS/SSA) | never automatic — explicit selection only |
| Merely the same language, unflagged | never automatic |

The rows that decline are the substance. Before this, a 4K HDR remux whose only
English subtitle track was a default-flagged PGS cold-started as a burn
transcode on every play: an encoder slot, H.264, and no HDR, for a track nobody
had asked for. Manual selection is untouched — a viewer who picks a PGS track
still gets a burn, at source height.

"Native text" in that table means `SubtitleTrack.isNativeHLS`, which prefers the
server's `native` flag — not the broader `text`. A default-flagged `mov_text`
track is text and would otherwise have been auto-applied to a rendition that does
not exist.

The cross-client implementation handoff is
[CLIENTS-REMEDIATION-PLAN.md](CLIENTS-REMEDIATION-PLAN.md), especially §5.4;
the session tradeoff above is its §6.4 — resolved by making it a setting rather
than by choosing for the viewer — and the selection table is its §3.1.

### 3. Add the remaining web playback controls

In order:

1. Persisted auto-skip for intro and credits markers.
2. Per-file audio-sync adjustment using the existing server endpoint.
3. Continuous Auto quality changes using the advertised ladder and measured
   delivery reserve.
4. Episode artwork on the Up next card (its countdown, states and Skip landed with binge plans).
5. Explicit PiP and AirPlay controls with session cleanup tests.

### 4. Fill discovery and browsing comfort gaps

Search, library sorting/filtering, and Keychain token storage are done. What
remains here is permission-denied guidance — a screen that distinguishes a
denied Local Network prompt from multicast simply being unavailable. Multicast
discovery must remain best-effort: Bonjour normally does not cross VLANs, guest
Wi-Fi, VPNs, or a Docker bridge, so manual setup remains a supported path rather
than an error screen.

Two browsing gaps closed with it, both about not lying while loading. Watch
filters now classify shows and seasons from the `rollup` the server attaches to
containers, because a container has no watch row of its own — before this,
"Watched" and "In progress" filtered a TV library to nothing and "Unwatched"
listed finished series. And first paint no longer waits on the last response:
hubs, libraries, and Coming Soon go out together, shelves and library pages
publish as they arrive, and the spinner is reserved for a screen that has never
held anything — so pull-to-refresh, leaving the player, and returning from the
background all refresh in place instead of blanking.

### Episode cards split on touch; tvOS keeps one focus target

On iPhone and iPad, the landscape artwork in a season listing is a Play action;
the title, metadata, and media badges below it are one separate Details action
that opens `Route.item`. VoiceOver receives those two labels separately, because
combining them would make the interaction depend on sighted hit testing again.
This changes those season shelves from the previous portrait `PosterCard` tiles
to 16:9 `EpisodeCard` tiles; the landscape layout is what gives artwork and copy
independent touch targets without changing every other poster shelf.

tvOS deliberately does not copy that split. The focus engine selects a card,
not a geometric half of one, so an episode card keeps its existing single lift
and Select starts playback. This trades the card's previous detail navigation
for the primary couch action instead of exposing two actions the Siri Remote
cannot aim at. The season header's Play action and each card both reach the
same `PlayContext` player cover; this is browse routing, not a second playback
policy.

### Show and season shelves remain reachable from the header

tvOS treats both halves of the show hierarchy boundary as directional focus
sections: the header actions and the non-empty child shelf below them. Pressing
Down from Play or the watch action therefore enters a show's seasons shelf, and
does the same from a season header into its episodes shelf. Pressing Up returns
to the header even when the viewer moved horizontally before leaving the shelf.
The same section wrapper covers every populated horizontal browse rail,
including Home's Coming Soon row, and the playable-detail hero above child
folders; neighboring vertical bands therefore do not reintroduce the asymmetric
focus boundary elsewhere. An empty `detail.children` still renders no shelf
because `MediaRow`'s pre-existing non-empty guard omits it; focus routing must
not hide an API or scan problem.

### 5. What the dynamic-range badge is allowed to claim

The player's HDR/DV chip used to be built from the source probe alone, which
made it a statement about the file rather than about the picture: a Dolby Vision
disc remux read `DV` while a forced 1080p rung was delivering tone-mapped SDR.
It now answers both questions at once, from three inputs and no more:

| Layer | Where it comes from |
|---|---|
| Source | `SourceSummary.hdr` / `hdr_format` — what the file carries |
| Delivered | `delivered_dynamic_range` on the decision, overridden by the same field on the HLS session response the moment a session attaches |
| Rendered | `AVPlayer.eligibleForHDRPlayback` — delivered HDR on an SDR display is rendered SDR |

The chip text always starts from the source grade, because that claim stays true
either way. When the rendered grade differs it dims to ~0.45 and appends an
arrow (`DV → HDR10`, `HDR → SDR`), with a spelled-out accessibility label
("Dolby Vision, playing as HDR10") and a matching "Dynamic range" row in the
playback-info panel carrying the server's own reason string.

**Eligibility is the whole of the local signal, deliberately.** AVFoundation
exposes nothing public about which HLS variant is active, so there is no honest
per-stream confirmation to add; `UIScreen.currentEDRHeadroom` and
`AVDisplayManager` are explicit non-goals in
[MEDIA-BADGES-PLAN.md](../streaming/MEDIA-BADGES-PLAN.md) §9. Eligibility is read at render
time rather than cached, so turning an Apple TV's Dolby Vision output off in
Settings changes the badge without relaunching the app.

The badge is a reporter. Nothing it computes reaches a decision, a capability
query, or a session request; the audio and resolution badges stay source-only in
this pass because their truth tables are not written yet. Detail pages stay
source-only by design — there is no session there to report a downgrade against.

### 6. Detail-screen track facts and the pre-play choice

The detail screen answers "does this have my audio and subtitles?" before
anything is played, and lets the viewer act on the answer. It renders the
server's shared track facts and nothing else — `audio_streams`,
`subtitle_streams`, and `playback_defaults` from item detail, exactly the
contract in [docs/CLIENTS.md](../CLIENTS.md) §1. No admin settings are fetched and
`select_tracks` is not reimplemented, which is what makes Apple, web, and
Android tell the same story about the same file.

**What is shown.** Two lists, audio and subtitles. Each row reads language,
format, and — for subtitles — its `Forced` and `SDH` markers, with SDH falling
back to a title sniff when the container carries no `hearing_impaired`
disposition. That sniff is the server's own list — `sdh`, `closed caption`,
`closed-caption`, `hard of hearing`, `non udenti`, matching
`subtitle_characteristics` in `crates/plurxd/src/http/hls.rs` — so a track
cannot read as SDH on the detail screen and not on the HLS rendition the same
server builds. A bare `cc` is deliberately absent: it is a substring of
ordinary words ("Tracce", "Piccadilly"), the same over-eager match the forced
sniff already avoids. The track `playback_defaults` selected is marked in each
list. A file with no subtitle tracks says so in a sentence rather than
presenting an empty box.

**All five language states, worded apart.** Under each list sits the plain
sentence for that side's `preferred_language_status`:

| Status | What the Apple client says |
|---|---|
| `selected` | "English audio is selected." / "English subtitles are on." |
| `available` | "English audio is here, but another track is selected." |
| `missing` | "No English subtitles." |
| `unknown` | "Can't tell whether there are English subtitles — some tracks carry no language tag." |
| `no_tracks` | "This file has no subtitle tracks." |

`unknown` is deliberately *not* `missing`. An untagged track means the server
declined to claim the preferred language is absent, so this client declines
too; an unrecognized future status decodes to `unknown` for the same reason.

**Choosing before Play.** Two menus sit beside the Play button. The choice is a
`PrePlaySelection` — an audio index, a subtitle index, or `-1` for Off — and it
travels to `/decision` as `audio=` and `subtitle=`. An unmade choice sends
neither parameter, so an ordinary play issues exactly the request it always did.

**Executing the plan as given.** The returned plan carries the audio: a remux
URL ends in `?audio=<index>` and both remux and transcode repeat it in
`delivery.audio` for the HLS session-create body, which is where this client
reads it (`PlayerController.sessionAudioIndex`, plan before policy default,
below a later in-player change). The client does not re-add the index itself and
does not assume the verdict survives a track change: selecting a track other
than the container's own default is never `direct`, and the server says so. A
pre-play choice is therefore *not* modelled as the in-player `audioOverride`,
which forces a copy session — overriding would downgrade delivery past what the
verdict states for a choice the server judged direct-playable. The subtitle
travels separately, in the session-create body, as it always has.

**One session, no restart.** The choice is known before the first `/decision`,
so the first `open()` already carries it: a native text pick enters the session
as `subtitle`, a bitmap pick as `subtitle_burn`. There is no start-then-restart
and no visible re-buffer to apply something decided before playback began.

**Disclosing the cost.** A bitmap or styled-text pick shows its burn-in warning
on the detail screen, before Play, at least as plainly as the in-player path
does after the fact. PGS is worded as "unless this server draws PGS subtitles as
an overlay": the `pgs-v1` flag rides on `/decision`'s tracks, which a detail
screen has not fetched, so the cost is disclosed without claiming a burn the
server may avoid. When `/decision` answers
`selection.subtitle_burn_in_blocked_by_hdr`, the HDR guard kept the existing
delivery and the burn did not happen — the client reports that honestly with the
existing HDR notice and leaves subtitles off rather than showing a checkmark
against a track nobody is seeing.

That flag is read **only when a subtitle choice actually traveled**. `/decision`
emits its `selection` block whenever *either* parameter was sent, and the flag
it carries is computed from the *policy* subtitle against the *source* dynamic
range — so on an audio-only request it describes a burn the server never
applied, since it only acts on one when `subtitle=` was sent. Honoring it there
would silently switch off a forced track that the no-choice path starts: an HDR
source tone-mapped to SDR, whose policy pick is forced PGS signs, would lose its
signs merely because the viewer chose a Japanese audio track. The client's own
never-start-a-burn veto, which reads the *delivered* range, is unchanged and
still governs automatic selection.

**Every affordance, every layout.** Play, Resume, and Start over all carry the
choice, on tvOS and on both iOS layouts. Start over builds its context through a
single shared constructor (`DetailView.startOverContext`) rather than one copy
per layout, because the compact iPhone copy is exactly where a hand-assembled
duplicate had dropped the selection while every other layout honored it.

**One playback only.** The selection is held on the detail screen beside the
file id it was made against, so it is discarded rather than spent when the file
changes; autoplay's next episode builds its own context and inherits nothing.
Nothing here writes the server's Playback defaults, and in-player audio and
subtitle switching behaves exactly as it did before.

## Live TV

iOS and tvOS play Live TV through the same bounded six-segment window every
other client uses ([PLAYBACK.md](../PLAYBACK.md)), with the platform differences
that matter:

- **Three television presentations, one player.** Apple TV defaults to Guide +
  preview and also offers Guide over picture and Channel browser from the Live
  TV toolbar and ordinary Settings. The local choice changes geometry only;
  channel, controller, guide state, and tuner session survive it. Fullscreen
  Guide is a temporary opaque panel and does not rewrite that preference.
- **Deterministic guide focus.** Programme widths remain proportional, time and
  channel headings stay pinned, empty rows remain tunable, and vertical moves
  retain the current UTC anchor across unequal programme durations. Root
  buttons own Select; the remote adapter is limited to root escape/transport,
  hidden-control reveal, and the guide moves that need custom routing.
- **Compact touch browsing.** Portrait Guide opens the selected channel's
  schedule with a remembered Grid option. Landscape and tablet sizes retain
  the grid without automatically forcing fullscreen on rotation.
- **Honest source metadata.** Optional dimensions, scan, channel count, layout,
  and observation time augment—not replace—the existing HD/SD and codec facts.
  Info separates Source from Playing and retains missing versus zero signal.

- **AVPlayer against the capability URL.** The playlist and segments carry the
  opaque capability and no account bearer, so the live item is constructed with
  the capability URL directly rather than through the authenticated asset path
  used for library titles.
- **Explicit live controls.** Channel selection, pause/resume, mute, fullscreen
  and stop are the whole surface. The finite-media controller is never invoked:
  no scrubber, no resume point, no progress write.
- **An app-wide uncertainty barrier.** The same allowlist rule the web and
  Android clients use — only a failure decided before a tuner can open clears
  the durable ownership marker — and it is app-wide, so switching profiles does
  not step around it. The marker persists before the POST and during playback
  and survives an app restart until a release is confirmed.
- **Runtime-only settings, split as on the web.** Settings → Live TV (both
  iOS and tvOS, one `NavigationLink` row like Developer's) holds the device
  address, saved configuration and its readiness check, programme guide
  readiness, recording and Library channels. Settings → Developer holds only
  the separate runtime enable, its prerequisites' current Met / Not met rows
  from `/live-tv/readiness` (advisory; none disables it), and the line saying what it waits on before it
  moves to Settings → Live TV. Both are present in every build. There is no compile-time switch that hides
  Live TV from a shipped app, and every mutation requires server-enforced
  administrator access plus an exact settings generation.

**Current issue #227 evidence:** iOS and tvOS compile at Apple build 129. The
focused Live TV tests are retained for the single final pre-merge run; no
physical Siri Remote walkthrough was available in this authoring session.

**Earlier proved baseline:** iOS and tvOS compile and their focused Live TV tests pass on each
simulator — 14 for the tuner contract, plus the guide reducers and the live
input table against their shared fixtures. The server side of Live TV is now proved
against a real HDHomeRun FLEX 4K over an antenna — see
[HDHOMERUN-LIVE-TV-STATUS.md](../features/HDHOMERUN-LIVE-TV-STATUS.md). **Not proved:**
playback on a physical iPhone or Apple TV against that tuner. The simulators do
not settle whether AVPlayer keeps a 4 s-segment live window on real hardware,
and nothing here settles whether the system picture-in-picture window survives
two minutes of backgrounding on a physical iPhone — that is
[LIVE-TV-GUIDE-AND-UI-PLAN.md](../features/LIVE-TV-GUIDE-AND-UI-PLAN.md) §8's
first physical check.

## Library channels

Build 129 adds the authenticated Library-channel contracts without merging
them into the HDHomeRun controller. iPhone and iPad can browse and favourite,
inspect a server-timed now/next guide, preview a recipe, search the existing
catalogue, include or exclude titles and shows, and create or replace a
personal channel in the three Content → Playback → Channel steps. An
administrator additionally sees shared visibility. Empty selection stays an
editable draft; it is never reinterpreted as the whole server.

Following uses AVPlayer against the dedicated finite-HLS channel session. A
monotone tune sequence drops late resolve/start work, the resolve RTT anchors a
server clock advanced by system uptime, and a 30-second refresh or programme
boundary re-resolves authoritatively. Startup performs one delayed catch-up
seek when it is more than two seconds behind, accounting for the media origin.
Pause means the schedule keeps moving; resume and Return resolve now. An early
player-ended event waits for the shared boundary instead of advancing the
channel early. Leaving the Library-channel surface ends following.

Following exposes no seek, marker, next-episode, or progress behavior. **Watch
from start** opens ordinary personal playback and **Return to channel** fences
that controller before resolving now again. The server also stores and
revalidates the purpose, so a client omission cannot turn following into a
history-producing session.

tvOS implements the three presentation preferences — Guide + preview, Guide
over picture, and Channel browser — with a persisted layout choice. Layout
changes do not replace the AVPlayer item. Creation/editing remains on iPhone,
iPad, and web as intended.

**Proved:** both iOS and tvOS schemes compile in Debug for their generic
simulator destinations. **Not proved:** physical two-device convergence,
Siri-Remote focused-versus-playing behavior, PiP/background transitions, and
the measured codec-boundary transition matrix. Those remain device evidence,
not claims inferred from compilation.

## Release gate

An Apple build is ready for broader TestFlight use when:

- both platform schemes build and their shared tests pass;
- the staged PGS path has the physical evidence required by
  [APPLE-PGS-OVERLAY-ACCEPTANCE.md](APPLE-PGS-OVERLAY-ACCEPTANCE.md), or remains
  explicitly default-off and unclaimed;
- the five real-hardware playback cases above pass on iPhone and Apple TV;
- a denied local-network permission produces an actionable screen and never a
  misleading “wrong password” message;
- lock-screen playback shows a duration and Pause, not `LIVE` and Stop;
- closing, seeking, changing tracks, and autoplay leave no orphan HLS session;
- all still-open P0 rows have an owner or are explicitly moved out of P0.
