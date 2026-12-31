# features/ — whole capabilities, planned end to end

The index of `docs/features/`: every document in this folder, the question it
answers, and its status. Routed from [the docs index](../README.md), which
defines the status words. Add a row here, in the same commit, when you add
a document to this folder.

| File | Answers | |
|---|---|---|
| [ENHANCEMENT-VISIBILITY-PLAN.md](ENHANCEMENT-VISIBILITY-PLAN.md) | How the item window, player and job view show Dolby Vision and HDR enhancements for the current device, and how Prepare queues their work. | open |
| [DEVICE-CAPTIONS.md](DEVICE-CAPTIONS.md) | Captions recognized on the viewer's own iPhone, iPad, Apple TV or Android device: when offered, how it works, limits and what is unmeasured. | open |
| [JOB-SERVICE.md](JOB-SERVICE.md) | How playback dependencies and library jobs share a durable scheduler in standalone and Raft deployments. | open |
| [CURATOR-LOGIN-STATUS.md](CURATOR-LOGIN-STATUS.md) | Optional explicit household login into independent Curator accounts; authority, setup, migration, review and qualification. | open |
| [DEVICE-SIGN-IN.md](DEVICE-SIGN-IN.md) | How a signed-out app is signed in by scanning its QR code with a signed-in Cinema app: flow, routes, QR payload, safety rules and storage. | open |
| [PROJECT-BACKLOG.md](PROJECT-BACKLOG.md) | Cross-project to-do: designed but unbuilt work, remaining acceptance, reconciliations and deferred decisions. | live |
| [HDR10PLUS-SOURCE-HANDLING.md](HDR10PLUS-SOURCE-HANDLING.md) | What each delivery route does to HDR10+ source metadata today, the scan detection fix, and what remains. | in progress |
| [PIPELINE-CONTRACT.md](PIPELINE-CONTRACT.md) | What plurx promises Curator at the scan seam, and what it gets back. | built |
| [PIPELINE-CONTRACT-REMOVED-PATHS.md](PIPELINE-CONTRACT-REMOVED-PATHS.md) | The scan request's removed-paths and probe-only detail: states, retained codes, retry rules, unreadable roots, mixed clusters. | built |
| [PIPELINE-CONTRACT-OFFLOAD.md](PIPELINE-CONTRACT-OFFLOAD.md) | Offload and Get it back: `offloaded_paths`, kept titles, placement by ids, the reacquire webhook and its states. | built |
| [PIPELINE-CONTRACT-BINGE.md](PIPELINE-CONTRACT-BINGE.md) | Binge plans: cinema's watch signals (`started`, `unwatched`, anonymous `holder`, `user_id`), plan events, the `binge_status` read and the screens; Curator owns the plan. | phase 1 built; phase 2 store built; rest proposed |
| [PIPELINE-CONTRACT-RUNNER-CURATOR.md](PIPELINE-CONTRACT-RUNNER-CURATOR.md) | Pipeline contract v2 §2–§3, verbatim: Runner's terminal fact and Curator's reducer, which plurx does not implement. | open |
| [CUSTOM-TAGS-PLAN.md](CUSTOM-TAGS-PLAN.md) | Custom household/private tags on titles, tag filter and search, suggestions review queue, grantable `manage_tags`, and configurable tag-driven Home rows; data model, API, permissions and build order. | open |
| [CUSTOM-TAGS-CLIENTS.md](CUSTOM-TAGS-CLIENTS.md) | What the Apple and Android clients draw for custom tags: Home order and custom rows from `/home/rows`, and the detail-screen Tags checklist. | open |
| [HOME-LIBRARY-PLACEMENT.md](HOME-LIBRARY-PLACEMENT.md) | Each library, local or shared, is Off, a Shortcut or a Row on Home; the Shortcuts row; Customize Home on web, Apple and Android; the layout keys and `/home/layout`, `/home/rows` shapes. | open |
| [SUBTITLE-COMPLETION-STATUS.md](SUBTITLE-COMPLETION-STATUS.md) | Live ownership, implementation and acceptance ledger for completing progressive generation, translation, native delivery and existing-file translation. | built |
| [DESKTOP-TRAY-IMPLEMENTATION.md](DESKTOP-TRAY-IMPLEMENTATION.md) | macOS/Linux desktop server controls, separate startup policies, signed GitHub release upgrades, task ownership and native/package acceptance. | open |
| [DESKTOP-TRAY-QUALIFICATION.md](DESKTOP-TRAY-QUALIFICATION.md) | Complete tray cohort, retained focused evidence, native qualification, review and promotion gaps. | open |
| [DESKTOP-UPGRADE-TRANSACTION.md](DESKTOP-UPGRADE-TRANSACTION.md) | Desktop tray plan §6: standalone/cluster shutdown, package lock/cohort rules, pre-start recovery and migration-aware rollback. | open |
| [DESKTOP-TRAY-REVIEW.md](DESKTOP-TRAY-REVIEW.md) | Independent Astra plan review, R1–R8 dispositions and exact-candidate approval. | done |
| [REMOTE-DIAGNOSTICS-IMPLEMENTATION.md](REMOTE-DIAGNOSTICS-IMPLEMENTATION.md) | Current archive-attachment contract and historical hosted-delivery design for web, Apple and Android diagnostic capture. | open |
| [REMOTE-DIAGNOSTICS-STATUS.md](REMOTE-DIAGNOSTICS-STATUS.md) | Canonical ownership, archive qualification, deferred hosted delivery and promotion ledger for diagnostics. | open |
| [PLEX-SOURCE-CONNECTOR-PLAN.md](PLEX-SOURCE-CONNECTOR-PLAN.md) | How Cinema links a Plex account and imports owned and shared Plex servers as Shared Libraries: seam, adapter, playback, entitlement and build order. | built |
| [PLEX-SOURCE-CONNECTOR-API.md](PLEX-SOURCE-CONNECTOR-API.md) | HTTP routes of the Plex source connector: linking a user's own Plex account, listing and importing Plex servers. | open |
| [PLEX-SOURCE-CONNECTOR-PLAYBACK.md](PLEX-SOURCE-CONNECTOR-PLAYBACK.md) | Plex playback implementation design (T3b): session store, decision, address rule, HLS relay, control, End. | open |
| [PLEX-SOURCE-CONNECTOR-SHARED-SERVERS.md](PLEX-SOURCE-CONNECTOR-SHARED-SERVERS.md) | Shared Plex servers for linked viewers (T4c): one account rule for browse and play, the link marker, viewer-token budget and caches. | open |
| [PLEX-SOURCE-CONNECTOR-WATCHED-STATE.md](PLEX-SOURCE-CONNECTOR-WATCHED-STATE.md) | Plex's watched state under the viewer's own account (T4d): scrobble at End and the watched route decided by Plex's own view count, so no view is counted twice, and the resume fallback. | open |
| [PLEX-SOURCE-CONNECTOR-FINDINGS.md](PLEX-SOURCE-CONNECTOR-FINDINGS.md) | Measured Plex Media Server behaviour the connector rests on: T0 findings F1-F15 and T6's watched-state captures F20-F24. | open |
| [PLEX-SOURCE-CONNECTOR-OPERATIONS.md](PLEX-SOURCE-CONNECTOR-OPERATIONS.md) | Running the Plex source connector: egress, linking and importing, trusted proxies, budgets and timeouts, metrics, and a troubleshooting table keyed by every code and log reason. | open |
| [PLEX-SOURCE-CONNECTOR-REVIEW.md](PLEX-SOURCE-CONNECTOR-REVIEW.md) | Fable's reviews of the Plex source connector plan and the disposition of every finding. | open |
| [SHARED-LIBRARIES-DESIGN.md](SHARED-LIBRARIES-DESIGN.md) | Why Cinema shares selected libraries over private Tailscale; scope and deferred Plex/Watch Together work. | open |
| [SHARED-LIBRARIES-IMPLEMENTATION.md](SHARED-LIBRARIES-IMPLEMENTATION.md) | Revised S0–S8 build contract, authority, deployment, playback integration and acceptance evidence. | open |
| [SHARED-LIBRARIES-STATUS.md](SHARED-LIBRARIES-STATUS.md) | Shared-libraries integration, live promotion evidence, failed-only qualification and remaining acceptance. | open |
| [SHARED-LIBRARIES-OPERATIONS.md](SHARED-LIBRARIES-OPERATIONS.md) | How to configure the implemented private listener, pair viewers, diagnose retirement and distinguish remaining Docker/cluster/device qualification. | open |
| [SHARING-HOST-SETUP.md](SHARING-HOST-SETUP.md) | Automatic native private setup, process-bound host observations and qualification of the repaired import path; Docker moved to its own node. | open |
| [SHARING-OWN-NODE.md](SHARING-OWN-NODE.md) | Cinema runs its own userspace Tailscale node: always in Docker, by default on new direct macOS and Linux installs, and on earlier ones once their owner switches; tradeoffs, key scopes, migration. | open |
| [SHARED-LIBRARIES-INGRESS-CUSTODY.md](SHARED-LIBRARIES-INGRESS-CUSTODY.md) | Why cluster forwarding needs durable ingress obligations and exact outer-writer closure acknowledgements, with schema and retry boundaries. | open |
| [SHARED-LIBRARIES-HANDOFF.md](SHARED-LIBRARIES-HANDOFF.md) | Dated integration and agent snapshot, all remaining S2–S8 implementation/qualification work, compiler commands and promotion requirements. | open |
| [SHARED-LIBRARIES-RE-REVIEW.md](SHARED-LIBRARIES-RE-REVIEW.md) | Opus re-review of the revised contract; SL-18–24 and links to their corrections. | open |
| [SHARED-LIBRARIES-REVIEW.md](SHARED-LIBRARIES-REVIEW.md) | Opus's original S0 findings; links to the current dispositions and remaining qualification. | open |
| [SHARED-LIBRARIES-COORDINATED-UPGRADE.md](SHARED-LIBRARIES-COORDINATED-UPGRADE.md) | How archived daemons qualify schema refusal, retention and topology restore; the unexecuted real Local HLS drain extension and remaining Shared rollout limits. | open |
| [SHARED-LIBRARIES-UPGRADE-QUALIFICATION.md](SHARED-LIBRARIES-UPGRADE-QUALIFICATION.md) | Which historical production Store reads, writes and cleanup work against the candidate ownership rebuild; reproducible compatibility evidence and upgrade limits. | open |
| [SHARED-LIBRARIES-PRINCIPAL-CENSUS.md](SHARED-LIBRARIES-PRINCIPAL-CENSUS.md) | Finite session method/key/decoder census, caller ownership audit, explicit refusal repairs and remaining Source admission evidence. | open |
| [SHARED-LIBRARIES-REPLICATED-PRINCIPALS.md](SHARED-LIBRARIES-REPLICATED-PRINCIPALS.md) | Which replicated session writers/readers use complete canonical ownership, their actual voter regressions, and remaining S3 admission/migration work. | open |
| [LIVE-TV-CLUSTER-RESOURCE-IMPLEMENTATION.md](LIVE-TV-CLUSTER-RESOURCE-IMPLEMENTATION.md) | Remove permanent tuner ownership with distributed admission, session recovery, recording claims and safe storage publication; merged as #537. | built |
| [LIVE-TV-CLUSTER-RESOURCE-REVIEW.md](LIVE-TV-CLUSTER-RESOURCE-REVIEW.md) | Design review findings and accepted corrections for distributed tuner access. | done |
| [LIVE-TV-CLUSTER-RESOURCE-STATUS.md](LIVE-TV-CLUSTER-RESOURCE-STATUS.md) | Current implementation progress, decisions, commits, review and fast-lane evidence. | live |
| [SUBTITLE-DOWNLOADS-IMPLEMENTATION.md](SUBTITLE-DOWNLOADS-IMPLEMENTATION.md) | Online subtitle search, durable captions, playback integration and optional automatic acquisition. | built |
| [SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md](SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md) | Managed model installation, immutable worker requests, playback completion, reviewed contracts and remaining exact-tree qualification. | built |
| [SUBTITLE-RECOGNITION-QUALIFICATION.md](SUBTITLE-RECOGNITION-QUALIFICATION.md) | Which pinned speech, noise, silence and open-film cases measure recognition and CPU throughput, what failed, and which human/movie/service evidence remains missing. | open |
| [AI-SUBTITLES-PLAN.md](AI-SUBTITLES-PLAN.md) | One AI subtitles feature: why the three subtitle AI features never reached viewers, the merged pipeline, self-installing models, automatic route and language, and the task list. | open |
| [AI-SUBTITLES-ACCELERATION-PLAN.md](AI-SUBTITLES-ACCELERATION-PLAN.md) | How speech recognition uses a node's GPU: engine variants, proof, selection, what a GPU child may write (on Linux, Landlock write confinement), and the measurements. | open |
| [PROGRESSIVE-SUBTITLE-TRANSLATION-PLAN.md](PROGRESSIVE-SUBTITLE-TRANSLATION-PLAN.md) | Foreign-speech-to-English captions during playback. First route built and accepted 2026-10-17 (web direct, one audio stream, Settings → Playback setup, packaged first cue/Stop/seek/Off evidence in the [completion record](PROGRESSIVE-SUBTITLE-TRANSLATION-LEDGER.md)); native, multi-audio, encoded, long-film and broader human quality stay open. | built |
| [PROGRESSIVE-SUBTITLE-TRANSLATION-LEDGER.md](PROGRESSIVE-SUBTITLE-TRANSLATION-LEDGER.md) | The translation review ledger, integration checkpoints and the 2026-10-17 completion record: packaged acceptance evidence, review fixes and open follow-ups. | built |
| [SUBTITLE-SETUP-REPAIR-STATUS.md](SUBTITLE-SETUP-REPAIR-STATUS.md) | Current owner, implementation state, evidence limits and merge path for the progressive subtitle setup repair. | live |
| [STATUS-HISTORY.md](STATUS-HISTORY.md) | Status history: the `STATUS.md` sections for this folder's efforts, moved verbatim on 2026-09-24 and dated by when each was first recorded; `STATUS.md` keeps a one-line row per section pointing here. | done |
| [DVR-SCHEDULER-GUIDE-VIEW-AND-SINK-ISOLATION.md](DVR-SCHEDULER-GUIDE-VIEW-AND-SINK-ISOLATION.md) | Implementation plan from the 2026-09-20 architecture review: why a series rule missed an airing ten days out and why one slow recording disk stalls the shared tuner; the scheduler's full-guide view and per-sink owned writers behind bounded queues. | open |
| [LIVE-TV-SESSION-FENCE-PEER-TRANSPORT-AND-START.md](LIVE-TV-SESSION-FENCE-PEER-TRANSPORT-AND-START.md) | Implementation plan from the 2026-09-20 architecture review: one graced settings observation per node instead of a consistent read per session per second, one shared `PeerTransport`, warm start without the serial prefix wait, and a retry owner for failed cleanup. | open |
| [LIVE-TV-SHARED-TRANSPORT.md](LIVE-TV-SHARED-TRANSPORT.md) | Shared tuner transport/caption contract, landed buffered-input fairness and the Stop-feedback follow-up after its sole review finding; pending promotion and remaining physical/runtime acceptance stay distinct. | open |
| [SHOW-IDENTITY-SPLIT-RCA-AND-FIX.md](SHOW-IDENTITY-SPLIT-RCA-AND-FIX.md) | Why reference show S split and changed files can lose watch state; Fable-reviewed directory lookup proposal, movie coverage, hint correction and catalogue repair. | open |
| [SCAN-IDENTITY-IMPLEMENTATION.md](SCAN-IDENTITY-IMPLEMENTATION.md) | Sol's three-PR build contract for scan ownership, directory matching, guarded series hints and atomic catalogue repair, with backend tests and release acceptance. | open |
| [SCAN-IDENTITY-STATUS.md](SCAN-IDENTITY-STATUS.md) | Live base, branch, milestone, evidence, review and promotion ledger for the scan-identity effort. | open |
| [SCREENSHOT-TOUR.md](SCREENSHOT-TOUR.md) | What do native phone, tablet, browser, Live TV, recording, and library layouts look like with public-safe demo data? | live |
| [HDHOMERUN-LIVE-TV-PLAN.md](HDHOMERUN-LIVE-TV-PLAN.md) | One tuner, every plurx client. | open |
| [HDHOMERUN-LIVE-TV-STATUS.md](HDHOMERUN-LIVE-TV-STATUS.md) | What is built and what is proved on a real FLEX 4K. | open |
| [LIVE-TV-ORIGINAL-QUALITY-IMPLEMENTATION.md](LIVE-TV-ORIGINAL-QUALITY-IMPLEMENTATION.md) | Preserve the broadcast when the player can use it, convert only incompatible tracks, and track the effort to main. | built |
| [LIVE-TV-DVR-AND-REMINDERS-OPTIONS.md](LIVE-TV-DVR-AND-REMINDERS-OPTIONS.md) | The eight decisions recording needed — guide horizon, series matching, tuner reserve, capture format, library kind, reminder channels, cell actions, webhook policy — each with what it costs and what it forecloses. | built |
| [LIVE-TV-DVR-STATUS.md](LIVE-TV-DVR-STATUS.md) | What recording and reminders do, the four properties the design turns on, what they deliberately do not do, and the hardware pass that is still unproved. | live |
| [LIVE-TV-DVR-IMPLEMENTATION.md](LIVE-TV-DVR-IMPLEMENTATION.md) | The executable plan for recording and reminders: transports and sinks, the ten-step owner loop, attempt-file recovery, the recordings library kind, and the reviewer's eleven findings with where each one landed. | built |
| [LIVE-TV-DVR-AND-REMINDERS-REVIEW.md](LIVE-TV-DVR-AND-REMINDERS-REVIEW.md) | The eleven recorder, airing, transport, reminder, and recovery findings required before the DVR implementation. | done |
| [LIVE-TV-DVR-VISIBILITY-STATUS.md](LIVE-TV-DVR-VISIBILITY-STATUS.md) | DVR foundation progress plus the web fidelity follow-up: programme recording panels, Activity cards/details, Saved cards and executable browser evidence. | open |
| [DVR-VISIBILITY-IMPLEMENTATION.md](DVR-VISIBILITY-IMPLEMENTATION.md) | Build contract for programme recording indicators, authoritative Activity telemetry, event history, and Saved navigation. | open |
| [DVR-VISIBILITY-REVIEW.md](DVR-VISIBILITY-REVIEW.md) | Adversarial review of DVR visibility, including the blank-list response defect and the design dispositions. | done |
| [LIVE-TV-GUIDE-AND-UI-PLAN.md](LIVE-TV-GUIDE-AND-UI-PLAN.md) | The Live TV page rebuilt — list and grid views, the guide feed, fullscreen and picture-in-picture on every client. | open |
| [LOCAL-LIBRARY-SEARCH.md](LOCAL-LIBRARY-SEARCH.md) | Default local search, reusable classification, optional embedded semantic search, and validation evidence. | open |
| [LIBRARY-CHANNEL-SUBJECT-MATCHING-IMPLEMENTATION.md](LIBRARY-CHANNEL-SUBJECT-MATCHING-IMPLEMENTATION.md) | Subject matching implementation contract and live P1–P4 progress, compiler evidence, review and merge status. | open |
| [LIBRARY-CHANNELS-IMPLEMENTATION.md](LIBRARY-CHANNELS-IMPLEMENTATION.md) | First-release contract for subject schedules, deterministic publication, finite-media playback, and authoring on every client. | open |
| [Channel subject Apple notes](../apple-builds/313-library-channel-subjects.md) | Built | What changed in Apple channel subject authoring? |
| [LIBRARY-CHANNELS-STATUS.md](LIBRARY-CHANNELS-STATUS.md) | Where Library channels is, what is proved, and what remains before promotion. | open |
| [LIBRARY-CHANNELS-PLAYBACK-REPAIR.md](LIBRARY-CHANNELS-PLAYBACK-REPAIR.md) | Repair progress, native-muxer diagnostic, and deployed channel acceptance evidence. | open |
| [WEEKLY-REVIEW-REMEDIATION-STATUS.md](WEEKLY-REVIEW-REMEDIATION-STATUS.md) | Which September 3–9 security, recovery, and playback findings were fixed, and which remain separately scoped capabilities. | done |
| [LIVE-TV-APPLE-TV-NAVIGATION.md](LIVE-TV-APPLE-TV-NAVIGATION.md) | 2026-09-27: the Apple TV Live TV focus graph — why Info/More did nothing in fullscreen, why Up from the guide skipped the stage and Left from the picture lost the row, the five rules the page now keeps, what is deliberately dead, and the physical checklist. | built |
| [LIVE-TV-NATIVE-LAYOUTS-STATUS.md](LIVE-TV-NATIVE-LAYOUTS-STATUS.md) | Three native TV presentations, compact mobile browsing, and the exact implementation evidence. | open |
| [LIVE-TV-NATIVE-LAYOUTS-IMPLEMENTATION.md](LIVE-TV-NATIVE-LAYOUTS-IMPLEMENTATION.md) | Build contract for three selectable TV presentations and the compact iOS and Android Live TV layout. | open |
| [LIVE-TV-NATIVE-LAYOUTS-PROPORTIONS-REVIEW.md](LIVE-TV-NATIVE-LAYOUTS-PROPORTIONS-REVIEW.md) | Why the Apple TV, Google TV and phone Live TV screens have the wrong proportions — five causes with line anchors, the numbers that fix them, and the renders. | open |
| [LIVE-TV-PROPORTIONS-IMPLEMENTATION.md](LIVE-TV-PROPORTIONS-IMPLEMENTATION.md) | The two-PR build plan for the approved TV and phone proportions — constants per platform, file ownership, acceptance screenshots. | open |
| [LIVE-TV-GUIDE-AND-START-RELIABILITY.md](LIVE-TV-GUIDE-AND-START-RELIABILITY.md) | Why the guide is empty after every deploy and why Live TV says "wait 90 seconds" with the tuner idle — the diagnosis with fleet evidence, and the durable-guide + ask-the-server-instead-of-waiting fix. | open |
| [LIVE-TV-RELIABILITY-IMPLEMENTATION.md](LIVE-TV-RELIABILITY-IMPLEMENTATION.md) | The plan Opus builds from Paul's four rulings — exact interfaces for the durable guide, the event-driven loop, `request_id`, retire/resume, stray eviction and the barrier removal on all three clients; milestones with acceptance checks and the reviewer's attack list. | open |
| [LIVE-TV-RELIABILITY-STATUS.md](LIVE-TV-RELIABILITY-STATUS.md) | How far the reliability lane has got: milestone by milestone, the deviations from the plan and why, and the evidence recorded for each. | open |
| [LIVE-TV-START-STALL-AND-TVOS-PLAYBACK-SURFACE.md](LIVE-TV-START-STALL-AND-TVOS-PLAYBACK-SURFACE.md) | Why every Live TV start plays a few seconds and then freezes on every client — the measured `-hls_init_time 1` cadence jump, the uniform-1 s-segment fix that keeps the start as fast as the tuner — and the tvOS fullscreen surface redesign: the reveal-layer focus trap, the new band, Info, waiting and paused states, renders, and the two-PR plan. | done |
| [LIVE-TV-START-STALL-AND-TVOS-SURFACE-IMPLEMENTATION.md](LIVE-TV-START-STALL-AND-TVOS-SURFACE-IMPLEMENTATION.md) | The plan Sol builds, v2 after Astra's review — three PRs on one lane: uniform 1 s segments, the listed-media publish gate, progress as the newest listed segment, the rebuilt graph probe, one Android line, the `threshold + 1` lag budget, the controller's `waiting`/behind-live publishers, the band, focus rules, the Info ledger, tests, milestones with acceptance, and the reviewer's attack list. | built |
| [SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md](SETTINGS-NAVIGATION-AND-DEVELOPER-STATUS.md) | What is built, reviewed, and proved for the settings navigation and Developer-page redesign. | open |
| [SETTINGS-NAVIGATION-AND-DEVELOPER-IMPLEMENTATION.md](SETTINGS-NAVIGATION-AND-DEVELOPER-IMPLEMENTATION.md) | Approved build contract for settings navigation, advisory Developer requirements, and explicit feature controls. | open |
| [HOMEVIDEO-PLAN.md](HOMEVIDEO-PLAN.md) | Home video and photos — the `home` libraries. | built |
| [INTEGRATION-PLAN.md](INTEGRATION-PLAN.md) | plurx's side of the Curator pipeline. | built |
| [WINDOWS-PORT-PLAN.md](WINDOWS-PORT-PLAN.md) | Decisions and acceptance contract used to build the native `plurxd.exe`. | built |
| [WINDOWS-PORT-STATUS.md](WINDOWS-PORT-STATUS.md) | What is built, blocked, and proved for the native Windows server effort. | open |

## Notes moved from the front of the docs index

Sharing activation: [Running-cluster activation and SQL transition safety](SHARING-LIVE-ACTIVATION.md) — **open**.
