# Cinema — Client Strategy & Platform Matrix

One server, several first-party players. Cinema ships a browser app that is also the admin UI, native Apple and Android apps, a Linux player for Dolby Vision, and a Raspberry Pi setup that turns a Pi 5 into server plus HDMI player. Hardware video decode is available on every path below; where a platform needs its own code, the reason is the platform, not performance. Platform facts about TV vendors were researched 2026-07 and have not been rechecked.

## 1. Platform matrix (December 2026)

What each first-party client is and what it supports today. The detailed, dated status of the two native apps is in [Apple client parity](clients/APPLE-CLIENT-PARITY.md) and [Android client parity](clients/ANDROID-CLIENT-PARITY.md); per-build notes are in the READMEs under [`clients/`](../clients/apple/README.md). Physical-device acceptance is often still open; those records say which rows are device-proven.

| Client | Source | Player | Layouts | Live TV + DVR | Offline | Books |
|---|---|---|---|---|---|---|
| **Web** (Chrome, Edge, Firefox, Safari; installable) | [`crates/plurxd/src/web/`](../crates/plurxd/src/web/), embedded in `plurxd` | MSE/HLS in an HTML5 `<video>`; split HLS by default with muxed fallback; Safari uses its native path | Classic, Catalog, Theater, Meridian, Marquee | Yes, with picture-in-picture where the browser allows | No | EPUB read; PDF and other formats open externally |
| **iPhone / iPad** | [`clients/apple/`](../clients/apple/README.md) (SwiftUI) | AVPlayer | Standard, Meridian, Marquee | Yes | Yes: app-managed HLS downloads | EPUB read online and offline; PDF read online |
| **Apple TV** (tvOS) | same source tree, second target | AVPlayer | Standard, Meridian, Marquee; Home Classic or Theater | Yes | No (hidden) | No reader |
| **Android phone / tablet / foldable** | [`clients/android/`](../clients/android/README.md) (Kotlin, Compose) | Media3 / ExoPlayer | Standard, Meridian, Marquee | Yes | Yes: Media3 downloads | EPUB read online and offline; PDF opens externally |
| **Android TV / Google TV** | same APK | Media3 / ExoPlayer | Standard, Meridian, Marquee, with TV top tabs | Yes | No (hidden) | No reader |
| **Linux player** | [`clients/linux-player/`](../clients/linux-player/README.md) (Python launcher) | the system mpv, with Cinema's Jellyfin FFmpeg runtime when installed | The web app's | No; started from the web app | No | No |
| **Raspberry Pi 5** | `deploy/pi-setup`, `deploy/pi-player` | Chromium on the Pi desktop, V4L2 hardware decode | The web app's | Through the web app | No | Through the web app |

- **Web** is the reference viewer and the only admin surface (Settings, Activity, Cluster, Maintenance). It is plain JavaScript type-checked with `checkJs`, served by the daemon, so it upgrades with the server. The five web layouts are chosen from the header's look menu and independent of theme; choosing another restores the same page and playback.
- **Apple** is one source tree and two targets, driven by `xcodegen`. There is no native macOS viewer app; on a Mac use the web app. macOS appears only on the server side (the installer in [`deploy/macos/`](../deploy/macos/README.md) and the menu-bar tray in [`clients/server-tray/macos/`](../clients/server-tray/macos/)).
- **Android** is one adaptive APK. Foldables are handled from the window and hinge, never the device model: a tabletop player, an episode panel beside the controls when open flat, and separate clamshell layouts ([record](clients/ANDROID-FOLDABLES.md)). Settings → Help → **Setup check** guides a speaker and picture check with the Linux player's clips, and keeps the answers on the device. Televisions deliberately omit offline controls and the reader.
- **Linux player** exists for Dolby Vision, including Profile 7 FEL, that a Linux browser cannot show. When Settings → Playback → *Dolby Vision playback on Linux* names it, a cold Play in a Linux browser hands off through a one-time `plurx-player://` code. **Cinema Setup** guides a speaker and picture check. It is packaged for Debian and Ubuntu (the APT publishing pipeline is still being qualified); browsing stays in the web app. Release and physical acceptance are tracked in [its ledger](clients/LINUX-PLAYER-CINEMA-UI.md).
- **Raspberry Pi 5** runs the same server and the same web player on the HDMI display from one `make pi-setup`. Bounded physical acceptance passed for direct 1080p Main10, a software-transcode family and GPU tone mapping; sustained real-time throughput, HDR HDMI output and Dolby Vision output are not established ([status](clients/RASPBERRY-PI-STATUS.md), [installation](clients/RASPBERRY-PI-INSTALLATION.md)).
- **Desktop CEC remote** ([`clients/desktop-remote/`](../clients/desktop-remote/README.md)): a Chromium extension and native-messaging host that deliver TV-remote input to one bound Cinema tab. Source and injected-protocol tests are built; physical acceptance, libCEC interoperability and packaging remain open.
- **Not built:** Samsung Tizen, LG webOS and Roku. Nothing for them is in the repository; §2 keeps the platform research. Fire TV *Android* devices run the Android app; Vega OS, Vidaa/Hisense and Vizio are explicit non-targets.

