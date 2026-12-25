# plurx for Android

A native **Kotlin / Jetpack Compose** client for
[plurx](../../README.md) that runs from one APK across **phones, tablets,
foldables, and Android TV / Google TV** (Sony, Nvidia Shield, Android-based
Fire TV, Chromecast with Google TV, etc.).

Playback is **Media3 / ExoPlayer**, so this is the client that direct-plays what the
browser can't: Matroska (`.mkv`) containers, TS, and HEVC / AV1 / DTS / TrueHD wherever the
device's decoders support them. The app probes those decoders at runtime and hands the
result to the server's `/decision` endpoint, so the server only transcodes what *this*
hardware genuinely can't play — everything else streams the original file untouched.

The probe covers three things a device knows and a server can't guess: which
video and audio codecs decode here, which **Dolby Vision** profiles the decoder
delivers on a panel that shows them (4, 5, 7, and 8; Profile 7 only from an
exact `DvheDtb` decoder enumeration), and what
the **active audio route** takes as a bitstream. That last one is why a Shield
feeding an AVR keeps lossless TrueHD instead of a 256 kb/s AAC downmix: the box
has no TrueHD decoder, the receiver does, and the claim follows the route. It is
recomputed on every decision, because unplugging HDMI changes the answer.

> Status: **v0.12.0**; the build number is derived at build time by
> [`scripts/build-number`](../../scripts/build-number). A prepared quality
> switch the viewer asked for is recorded as presented, so a later
> replacement plan does not reopen it.
>
> Shared Dolby Vision titles ask to keep
> Dolby Vision just as local titles do.
>
> Build `209` — custom tags: Home follows the reader's order with custom tag rows,
> and movies and shows have a Tags checklist.
>
> Build `208` — prepared Dolby Vision handoffs retain
> the executing choice and film position after optional Auto failures, and
> the control playhead stays in title time for streams that began mid-title.
>
> Build `206` — the ebook reader accepts the same supported server origins as the session.
>
> Build `205` — direct Dolby Vision playback receives the
> original-file enhancement report, and playback controls show when Cinema is
> tone mapping. Native `DYN` requires a selected Dolby Vision decoder on a Dolby
> Vision display; pending or fallback playback explains why it is inactive.
> Server tone mapping requires current processing evidence and is shown
> separately from native Dolby Vision. Physical Lenovo verification remains open.
>
> Build `203` — the rendezvous never precedes a prepared
> successor's own start, so a processed upgrade staged at the window its trial
> already produced is met where it begins. Build 203 changes only the version
> code so Google Play can deliver a fresh install to existing testers.
>
> Build `199` — a prepared successor primes and serves
> untunneled, so a Dolby Vision-enhanced upgrade no longer takes the
> television's hardware A/V sync from the player on screen.
>
> Build `197` — releases builds 195–196 through the
> internal-testing channel: no app change; the channel's release guard needs a
> version commit after the last Android source change.
>
> Build `196` — Playback Info shows the server's
> real reason a Dolby Vision enhancement was skipped or is still qualifying.
>
> Build `195` — the HEVC decoder envelope is the one
> Media3's own decoder selector reports, rather than a re-derivation of it.
>
> Build `194` — the HEVC decoder envelope stops at the
> vendor's declared performance points, the bound Media3's decoder selector
> applies, so the hvc1 probe holds and processed Dolby Vision (HDR10-E) can
> upgrade playback on decoders such as the Google TV Streamer's.
>
> Build `193` — a prepared switch hands MediaSession the successor only
> after its decoded frame and reports its seam (`prepared_seam`) with decoder-counter frame
> and audio-underrun evidence, once per commit that began, with whether an ordinary reopen
> actually ran in its window; a create refusal no retry can outlive
> (`transcode_height_unavailable`, `transcode_scratch_exhausted`, `replacement_expired`) ends the
> start on its own surface row, and `media_session_overloaded` is retried; every session create tells the server what its start
> sequence has left (`X-Plurx-Startup-Remaining-Ms`); media waits retire with their settled
> or superseded destination intent, matching the shared playback-surface contract. Native qualification
> is tracked in PR #1378; physical acceptance remains open.
>
> Build `188` — progressive captions discover stopped operations before explicit Resume
> and show current nonretryable range failures. Discovery creates no demand.
>
> Build `185` — the player shows the server's Dolby
> Vision enhancement: one teal `FEL` / `RPU` / `DYN` pill per active
> enhancement after the dynamic-range chip, and an "Enhancement" info row
> with one line per enhancement (why it is or is not in use). A processed
> HDR10 delivery shows them only while a current effective-processing report
> holds. JVM tests only; not yet installed on hardware.
>
> Build `174` — Meridian adds independent layout/theme
> choices, native phone/tablet/TV navigation and cinematic browsing. Focused
> production-host emulator evidence is recorded with the implementation PR;
> physical-device and complete playback acceptance remain open.
>
> Build `173` — Authenticated current-account requests
> echo bounded read-after receipts across the advertised voter cohort;
> unknown writes retire the floor (#1049). Sustainable processed HDR10 Auto
> selection is implemented on the HDR repair effort. Source qualification and
> physical acceptance remain open for the composed client.
>
> Private incident capture, protected account
> storage, local ZIP sharing, resumed support delivery and physical-only TV
> phone approval are implemented. Debug app and regression-source compilation
> pass; release, runtime/privacy/resource and physical acceptance remain open.
>
> Build `165` — A continuous quality change cancelled
> before it reached its owner is reported retained, so it no longer holds Auto
> for the rest of the title (#978).
> Build `164` — Continuous Auto costs rungs by their link
> rate and never holds a rung the link cannot carry (#994); its
> capability-probe build passed the Android TV series.
> Build `162` — Home hides the Live TV, Recordings,
> Library channels and Shared libraries entries (and their remote-navigation
> stops) while the server has that section switched off (`GET /api/v1/features`);
> not yet installed on hardware.
> Build `161` — Developer graduation pass (Enable Live TV
> is the first card of Settings → Live TV; Prepared replacement is in Playback;
> the release startup profile status is in About); not yet installed on hardware.
> Build `160` — Continuous-quality acceptance repairs
> (Auto decides again after a viewer quality choice; shared-audio EOF evidence).
> Build `159` — Shared-library playback and controls;
> not yet installed on hardware.
> Build `152` — Prepared-video geometry and playback-panel contrast repairs
> from PR #915; hardware visual acceptance remains pending.
> Build `150` — Shared-library playback and controls.
> Build `149` — Live TV station logos: the list rows,
> grid headers, programme details, picture badge and fullscreen overlay draw
> the guide's station artwork from the shared `station_logo` rule, fetched
> without the account token. Not yet installed on hardware.
> Build `148` — a display-mode wait that times out
> withdraws its `preferredDisplayModeId` request while it still owns the
> window, so a late HDMI switch cannot land mid-playback (needs
> `display_mode_match` on; not yet observed on a television), and the
> uncalled Auto-quality policy port and its JVM runner are deleted; released
> continuous audio outputs are retired again (since build 145 they were kept
> and could exhaust the 16-output bound).
> Build `147` — a seek pressed while a prepared quality
> handoff has switched but not yet rendered is held and runs once on its first
> frame (or on the picture an Auto rollback restores) instead of being dropped
> until the 8-second target deadline reopens; a rollback reopen lands at the
> seek's destination, not the playhead. Not yet on a device.
> Build `146` — grouped library rows, a visible letter/year
> index, expanded groups with Retry, and landscape home-media cards. Focused
> phone and TV emulator checks passed; physical-device acceptance is unmeasured.
> Build `145` — continuous quality: manual and Auto
> quality changes adapt inside the one player, with owned outputs and release
> fences around a prepared replacement, on top of current main's recovery
> parity and audio-focus handover. Production and test sources compile;
> physical-device transitions remain unmeasured.
> Build `144` — decoder envelopes compact conservatively
> while preserving crossing limits, profiles and display grades. The bounded
> contract is negotiated with the server; no evidence is truncated. Physical
> TCL/Streamer acceptance remains outstanding.
> Build `143` — no Android source change; the number was claimed with the
> server's bounded catalog discovery and canonical recipe dispatch
> (`56e52c50e`).
> Build `142` — the 10/30-second seek controls use directional arrow icons
> (`4f25ab713`); no physical production install is claimed.
> Build `141` was claimed twice: on main for the 10/30-second seek controls
> (`bdff3314b`), and on the architecture effort (`1ffaae2a4`), where buffer
> roles retain their existing ceilings
> and clamp to the actual process heap; local diagnostics name the actual Coil
> cache bound. Larger incumbent allocation and three-device memory/HDMI
> qualification remain open. No physical production install is claimed.
> A paused transcoding session the server
> retires after its three-minute pause grace no longer surfaces "Playback
> stopped"; Play reopens at the saved position (not yet on a device). Build
> 138's per-box Live TV player view (fullscreen fills tablets) was accepted
> on the Lenovo TB322FC and the Google TV Streamer 2026-09-28, TCL 9445X
> still owed.
> Build 137 — the tuner, programme guide, recording and Library channel
> settings leave Developer for Settings → Live TV, as on the web; the
> Developer Enable Live TV card shows its live readiness rows.
> Build 136 — measured library prefetch, bounded debug/Live diagnostics and
> release profile tooling.
> Build 135 adds actual Live TV caption choices and explicit watchable
> channel actions; its eight focused regressions passed.
> Build 134 names an encoder refusal as the encoder being busy.
> Build 133 — cluster Live TV intents and advisory Developer enablement.
> Build 131 adds in-app PDF/EPUB reading. Build 129 restores
> the Live TV picture to the fullscreen box on tablets after a push-mirror
> rewind erased its earlier merge. Build 128 rotates the signed release key
> while preserving data, with exact-artifact reinstall.
> Build 127 separates playback source, stream, and
> display dimensions; build 126 preserves Back navigation history; build 125
> preserves native viewer parity across phone, foldable, and TV. Build 124
> settles a progressive remux seek after later rendered video
> crosses the requested position, even if its first frame lands slightly early;
> background playback cannot settle that pending seek. PGS tracks display as
> Overlay in the player. Build 121 lands on the login screen with the server's sentence when a
> sign-in expires after its idle window, instead of leaving an HTTP 401 on Home,
> and gives a system interruption (a call, another app taking audio) its own
> hold notice that survives the hold timer and clears when the system resumes.
> Build 120 stops walking the whole ingress list for playback failures
> no other node would answer differently: a 4xx on a segment or playlist is
> terminal, and only a connection-level failure or a 5xx tries a peer. It also
> excludes the credential DataStore from Auto Backup and from device-to-device
> transfer, and gives the release variant a signing config that fails rather
> than falling back to the debug key, so the APK the server serves is
> release-signed and not `debuggable`. Build 110 executes a server-required copy-HLS remux on initial play,
> seek, reopen, track change, recovery and prepared handoff, so Profile 7 → 8.1
> conversion never falls back into the progressive copy path that cannot run
> it. Older servers omit the requirement and retain progressive behavior.
> Build 103 restores the original Home cards, media shelves, library
> grouping and TV focus navigation while retaining all item and player improvements.
> Build 102 introduces a quieter library Home and an open Media section
> with quality/container badges and collapsed searchable track lists.
> Build 101 keeps unknown presentation stalls on the selected recipe:
> the bounded repair no longer claims decoder starvation or sends the legacy
> quality-reduction ticket, while actual Media3 errors retain their existing
> transport and compatibility ladders. Build 100 groups playback information
> into Overview, Details and Diagnostics, with a labeled Compact view and
> explicit missing player dimensions.
> Build 99 adds adaptive tablet/TV Live TV panes, retained recording
> overlays and controls that grow with text. Build 98 adds permanent Recordings, capture activity, lifecycle
> history, reminders and advisory DVR readiness across phone and TV. Build 97
> adds channel subjects, resumable matching progress and named
> Include/Exclude decisions; saving never waits for inference.
>  Build 96 makes every guide cell open its actions sheet: branching on
> whether the programme was on the air sent a live cell straight to Watch
> and returned, so Record and Record series — which the sheet has always
> offered for an on-air programme — were reachable only on a future cell.
> Build 95 lets the playlist choose Live TV's target offset instead of
> forcing a four-second absolute offset. Build 94 adds recording and reminders to the guide: every cell offers
> Record, Record series and Remind me beside Watch, the grid marks what is
> already asked for from one marks read per visible window rather than a lookup
> per cell, a Recordings row sits on Home and plays finished captures through
> the ordinary VOD path, and armed reminders are mirrored into `AlarmManager`
> so a sleeping phone still fires.
> Build 93 gives every playback-surface source this client owns a raise
> site. `STATE_BUFFERING` after start is the contract's `media_waiting` and is
> drawn as `buffering`, debounced by the class's own 350 ms; the separate
> `isPlaybackWaiting` spinner that used to draw beside it is gone, so one thing
> decides what covers the picture. Opening a stream is `client_preparing`. A
> prepared successor abandoned after failing, a control reporter that has given
> up, and session-status polling that stopped answering each record a
> `surface_log_only` line and move nothing. A playlist or segment 503 is a "not
> yet" only when its body carries a code the contract lists for that row. What a
> stall, a reopen or a failure DOES is unchanged — no threshold, budget,
> detector or ladder moved. Build 92 adds the two bounded recovery steps this
> client owns under
> the playback surface contract (M5). A session create the server answers with
> "still building" is re-posted under the same request identity after 1 s, 2 s
> and 4 s, bounded by an absolute sixty seconds from the first attempt; a
> session that arrives after that is released rather than attached. Both the
> ladder and its deadline run only on a cold start — a create over a picture
> the viewer is watching is a refused change, and stopping that player after a
> minute is the outcome the contract forbids outright. A `BEHIND_LIVE_WINDOW`
> error on a finite timeline seeks back to where the picture was and prepares
> again, once per attach, instead of failing; Media3's
> `seekToDefaultPosition()` is a live-edge policy and is not used, and a live
> item keeps the failure it has today. Build 91 makes Live TV starts recoverable
> rather than refusable: the 90-second start barrier is gone, a press persists a
> `{request_id, touched_at}` hint the owner can retire, a start that gets no
> answer replays once with the same id and says so instead of locking the
> screen, reopening the app rejoins a session the viewer never meant to leave,
> and the guide polls on the owner's own `next_refresh_at`.
> Build 90 makes the playback failure surface a projection of the
> player: one `PlaybackSurface` StateFlow fed by a pure reducer that runs the
> shared contract fixture, typed faults with a class and two identities instead
> of an `onError` string, the recovery owner stopping ExoPlayer before it raises
> a full-screen prompt, refusal bodies read from session creates and from
> Media3's `InvalidResponseCodeException`, an opaque failure view, and a SURFACE
> section in Playback debug. Build 89 gives Live TV the web page's proportions on Google TV and on
> the phone: one explicit ten-foot type scale, one 24 dp toolbar, a guide whose
> slot width is derived from the width it is given so two hours always fit, a
> 310 dp On now column beside a focusable picture whose Select is fullscreen,
> and a full-bleed phone player over one caption and one toolbar. The Layout
> menu offers Preview and Over picture; a stored `channel_browser` still
> decodes and renders as Preview. Build 84 includes the required Live TV protocol version in every start request. Build 83 sends the active Live TV playback envelope, preserves
> compatible broadcast tracks, and reports the selected delivery. Build 82 uses the canonical Library-channel collection route while
> the server preserves the first native spelling during rollout. Build 81 adds
> Library channel browsing and authoring plus fenced
> finite-HLS following; Library-channel readiness remains advisory in Settings
> → Developer and never overrides the explicit enable. Build 80 makes sign-out
> revoke the captured server session within a five-second bound, clear the
> exact local credential even during cancellation, and leave a newer login
> untouched. Build 79 adds three saved Google TV layouts around one Media3 player,
> six-hour guide browsing, compact phone schedules, exact-once D-pad delegation,
> and measured source-format details. Build 78 labels Live TV channel format and reports live tuner signal
> metrics while a channel plays. Build 77 enables prepared replacement by default while keeping its
> readiness requirements advisory. Build 76 completes bounded commit → end settlement for prepared
> replacements and retains the predecessor until final settlement. Build 75
> gives Live TV a programme guide: channel rows say what is on
> now with a bar to its end and what is next, a phone or tablet can switch to a
> half-hour grid, and picture-in-picture keeps playing when the app goes to the
> background rather than releasing the tuner. Build 74 speaks the M6
> prepared-replacement protocol: it declares the vocabulary, accepts a
> `prepare`, primes a second pipeline against the playhead, reports readiness
> and commits — off by default, behind an enable in Settings' Developer section.
> Build 73 carries the streaming-reliability effort's client half; it adds no
> viewer-visible behaviour of its own. Build 70 gives
> the library, search and settings screens a starting
> focus and puts every layout's cards and episode rows in the D-pad's reach.
> Build 66 retries the selected native subtitle once when its demanded
> cache window becomes ready, without replacing video. Build 57 skips the
> unchanged-recipe retry when the server has
> already ruled that recipe out, which is the only rung its verdict
> licenses skipping. Build 46 accepts the temporary live-HLS recovery presentation while
> immutable VOD indexes are backfilled. Build 44
> retries a stalled stream through another cluster node's
> ingress without moving the account origin or spending the codec-compatibility
> ladder; only a transport failure moves, and an `https` session will not fall
> back to an `http` sibling. Build 43 quotes native reader item/file identifiers
> so JavaScript preserves the full signed 64-bit route across the WebView
> handoff. Build 41
> compacts the shared Mini, Standard, and Debug playback-info
> modes, keeps Debug inside every supported screen, and colors fields that need
> attention. Build 40 introduced the three shared modes and live server-session
> diagnostics. Build 39
> restores a saved session's Home shell before checking server
> reachability, so an Android process recreation cannot strand resume on an
> empty loading surface while its server is unavailable. Build 38 stops
> software-only decoder claims above 1080p from selecting direct play while
> preserving the server's 2160p SDR transcode output.
> Build 37 reports codec-specific decoder-height ceilings, acknowledges
> an already-SDR forced-subtitle plan explicitly, and persists redacted failures
> that happen before Media3 starts. Build 36 consumes Cinema's server-owned ebook format/action registry
> so detected-but-external formats cannot acquire a false **Read** or offline
> action. Build 35 displays bounded book author metadata and exact work-linked
> editions on browse and detail surfaces. Build 34 adds Cinema-managed offline EPUB reading on phones and
> tablets: a profile/revision-scoped original and bounded publication are
> published atomically in app-private storage, then served through a synthetic
> HTTPS WebView origin with no account bearer or network fallback. Build 33
> combined bounded stall recovery for adaptive playback with in-app online
> EPUB reading on phones and tablets with
> an isolated, same-origin WebView, memory-only authentication, cross-device
> locator resume, and no Android/Google TV reader action. Build 31 visibly
> hedges estimated credits markers while preserving
> exact chapter-derived labels. Build 30 adds the revision-bound ebook reading-state wire models and
> authenticated API routes without exposing a TV reader. Build 28 makes the
> detail screen list every audio and subtitle track
> with the server's own default markers and its five-state preferred-language
> verdict, and lets the viewer pick both — including Off — before pressing play;
> the choice reaches the first `/decision` and any burn-in cost is disclosed
> beforehand. Build 26 adds first-class audiobook details and playback through
> the shared audio player and progress path; physical-device acceptance remains
> pending. Build 17 added app-managed offline viewing on phones and tablets;
> build 18 carried the playback-compatibility fallback, build 19 made a
> restored completed transfer release its server-side package and quota, and
> build 20 retries temporary PGS extraction capacity instead of abandoning the
> subtitle selection, build 21 coalesces hidden-control seeks, restores
> position feedback, and pins media-origin consumption, build 22 restores
> on-device Compose instrumentation on Android 17 with Espresso 3.7.0, build
> 23 reapplies the saved download-network policy before restoring an
> interrupted transfer after process death, build 24 reports authenticated
> TTFF, six-second buffering stalls, and playback errors, and build 25 moves
> Android 14+ offline transfers to persisted user-initiated data-transfer jobs.
> Their sockets and DNS are bound to the job's granted network; a system or Task
> Manager stop stays **Paused by system — tap Resume**. A transfer created on
> build 24 has no UIDT registration to inherit, so after upgrading it needs one
> foreground Resume tap before unattended reboot recovery can be claimed. The
> default-off `pgs-v1` application overlay remains available: Android
> fetches authenticated, server-decoded PNG compositions, schedules them on the
> source timeline, and draws them above the unchanged Dolby Vision, HDR, or SDR
> video. Picture in Picture is unavailable while the overlay is active until
> physical-device behavior is accepted.
> HDHomeRun Live TV has dedicated live controls and Settings → Live TV
> runtime enablement, readiness and exact previous-owner recovery. Its durable
> token-free marker prevents duplicate starts after interrupted cleanup or app
> death. DRM, DVR, captions and guide scheduling are not supported.
> General server administration remains in the web app; the viewing, discovery, and
> playback surfaces are native here. The capability matrix is in
> [Android client parity](../../docs/clients/ANDROID-CLIENT-PARITY.md).

## What works

- **Captions on this device** (Android 14+, where the system has an on-device
  speech recognizer): when no subtitle track fits, the soundtrack is transcribed
  on the device and nothing is uploaded or kept. Asks for the microphone
  permission Android requires of recognizers; the app supplies the film's audio
  and refuses a recognizer that does not use it.
  [What it does and what is unverified](../../docs/features/DEVICE-CAPTIONS.md#android).
- **HDHomeRun Live TV** — channel selection, pause/resume, mute, fullscreen and
  stop on a dedicated H.264/AAC live player. No library watch-progress writes.
  *Enable Live TV* is the first card in Settings → Live TV (it left Developer
  on 2026-10-10); the screen documents the required private IPv4 tuner,
  committed owner node, compatible fleet, FFmpeg, scratch space and session
  budget as advisory readiness beside the switch. [The Live TV plan](../../docs/features/HDHOMERUN-LIVE-TV-PLAN.md)
  records limits and acceptance; source tests are not physical playback proof.
- **Connect & sign in** to a server found on the network or by address
  (`http://10.42.1.10:32400`); the session is remembered so the app reconnects
  silently on next launch. A cluster is one server: discovery groups its nodes
  into one row, and any of them can serve the sign-in.
  - The last node that worked and the cluster's node list are saved. When a read
    cannot reach its node, the app moves to the next node that answers with the
    same cluster id. Changes are never sent twice, and an open player keeps the
    API on its node while media fails over by itself.
  - The account token goes to the address you signed in to, and to another
    address only after it has answered, in this run of the app, with the saved
    cluster id. An address that answers with a different id gets nothing.
  - A password goes only to the chosen address or a node on the cluster's own
    list, never to one that was merely discovered.
  - A server saved with an HTTPS address is not found again through discovery,
    because Android's discovery yields plain HTTP addresses. It recovers through
    its saved node list.
  - When the server presents its nodes, *Choose a node* lists them. Choosing one
    pins the app to it with no failover; choosing the server again unpins it. If
    the pinned node is down and another node says nodes are no longer presented,
    the app uses the whole cluster again.
- **Adaptive home** with Continue Watching, Next Up, and Recently Added hubs,
  category- or library-grouped rails, poster-size controls, and layouts tuned
  for portrait phones, open foldables/tablets, and 10-foot TV screens.
- **Browse and search** across libraries; sort and filter grids, open shows →
  seasons → episodes, and view home-video folders and photos. The first page of
  a large library paints after one round trip and the rest fills in behind it;
  sorting is client-side, so changing the sort never re-fetches. Watch filters
  classify a show by its episodes (`rollup`), not by a watch row containers do
  not have.
- **Detail** pages with backdrop, overview, tags, file/probe status, rich media
  metadata, Resume / Start over, and Mark watched / unwatched.
- **Binge plans** — a show's page carries the binge strip (start a plan, ask
  to join, accept or decline an invitation, take one back, pick up, leave or
  end), episode rows show what the plan holds for each episode, and an active
  member can Skip an episode from its page. Home gains a *Binging* rail. At an
  episode's end the player's *Up next* card names what comes next — for every
  show, with a 10 s countdown when autoplay is on — and, inside a plan, says
  whether that episode is ready, still downloading, not available yet or
  waiting on the group. Strings and derivations are pinned to the shared
  fixtures in `tests/contracts/binge/` (`BingeTest`); the copy is provisional
  until the owner's mockup pass.
- **Three web-matched themes** — Classic, Terminal, and noirr — each with
  system, light, and dark appearance modes.
- **Player** built on ExoPlayer:
  - **Direct play** of the original file with native seeking (HTTP range).
  - **Remux** via `stream.mp4`, with seek handled by re-requesting the stream at the new
    offset; **transcode** via an HLS session, released with a `DELETE` when
    playback ends. A session the server reports as `vod` — the whole stream
    already cached on disk — resumes at the saved position and seeks in place
    instead of spawning a session per scrub. HLS sessions use the server's
    `media_origin_ms`, while progressive remuxes read
    `X-Plurx-Media-Origin-Ms`; both fall back to the requested start when an
    older server omits the additive origin.
  - Custom Compose controls, a scrubber, ±10s, immersive mode,
    **Skip Intro / Skip Credits** from server markers, and native/server
    **audio / subtitle** track selection, which survive a quality change.
  - **Badges that report, not guess.** The dynamic-range chip names what the
    file carries and, when the session is delivering something weaker, dims and
    names that instead — `DV → HDR10` where the server stripped Dolby Vision
    for this device, `DV → SDR` on a transcode or an SDR panel. It combines the
    server's `delivered_dynamic_range` with the display's own
    `HdrCapabilities` and the decoder's `ColorInfo`, and the decoder wins when
    the two disagree. The playback-info panel carries the same sentence with
    the server's reason.
  - **Subtitles cost what they should.** SRT and WebVTT arrive as native HLS
    text renditions — no encoder, no lost resolution, no lost HDR — and
    switching between two of them never restarts the stream. A recognized
    `pgs-v1` track uses authenticated PNG compositions above the unchanged
    video. VobSub, styled ASS/SSA, and unsupported PGS versions burn only on
    SDR, always at the source's own height; while HDR is playing, the app
    refuses those selections and leaves the stream untouched.
  - Quality is **Auto, Original, and the rungs the server advertises for this
    source**, so a 1080p file stops offering to upscale itself. Plus persistent
    A/V sync correction, auto-skip, autoplay-next, playback decision details,
    media sessions, and picture-in-picture on supported devices.
  - Before a frame renders, a stream the device refuses gets **one** automatic
    compatibility rescue. Once HDR has rendered, a later error reconnects the
    same delivery once; a repeat is visible instead of silently becoming SDR.
  - Progress is reported back to the server every 10s and on pause/exit, which drives your
    watch state and the server-side **Trakt** scrobble.
- **Viewer preferences** remember theme, appearance, poster size, home
  grouping, quality, audio/subtitle language, auto-skip, and autoplay-next.
  Settings → Playback also holds the device-local *Prepared replacement*
  switch for quality switching, and Settings → About shows the release startup
  profile status; both moved out of Developer on 2026-10-10.
- **App-managed offline video viewing on phones and tablets.** A detail-page action
  creates a durable server preparation request, then Media3's foreground
  `DownloadService` transfers the prepared HLS package into one process-owned,
  non-evicting private cache. Wi-Fi-only is the default. Downloads restores
  queued work after process death, opens before reconnection, and uses a
  cache-only media source whose upstream is an intentional failure source, so
  offline playback cannot silently reach the server. Progress is recorded
  locally and the newest timestamp per title syncs after reconnect. Android TV
  and Google TV hide the action and route.
- **Cinema-managed offline EPUB reading on phones and tablets.** Download first
  records a durable profile intent, saves the authenticated original, reopens
  the publication to verify its exact revision and manifest, materializes only
  bounded declared resources, and atomically publishes the app-private copy.
  The local reader serves the bundled shell and publication through an
  intercepted synthetic HTTPS origin; it has no account token and refuses
  redirects, publisher network loads, file/content access, popups, and mixed
  content. Process-death reconciliation, retry/remove, local locator updates,
  and newest-dated reconnect replay are independent of Media3 video downloads.
  Android TV and Google TV expose neither the download nor reader route.
- **Android TV** ships a `LEANBACK_LAUNCHER` entry and TV banner; all viewer
  controls are D-pad focusable, focused cards grow and outline, and playback
  keys seek or toggle playback without stealing visible-control navigation.

## Requirements

- **Android 9.0 (API 28)** or newer for all variants. The audited
  debug-to-release signing rotation cannot preserve installed data on API 23–27.
- A reachable plurx server (default port `32400`). Because home servers are usually plain
  `http` on the LAN, the app sets `usesCleartextTraffic="true"`.

## Build

Three ways, in order of least host setup — all produce the same
`app/build/outputs/apk/debug/app-debug.apk`.

### In Docker — recommended for a server (no host JDK or SDK)

A pinned image ([`Dockerfile`](Dockerfile): JDK 25 + the exact Android SDK) is
the whole toolchain, so a headless box needs only Docker. From the **repo
root**:

```bash
make android          # builds the image once, then the debug APK in it
```

The APK lands in `clients/android/app/build/outputs/apk/debug/`, owned by you —
the container runs as your UID (`-u $(id -u)`), so nothing is left root-owned.
First run pulls the base image + SDK and downloads the Gradle deps; later runs
reuse the cached image and a `clients/android/.gradle-docker` cache.
`make android-image` rebuilds just the image (e.g. after bumping the SDK). Needs
the Docker daemon running and outbound internet on the first build. The image
is deliberately `linux/amd64`: AGP's Linux AAPT2 is x86-64, so Docker Desktop
emulates the same image on Apple Silicon that GitHub's Linux runner uses
natively.

### Manually — host JDK 25 + Android SDK

On a headless Ubuntu/Debian server:

```bash
# 1. JDK 25 (Gradle 9.6 runs on it; Android still emits Java 17 bytecode)
sudo apt update && sudo apt install -y openjdk-25-jdk unzip
export JAVA_HOME=/usr/lib/jvm/java-25-openjdk-amd64

# 2. Android command-line tools — must end up at cmdline-tools/latest/
mkdir -p ~/android-sdk/cmdline-tools && cd ~/android-sdk/cmdline-tools
curl -fsSL https://dl.google.com/android/repository/commandlinetools-linux-15859902_latest.zip -o clt.zip
unzip -q clt.zip && mv cmdline-tools latest && rm clt.zip
export ANDROID_HOME=$HOME/android-sdk
export PATH=$ANDROID_HOME/cmdline-tools/latest/bin:$PATH

# 3. the exact packages this app pins (Android 17 platform 37.0)
yes | sdkmanager --licenses
sdkmanager --channel=3 "platform-tools" "platforms;android-37.0" \
  "build-tools;36.0.0" "build-tools;37.0.0"

# 4. build (from clients/android/)
cd ~/plurx/clients/android && ./gradlew :app:assembleDebug
# → app/build/outputs/apk/debug/app-debug.apk
```

Persist `JAVA_HOME`, `ANDROID_HOME`, and the `PATH` line in `~/.bashrc` so new
shells find them. If the `commandlinetools` URL 404s, grab the current link from
the "Command line tools only" box at <https://developer.android.com/studio>.

### In Android Studio

Open `clients/android/` in **Android Studio** (Quail 2 / 2026.1.2+) and Run —
it provisions the SDK for you.

**Toolchain** (pinned): AGP 9.3.2, Gradle 9.7.1, built-in Kotlin
2.3.10, JDK 25, Compose BOM 2026.06.01, Media3 1.10.1,
`compileSdk`/`targetSdk` 37, `minSdk` 28 in debug, release and tests. The Gradle daemon runs on
Java 25 while Android source and bytecode stay at Java 17 for device
compatibility. Outside Docker the SDK location comes from `local.properties`
(`sdk.dir=…`) or `ANDROID_HOME`.

The release build uses the durable app signing key: `make android-release`
bind-mounts the new keystore, the audited old debug keystore and the signing
lineage. Gradle fails if a new-key input is missing; the signing helper checks
both lineage certificates, installed-data capability and the APK's effective
release signer before publication. The old key is used only to migrate
existing debug-signed installs without clearing app data on API 28+. Keep all
signing inputs outside the repository; see [Publishing](../../docs/PUBLISHING.md#51-what-has-to-change-in-the-repo-first).
`make android` still builds a debug-signed APK for local use, and
`make android-publish` serves the verified release variant.

The release build is **minified and resource-shrunk** (R8 +
`shrinkResources`), which is what keeps the APK near 3 MB rather than 18: this
app draws about twenty of `material-icons-extended`'s several thousand vectors,
and R8 removes the rest along with every library path the viewer never reaches.
`app/proguard-rules.pro` keeps what is reached reflectively — the generated
kotlinx.serialization serializers for the wire models and the generic
signatures Retrofit reads off `PlurxApi`.

## Install

For repeatable multi-device pushes, the Ansible controller builds, tests,
deduplicates USB/Wi-Fi endpoints, and refuses to call a partial deployment
successful. See
[`docs/PUBLISHING.md`](../../docs/PUBLISHING.md#ansible-owns-the-repeatable-mobile-deploy).

**Phone / tablet** — enable "Install unknown apps" for your file manager, copy the APK over,
and tap it. Or over USB with developer mode on:

```bash
adb install -r app-debug.apk
```

**Android TV / Google TV** — enable Developer options → USB/Network debugging, then push it
over the network:

```bash
adb connect 10.42.1.55        # your TV's IP
adb install -r app-debug.apk
```

The app then shows up in the TV launcher's Apps row.

## Serving it from the web UI

Instead of passing the APK around, the server can hand it out — and the **web
app shows a "Download APK" prompt automatically when opened on Android**.
Publish the APK into the server's `data_dir`:

```bash
# from the repo root, on any machine with Docker
make android-publish ANDROID_DATA_DIR=/path/to/plurx/data
# → copies the built APK to <data_dir>/plurx-android.apk
```

Or by hand: drop the file at `<data_dir>/plurx-android.apk`, or point
`PLURX_ANDROID_APK=/some/plurx.apk` at it. It's then served (unauthenticated —
it's the client app, not user data) at `GET /download/plurx-android.apk`, no
restart needed, and `/server` reports `android_app: true` so the web UI reveals
the link. The APK is deliberately kept out of git, so rebuild + re-publish when
the app changes.

**iOS** has no sideload equivalent, so the web app is an installable **PWA**:
open it in Safari and use **Share → Add to Home Screen** for a full-screen,
icon'd app. For a native iOS / Apple TV build, see
[../apple/README.md](../apple/README.md) (Xcode).

## First run

1. Launch **plurx**. On the connect screen enter your server address — host and port are
   enough (`10.42.1.10:32400`); `http://` is assumed if you leave the scheme off.
2. Sign in with your plurx username and password.
3. That's it — the token is stored (DataStore) and reused until it stops working or you sign
   out from Settings. Sign Out sends the captured bearer to the captured server
   for at most five seconds while offline cleanup proceeds, then clears local
   state on every outcome; its late result cannot erase a newer login.

## How playback decides

The interesting part lives in `data/Caps.kt` and `player/`. On play, the client:

1. Enumerates the device's decoders (`MediaCodecList`), the display's HDR types, and what the
   active audio route takes as a bitstream, and builds a caps map: `vcodec`, `acodec`,
   `container`, `hdr`, and `dv` / `dvprofile` when a Dolby Vision decoder and a Dolby Vision
   panel are both present.
2. Calls `GET /api/v1/files/{id}/decision?<caps>`. The server replies with a **delivery
   plan** (`direct` / `remux` / `transcode`) that the player executes as given.
3. `direct` → ExoPlayer streams `/files/{id}/direct` (seekable via range). `remux` →
   `/files/{id}/stream.mp4?start=…`, a live fast-seek remux, and seeks re-request at the
   new position. `transcode` → `POST /files/{id}/hls/sessions` (no `height`: the Auto rung
   is the server's choice), played as HLS; a seek opens a session at the new offset and the
   old one is released with a `DELETE`, as is the session on exit. Either way the true
   timeline position is what gets scrobbled: HLS uses `media_origin_ms`, and progressive
   remux uses the response's `X-Plurx-Media-Origin-Ms` after each seek.

This is why the Android app transcodes so rarely compared to a browser: MKV/HEVC/etc. that a
`<video>` tag refuses, ExoPlayer just plays.

## Project layout

```
app/src/main/java/tv/plurx/app/
  data/        Session, ClusterIdentity (node trust and failover), wire
               Models, Retrofit PlurxApi, shared OkHttp (Net), ServerDiscovery,
               runtime Caps prober, DataStore SettingsStore + ViewerPreferences
  ui/          AppViewModel (session + loaders), Compose screens
               (Auth, Home, Search, Library, Detail, Photo, Settings),
               adaptive Layout, theme/, components/
  player/      PlayerScreen (Compose controls) + Controller (direct vs
               remux vs transcode playback, track menus, A/V sync,
               MediaSession, ExoPlayer wiring)
  PlurxApp     Application — points Coil's image loader at the authed OkHttp client
  MainActivity NavHost tying the screens together
```

One authenticated `OkHttpClient` (`data/Net.kt`) backs **API calls, Coil image loading, and
Media3 playback**, so posters and video streams from the signed-in cluster carry the same bearer token as the API.
Requests to any other host carry none.

## Verification

The local test gate is:

```bash
./gradlew testDebugUnitTest :app:assembleDebug :app:lintDebug
```

With an emulator or device running, the Compose theme/layout and D-pad focus
checks are:

```bash
./gradlew :app:connectedDebugAndroidTest
```

`ShelfFocusTest` is the one to run on a **TV** profile. Every move in it is a
real D-pad key event, not a `FocusRequester.requestFocus()` call: it scrolls a
shelf until its first card is disposed and then presses *towards* that shelf,
and it presses towards destinations — a shelf's own "View all", the "Group by"
picker — that Compose's spatial search would not choose on its own. Those are
the two failures the focus graph exists to prevent: a requester left on a
disposed card, and a `focusProperties` block declared where no card can read it.

The v0.1 viewer layout was exercised on API 36 AOSP profiles matching Pixel 10
Pro XL (`1344×2992`), Pixel 10 Pro Fold open (`2076×2152`), and Android TV
1080p (`1920×1080`). The exact AVD names used locally are
`plurx_pixel_10_pro_xl_api36`, `plurx_pixel_10_pro_fold_api36`, and
`plurx_android_tv_1080p_api36`.

## Background screen invitations — explicit choices and recovery

The unfinished invitation controls live in Settings → Developer, alongside
Cinema remotes. Register this phone, allow notifications explicitly, and save
ON/OFF separately for each paired screen. Each screen uses one selected
transport: Push (FCM) or Resident. Readiness is advisory; unavailable providers
and permissions preserve the saved choice. The controls graduate to Remotes &
devices after physical provider and background-execution qualification.

**Optional FCM configuration.** The APK includes the real Firebase Messaging
SDK. The default build has no configured Firebase app and does not claim push
readiness. Supply your Firebase Android application's public configuration as
Gradle properties; no Google-services JSON, broker private key, provider service
account, or Cinema proof belongs in source or these properties:

```bash
./gradlew assembleDebug \
  -PcinemaFirebaseProjectId=your-project \
  -PcinemaFirebaseApplicationId=1:123456789:android:your-app-id \
  -PcinemaFirebaseApiKey=your-public-api-key \
  -PcinemaFirebaseSenderId=123456789
```

Use the Firebase project that matches the configured broker FCM project. Auto
initialization is disabled; an explicit push enrollment requests the real SDK
token. Start obtains a short-lived home ticket, sends only that ticket and the
OS token directly to its issued HTTPS broker origin, checks the exact broker
generation, then confirms with the home. The home never receives the OS token.
An unknown enrollment is renewed explicitly after readiness refresh; it is
never replayed automatically. Token rotation retains work per screen, so one
confirmed screen cannot hide another screen's uncertain renewal.
[Firebase setup](https://firebase.google.com/docs/android/setup) explains the
application configuration, and
[message handling](https://firebase.google.com/docs/cloud-messaging/android/receive-messages)
explains why the broker uses data-only messages. Physical FCM delivery is
unverified.

**Resident alternative.** Select Resident for each intended screen, then enable
its separate local resident choice and press Start. The visible connected-device
service requests Wi-Fi and uses its network only for the invitation client's
sockets and DNS. Media, downloads, reminders, and process-wide networking keep
their existing owners. Stop in the app or persistent notification takes effect
locally while offline and queues home availability reconciliation. Wi-Fi loss,
logout, setup failure, or service termination releases the network callback;
Start must be pressed again. Saved choice alone never triggers a boot, alarm,
WorkManager, sticky-service, or fallback restart. The
[Android connected-device service requirements](https://developer.android.com/develop/background-work/services/fgs/service-types#connected-device)
still require physical permission and background-execution acceptance.

**Tap and recovery.** Notifications contain one opaque invitation ID. Local
admission checks the actual saved login, exact installation, permission, channel,
proved consent, current saved choice, and bounded durable dedupe before display.
Tap retains the ID across login and requires the matching selected profile,
explicit foreground remote switch, and fresh authenticated lookup. It opens the
ordinary remote; take control and playback remain separate actions. An OFF
choice also fences previously displayed notifications before lookup selection.
Remotes & devices keeps the bounded signed-in home installation list and explicit
selected-installation removal available without a local phone proof or pairing
grant. Local reset or forgetting a saved profile does not claim remote
revocation: remove any orphan home installation while signed in there.

Encrypted invitation records retain at most eight saved profiles, 160 screen
choices/consents per profile, and 256 unexpired notification IDs. Invalid clocks,
clock rollback, corrupted records, and saturated dedupe fail closed. Invitation
and remote-proof preferences are excluded from cloud backup and device transfer.
Android's older remote vault keys already included canonical origin; they did not
retain an unambiguous origin/instance/account tuple. The new namespace does not
import those records automatically. Pair this phone again if an old pairing is
unavailable. Software compilation and focused JVM checks do not qualify native
permission dialogs, Google TV hardware, FCM delivery, or resident persistence.

## Roadmap

The native app deliberately owns the viewer experience. Library/user/key
administration and first-server setup stay in the embedded web app so the
server has one administrative control plane. Remaining native-client work:

- Per-row scroll memory when returning to Home; focus reaches every shelf and
  the "Group by" picker, but a revisited shelf starts at its first card.
- In-stream seeking within an already-produced transcode range; today a large
  seek opens a session at the new offset, matching the web player.
- Resolution and audio badge states — the chip mechanics are generic, but only
  dynamic range is wired to a delivered fact today.
- Google Cast. Phone/tablet offline downloads are implemented and awaiting the
  physical-device acceptance recorded in the implementation plan.

## License

Same as the plurx workspace.