Common to every first-party client: the native API as [API.md](API.md) specifies it and `tests/contracts/native-api.json` pins it (there is no OpenAPI document and no generated types, see API.md §23), the device-profile definitions, one design language, and the [player input contract](clients/PLAYER-INPUT-CONTRACT.md). Each player maps platform events through one adapter into the same state and input routing table; its playback-info panel follows the shared field list. Apple, Android, the web and Linux each report what the device and its audio output can play, and the server picks the delivery ([PLAYBACK.md](PLAYBACK.md)).

### Shared track facts — clients render the server's answer

The shared contract for every first-party detail screen is the per-file
`audio_streams`, `subtitle_streams`, and `playback_defaults` fields from the
native item-detail API. `playback_defaults.audio` and `.subtitle` each carry the
selected stream index, the preferred language code, and one status:

| Status | What the client says |
|---|---|
| `selected` | The preferred language exists and this track is the server default. |
| `available` | The preferred language exists, but policy selected another track or Off. |
| `missing` | Tracks exist, but none matches the preferred language. |
| `unknown` | At least one track has no language tag, so absence of the preferred language cannot be claimed. |
| `no_tracks` | This file has no tracks of that kind; for subtitles, say so plainly. |

Clients mark the selected indices and render the status; they do not fetch
admin settings or reimplement `select_tracks`. That boundary matters for anime:
the server can select Japanese original audio while reporting an available
English dub, and every platform must tell the same story.

A pre-play choice goes back to `/decision` as `audio=<index>` and
`subtitle=<index>` (`-1` is Off). The client executes the returned delivery
plan **as given** — it does not add the selected audio index itself. The plan
already carries it: a remux plan's `url` ends in `?audio=<index>`, and remux
and transcode plans repeat it in `delivery.audio` for the HLS session-create
body. **The plan carries the audio selection only.** A selected subtitle is not
in it and must not be looked for there: a burn-in travels in the HLS
session-create body as `subtitle_burn`, and a text track is fetched as a sidecar
(`/files/{id}/subs/{index}`) and applied by the client itself. A client that
reuses a bare `/stream.mp4` instead gets the server's
language default, not the viewer's choice. Selecting a track other than the
container's own default also means the plan will not be `direct` — the raw
file has no audio selector — so a client must not assume its verdict is stable
across a track change. For bitmap tracks it reads
`selection.subtitle_requires_burn_in` before
presenting the cost; text tracks still use the existing `native` flag because
ASS/SSA and `mov_text` require a burn on native HLS even though the server can
extract them as sidecars. A true
`selection.subtitle_burn_in_blocked_by_hdr` means the existing HDR guard kept
the current HDR delivery instead of replacing it with SDR. The guard follows
the delivered plan, so an HDR source already being tone-mapped for an SDR
display may still carry its forced bitmap subtitle. Apple and Android state
that context on session creation with `subtitle_burn_sdr: true`; absence
remains a fail-closed old-client request. The choice belongs to one playback
only; no client writes Playback defaults as a side effect.

`selection.subtitle_requires_burn_in` describes the *server's plan*, and it is
false when the PGS application overlay is enabled — a delivery only the native
clients implement. A client without that route (the web player) must still burn
such a track, so it honours whichever of the two authorities says a burn is
needed. Following the plan there would start a stream that cannot show the
chosen track and replace it a moment later, which is exactly the re-buffer a
pre-play choice exists to avoid.

The server contract is shipped, and the **web**, **Apple**, and **Android**
clients render it: the item detail screen lists both track sets with the
selected one marked, and offers pre-play Audio and Subtitles pickers whose
choice reaches `/decision` and the first session open. Apple states a bitmap
track's burn-in cost on the detail screen, and words PGS as a possibility
rather than a certainty because the `pgs-v1` overlay flag rides on
`/decision`'s tracks, which a detail screen has not fetched. Android prices the
same track from a selection-aware `/decision` preflight, so it reads that flag
and states the cost outright; a preflight that fails claims nothing and leaves
the disclosure to the in-player path.

The web info page keeps each layout's poster and backdrop above a two-column
preparation section: processing state on the left, this-playback choices and
file facts on the right. It reads `/files/{id}/preparation` separately from
track selection. Refresh joins the existing detail-page timer, runs only while
recorded jobs are active, pauses in hidden tabs, and preserves selector values
and the subtitle disclosure's keyboard focus. A failed read replaces stale green
status with an unavailable message and a manual refresh action. Optional work
is separate from core preparation and never gates the play button.

**Clustered activity compatibility** — `GET /api/v1/activity/detail` keeps
`sessions` as the exact node-local HLS array native clients already decode.
Cross-node direct, remux, HLS-copy, and transcode rows live in the additive
`deliveries` superset. In cluster responses each delivery adds the stable
`node_id`, and the additive `activity_nodes` array records which voters
answered or failed. An **admin** read additionally carries `node_hostnames`, a
`{node_id: short hostname}` object covering the roster — present even when
empty, so its absence means the reader may not see machine names rather than
that the roster named nobody. It is admin-only because `GET
/api/v1/cluster/nodes` is; a household member keeps the node id. Consumers must
treat a missing name as normal and fall back to the id. Remote rows
deliberately have no session capability and cannot be stopped through this read
surface. SQLite and peerless responses omit the clustered-only fields, so
existing native decoders retain their original wire shape and behavior.

**AI subtitles** — the server makes them and every client shows them like any
other text track. Which node and engine did the work is the server's business
([speech on the GPU](server/SUBTITLE-GENERATION-OPERATIONS.md#speech-on-the-gpu)).
Separately, iPhone, iPad and Apple TV (iOS and tvOS 26) and Android 14 or newer
can caption a film on the device when no stored track fits. Those captions are
never uploaded or kept, only cover the spoken language, and have not yet been
run on a real device. The web player has no such path
([captions on the device](features/DEVICE-CAPTIONS.md)).

## 2. Per-platform notes

Notes on what each platform's player can and cannot do, and why the server delivers what it does. Platforms marked *not built* have no code here; their notes are the constraints a port would meet.

**Web** — MSE playback of direct, remuxed and HLS fMP4, with capability probing through the `MediaCapabilities` API feeding the decision engine. Compatible browsers request split HLS (separate video and audio renditions) by default and fall back to muxed. Safari chooses its path from the prepared stream's format and plays Dolby Vision enhancement upgrades natively; Firefox's video HDR support is recognized. HDR in browsers is inconsistent, so the profile system, not the browser's claims, decides: a tone-mapped stream when the browser cannot attest HDR output. Playback info is a set of pages (Overview, Picture, Audio and subtitles, Playback health, Live TV, Diagnostics) that docks beside a wide player.

**Samsung Tizen** — *Not built.* A web app (HTML5/JS is the official app model through Tizen 10) would reuse the web client. MSE caveat: H.264 over MSE caps at 1080p, so 4K needs HEVC/AV1. **No Samsung TV supports Dolby Vision** (HDR10/HDR10+ house), so DV files would serve the HDR10 base layer (P8) or tone-map (P5). 2024+ sets dropped DTS decode, which the audio policy handles. Private install is the fussiest: Developer Mode binds to your PC's IP, the distributor certificate must embed each TV's DUID, certificates last about a year, and firmware updates have wiped sideloaded apps.

**LG webOS** — *Not built.* A web app on Chromium (webOS 24 is Chromium 108, webOS 26 is 132; older sets run 79/87, which is the floor a port must budget for). Solid HEVC/AV1 4K decode and MKV container support. Dolby Vision from web apps: P5 mostly works, P8 is flaky and often falls back silently, so HDR10 is the reliable path and DV best-effort per profile. A Developer Mode session lasts 1000 hours and is renewable; a lapse uninstalls dev apps.

**Apple (iOS + tvOS)** — AVPlayer does not do MKV, and Cinema does not fight it: the server's on-the-fly remux to fMP4/HLS (`-c copy`) delivers the same streams AVPlayer takes, with no video re-encode. DV P5 is the reliable profile; Apple TV never bitstreams TrueHD, so the profile routes TrueHD to (E)AC3 or LPCM, and Blu-ray TrueHD tracks play their built-in AC-3 copy untouched. The apps report the audio route as decode evidence and replace the session, keeping position and tracks, when the output changes. iOS and tvOS can send a viewer-selected HDR display peak. Text subtitles use native HLS renditions; PGS can use the default-off `pgs-v1` overlay, which has not been released. Distribution needs the Apple Developer program; TestFlight builds last 90 days. **The implementation lives in [`clients/apple/`](../clients/apple/README.md)**: one SwiftUI/AVPlayer source tree, two targets, wired to the runtime-caps → `/decision` flow. `xcodegen generate` builds both. iPhone and iPad also use `AVAssetDownloadURLSession` for app-managed background offline downloads of server-prepared HLS; the action stays hidden on tvOS. The playback info panel is an Overview with Picture, Audio, Playback health, Live TV and Diagnostics pages comparing the source with what the server sends.

On Apple TV, backgrounding the on-demand player (including automatic sleep while paused) closes playback and hands the last position back to the title screen. Waking returns there; Resume opens a fresh stream. Temporary inactive states such as system controls keep the player attached.

**Android/Google TV** — Media3/ExoPlayer direct-plays MKV natively; HEVC/AV1/DV ride device decoders (Shield and 2019+ Sonys are fine; Media3's dav1d module covers AV1-less SoCs). The decoder probe covers Dolby Vision profiles 4, 5, 7 and 8 and the active audio route, so a Shield feeding a receiver keeps lossless TrueHD, and the claim is recomputed when HDMI changes. Dolby Vision FEL enhancement upgrades are prepared by the server and handed off on supported devices. Sideloading via adb/APK stays trivial and the Play listing is not flagged incompatible with Google TV. Sony's current lineup is all Google TV, so this app is the Sony story. **The native viewer lives in [`clients/android/`](../clients/android/README.md)**: one adaptive Compose APK for phones, tablets, foldables, Android TV and Google TV, with browse, search, photos, books, Live TV and DVR, the same layouts and themes as the web, and the full runtime-caps → `/decision` playback flow. Run `./gradlew :app:assembleDebug` to build it.

Phones and tablets also use Media3's `DownloadService`, a non-evicting app-private cache, and a cache-only player for offline viewing. Android TV and Google TV deliberately hide offline controls; a television is expected to remain attached to the server and keeps the existing streaming path.

**Native EPUB reading** — iPhone/iPad and Android phone/tablet use their native
detail/navigation shells around the same bounded web publication core as the
browser. SwiftUI presents an ephemeral `WKWebView`; Compose presents a locked
down `WebView`. Each loads only the saved Cinema origin, hands the login token
directly into JavaScript memory, and permits subsequent navigation only to
that origin's root, bundled assets, and one publication capability. Neither
bridge offers JavaScript a token getter. Closing waits for the locator save,
destroys the publication session, clears JavaScript authority, and returns to
detail; profile loss dismisses the reader. tvOS and Google TV compile the
shared models but never expose **Read**. iPhone, iPad, and Android phone/tablet
also keep a profile/revision-scoped original EPUB in app-private storage. A
bounded declared-resource cache is published beside it with one atomic rename.
Apple serves it through a private same-origin WebKit scheme and blocks HTTP(S)
at WebKit's loader boundary; Android serves it through a synthetic HTTPS origin
whose shell and publication requests are all intercepted locally. Neither
offline WebView contains a bearer or usable network origin. Reading positions
remain local while disconnected and only the newest dated locator for the
exact edition is replayed after reconnect. Television clients remain
intentionally excluded; the physical airplane-mode/reconnect device matrix
remains an explicit, unclaimed release check.

**Native PDF reading** — iPhone and iPad use PDFKit for online PDFs. Cinema
downloads the authenticated original into an app-private temporary directory,
requires its byte count to match the server's exact size/mtime revision, and
removes it when the reader closes. Page locators use the shared reading-state
API, local search stays on the device, and password-protected or
accessibility-restricted documents fail closed. PDF offline reading, web,
Android, and television remain external handoff surfaces.

**Ebook format actions** come from the server's per-file reader registry, not
from whatever extension a client happens to recognize. **Read** means Cinema
owns a renderer and locator on that surface. **Open in…** means Cinema serves
the authenticated original to an external handler. An em dash means Cinema
offers neither action there. The offline column names app-managed, airplane-
mode reading; it does not count a third-party app retaining an exported copy.

<!-- reader-support:start -->
| Format | Web online | Apple online / offline | Android online / offline | Television |
|---|---|---|---|---|
| EPUB | Read | Read / Read | Read / Read | — |
| PDF | Open in… | Read / — | Open in… / — | — |
| MOBI | Open in… | Open in… / — | Open in… / — | — |
| AZW / AZW3 | Open in… | Open in… / — | Open in… / — | — |
| FB2 | Open in… | Open in… / — | Open in… / — | — |
| CBZ | Open in… | Open in… / — | Open in… / — | — |
| CBR | Open in… | Open in… / — | Open in… / — | — |
<!-- reader-support:end -->

The daemon contract-tests this table against the same registry serialized on
each file DTO. A newly detected format therefore remains **Open in…** until a
renderer change updates the registry and its platform acceptance evidence.

Book cards and details consume Cinema's durable author and exact related-
edition fields. iPhone/iPad and Android phone/tablet show author beneath the
title and an **Other editions** rail only when the server returns items with
the same explicit work key. Clients do not perform title/author matching or
fetch provider covers themselves; server-cached artwork remains the single
image boundary.

**Native stall recovery contract** — The server accepts a bound
`previous_session_id` plus `reopen_reason: "stall"` and returns its normalized
`height` under the attempt's `request_id`. That wire is additive and available
to both native codebases. **Apple and Android have adopted it.** Android sends
`quality_auto: true` when an Auto viewer's otherwise-copyable subtitle burn-in
posts a source-height promise. A burn on a plan that already needed video
transcoding posts no height and leaves the encoder-aware Auto rung to the
server. Android stops after three consecutive bound reopens that do not
resolve to a strictly lower rung. A user-initiated seek, quality change, or
track change resets that budget and invalidates the stall request.

Two obligations come with adopting it. A client that posts a *promise* height —
the source height an otherwise-copyable subtitle burn or Quality = Original
sends — while the viewer is on Auto must also send `quality_auto: true`, or the
server reads that height as a sticky manual pick and never steps the session
down. The retry budget at the ladder floor belongs to the client: the server
repeats the floor rung indefinitely and raises no terminal error of its own,
by design.

Apple's shape of both, in `PlayerController`, is the reference contract.
`quality_auto` goes on *every* create as the viewer's own answer
(`selectedHeight == nil`), never inferred from whether a height happened to be
posted. `StallReopenBudget` counts consecutive bound reopens that failed to
resolve a strictly lower rung and stops after two — deliberately independent of
the five-seconds-of-progress rearm, because a link starved at the floor stalls,
reopens, briefly plays, and stalls again forever otherwise. It bounds one
starvation episode rather than the whole title: a minute of recovered film
clears it, so a blip ten minutes in does not leave the remaining hour with no
automatic recovery. A height the server
could not state — `0` for a remux of an unprobed source, or absent from an
older server — is read as *no step down* and spends budget rather than
resetting it. One stall mints one `request_id` and carries it through every
replay of that recovery, and a bound create refused with `400` is re-posted
once unbound under a fresh identity, because a claim that was normalized before
a retryable failure replays as `invalid stall reopen` for the original id.

**Roku** — *Not built.* The hardest constraints: SceneGraph Video node only (no custom demux or decoders). Envelope: HLS/DASH preferred; HEVC 4K@40Mbps, **AVC capped 1080p/10Mbps**, AV1 on newer devices (DASH-only); DV/HDR10+ depend on device tier; AC3/EAC3/DTS are passthrough-only with an AAC stereo fallback track required; subtitles TTML/WebVTT/SRT only, so **PGS/VobSub must burn in server-side**. Cinema's remux/transcode pipeline would make Roku a well-behaved HLS client. Distribution: private channels are gone (since 2022), dev mode sideloads exactly one app, and beta channels last 120 days and 20 users.

**Linux and Raspberry Pi** — The Linux player exists because a Linux browser cannot show Dolby Vision. It is a small launcher around the system mpv (with Cinema's Jellyfin FFmpeg libraries when the companion package is installed), so it renders what the server prepares, including Profile 7 FEL, and keeps E-AC-3 audio in sync through enhanced HDR10 picture switches. The Pi 5 path uses the browser's V4L2 hardware decode and the server's software or GPU tone mapping; see the matrix above for what is and is not proven.

**Explicit non-targets (2026):** Fire TV's Vega OS devices (no sideloading at all; Android Fire TVs still work with the Android app), Vidaa/Hisense and Vizio (no private install path), a native macOS or Windows viewer (use the web app), and Titan OS (a web-app platform; a port candidate only if it ever opens self-serve).

### One cluster is one server

The Apple and Android apps show a cluster as one row and save the cluster, not a node.

- **Sign-in** works through any of its nodes. The token goes only to the address the person signed in to, or to one that answered with the saved cluster id since the app started.
- **Failover:** a read that cannot connect moves to another verified node. A write is never sent twice. An open stream keeps the app on its node, and media fails over by its own route.
- **HTTPS:** a server saved over HTTPS is never recovered over HTTP.
- **Choosing a node** is offered only while the server shows its nodes. It pins the app to that node, with no failover.

The web app has no node list. It uses the server's public address when one is set, and its header names the node that served the page. The operator's side is in [CLUSTER-IDENTITY-OPERATIONS.md](cluster/CLUSTER-IDENTITY-OPERATIONS.md); the details per app are in the [Apple](../clients/apple/README.md) and [Android](../clients/android/README.md) READMEs.

## 3. Third-party Plex clients — compatibility tiers

The founding assumption "point Infuse at Cinema" turned out to be **false** (verified 2026-07): Infuse (like VidHub, Symfonium, and all official Plex apps) requires plex.tv sign-in and has no manual-server option for Plex sources (open feature request since 2020). What actually works with a direct connection, and what it costs:

| Tier | Clients | What they need | Status |
|---|---|---|---|
| **1 — direct connect** | Composite for Kodi (best reference client), PlexKodiConnect, python-plexapi tools, Home Assistant | PMS HTTP API subset + GDM discovery + token or LAN-whitelist auth | **Built** (`plurx-compat-plex`, GDM responder on the LAN); validated end to end with python-plexapi. REQ-PLEX-1 |
| **2 — plex.tv-dependent** | Infuse, VidHub, Symfonium, official Plex apps | Emulating plex.tv itself (PIN link flow, `/api/v2/resources`) **plus DNS redirection of plex.tv on the client's network** | **Deferred.** Fragile (Plex controls both ends and ships breaking auth changes), adversarial posture, and Plex's 2025–26 remote-streaming enforcement makes their client behavior a moving target |
| **3 — Jellyfin-compat (built, off by default)** | Infuse 8.5.6 and Jellyfin for Android TV 0.19.10 (the two pinned clients); other Jellyfin clients untested | A Jellyfin-compatible façade at `/jellyfin` alongside the Plex one — **Infuse supports direct manual connections for Jellyfin servers** | Built and experimental, behind Settings → Integrations → *Allow Jellyfin clients*. Sign-in, movie/TV browsing, direct play, native VOD over HLS, sidecar subtitles and watch state. Physical qualification on both clients is still open. Contract and evidence: [JELLYFIN-COMPATIBILITY-BUILD.md](clients/JELLYFIN-COMPATIBILITY-BUILD.md), [status](clients/JELLYFIN-COMPATIBILITY-STATUS.md) |
| Dead | MrMC | — | Project abandoned |

Tier 1 is honest old-Plex compatibility: a Kodi box or the `plexapi` ecosystem sees Cinema as a Plex server on the LAN with zero cloud anywhere. A cluster appears as one such server, or as its nodes when an admin shows them; no real Kodi has been tested against the single server yet. Tier 3 turned "emulate a hostile cloud" into "implement a documented open API" and is built for two named clients; connect with `http://<voter>:32400/jellyfin` (see [OPERATIONS.md](OPERATIONS.md#jellyfin-client-compatibility)).

## 4. Living-room coverage today

| Screen | Use |
|---|---|
| Apple TV | Cinema for tvOS; Kodi/Composite (Tier 1) as an alternative |
| Sony, Nvidia Shield, Google TV, Android Fire TV | Cinema for Android TV |
| Samsung, LG | The TV's own browser is the only route; there is no Cinema app |
| Roku | No Cinema route |
| A Linux or Raspberry Pi box on HDMI | The web app, or the Linux player for Dolby Vision |
| Phones and tablets | Cinema for iPhone/iPad and for Android; the web app on anything else |

The original plan sequenced web, then Android TV, tvOS, the Tizen/webOS ports and Roku. The first three shipped; the TV web ports and Roku have not started and are not in [the backlog](features/PROJECT-BACKLOG.md) as scheduled work.

## Quiet library pages

The web app's five layouts are Classic, Catalog, Theater, Meridian and Marquee.
Classic, Catalog and Theater retain their original web Home compositions.
Meridian and Marquee are also available on Apple and Android, beside Standard,
which is the native original (see the matrix). Native Home also uses its original featured cards, media shelves and platform
navigation. Apple TV retains its shared card-clipping repairs and defaults to
**Classic**, the existing media shelves. Settings → Appearance → Home layout
also offers **Theater**: a wide backdrop, title, synopsis, Play/Resume and
Details above the same shelves. The choice persists on the device, independently
of theme, library grouping and Live TV layout. Theater features the first video
in Continue Watching, falling back to the first recently added video; books,
photos and show/season containers stay on their shelves. A featured Continue
Watching title is omitted from that shelf only while Theater is selected.
Global Recently added excludes DVR libraries before the server limit. The
[revision record](clients/CALM-LIBRARY-PAGES.md) records the web Home restoration
and the Apple and Android restoration, and the web item page's return to its
original per-layout body. Native item pages show source quality/container badges
and English track availability above an open Media section; their long audio
and subtitle lists are collapsed, searchable, and show six matches before Show all.
