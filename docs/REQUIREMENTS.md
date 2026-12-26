# Cinema — Product Requirements

Captured from the founding interview (2026-07-19). Each section states the requirement and the decision behind it. Changes to this document are changes to the product.

**Status notes** were added 2026-12-18 against `main` (0.11.0 plus later changes). A **Shipped** note says what exists and where it is specified; **Not built** means no code; **Open** means built with named acceptance or scope remaining. What is still to do lives in the [project backlog](features/PROJECT-BACKLOG.md), not here. The requirement text and its rationale are unchanged unless a change is called out.

## 1. Vision

A media server + client family that recreates what old Plex got right — scan a folder, get a beautiful library, press play on any screen in the house — with modern efficiency (hardware decode everywhere, hardware transcode when needed) and one genuinely new capability: high-availability clustering with shared settings and state.

**Non-goals:** streaming service integration, ads, discovery feeds, any hosted cloud component, any feature that requires an internet account to function. Live television from one locally configured HDHomeRun tuner is in scope and off by default, and so is recording it (§3a). *Changed 2026-09:* the original non-goals also excluded DVR; recording, series rules and reminders for that one tuner shipped, still with no streaming-service aggregation and no cloud guide.

## 2. Media types (v1)

| Type | In v1 | Notes |
|---|---|---|
| Movies | Yes | Editions, extras, collections |
| TV shows | Yes | Series → season → episode; on-deck / continue watching |
| Anime | Yes | First-class, not "TV with weird numbering" — see §6 |
| Music | No | Data model must not preclude adding later. Still not built; the data model has not been changed for it |
| Photos / home video | Yes | `home` libraries, added 2026-07 — see §5a |
| Books and audiobooks | Yes | Added after the interview: `books` libraries hold ebooks (EPUB read in the web, iPhone/iPad and Android apps) and multipart audiobooks, fed by Curator. See [FEATURES.md](FEATURES.md) §1b |
| Recordings | Yes | `recordings` libraries hold finished DVR captures (§3a). Library channels also turn owned titles into continuous channels |

Anime note: the owner's library contained none at the interview; support was a deliberate bet on a popular use case. Practical consequence: anime metadata matching (§6) and the subtitle/audio data model (§3) were designed in from day one. Anime is shipped: AniList matching, absolute numbering and the dual-audio default-track rules. Styled-subtitle rendering is the open piece (see REQ-SUB-2).

## 3. Playback contract

The defining requirement: **the server gets out of the way**.

- **REQ-PLAY-1 — Direct play first.** If the device can natively play the container + video codec + audio codec + resolution/bitrate, the server serves the file bytes (HTTP range requests) and does nothing else. *Shipped.*
- **REQ-PLAY-2 — Remux second.** If only the container (or a subtitle/audio track selection) is the problem, repackage on the fly (e.g., MKV → fMP4/HLS) without touching the video stream. *Shipped;* remux now includes split HLS with separate video and audio renditions, and original lossless tracks kept where the client can take them.
- **REQ-PLAY-3 — Transcode last.** Only when codec/resolution/bandwidth genuinely requires it, transcode using hardware encoders (QSV / VA-API / NVENC / VideoToolbox), including HDR→SDR tone mapping when the display can't do HDR. *Shipped* on all four encoder families plus software; GPU tone-mapping and a pre-transcode cache are in ([PERF-PLAN.md](performance/PERF-PLAN.md)). Adaptive resource admission decides whether this node can take the work, and cluster placement can move it to another node.
- **REQ-PLAY-4 — Per-device capability profiles.** Playback decisions are driven by a device-profile matrix (what each client/device can direct-play), refined by client-reported capabilities. Profiles are data, not code — correctable without releases. *Shipped;* clients also report what the device and its current audio output can decode, and the server weighs that over the static profile.
- **REQ-PLAY-5 — 4K HDR10 / Dolby Vision first-class.** HDR10 direct play wherever hardware allows; DV profile detection (P5/P7/P8) stored per file; sane fallbacks per device (HDR10 base layer where valid, tone-mapped SDR otherwise). No washed-out purple playback, ever. *Shipped and extended:* beyond the requirement, Cinema prepares Dolby Vision full enhancement layers (FEL) for supported players, generates per-shot HDR10+ for DV titles shown as HDR10, and reports exactly what was delivered in Playback info.
- **REQ-PLAY-6 — Lossless audio first-class.** TrueHD/Atmos and DTS-HD MA passthrough where the device chain supports it; clean codec fallback (EAC3/AC3/AAC downmix) where it doesn't, with per-device audio policies in the same profile system. *Shipped;* routes are re-evaluated when the output changes (for example a soundbar over HDMI), and TrueHD Blu-ray tracks fall back to their built-in AC-3 copy untouched.
- **REQ-SUB-1 — Baseline subtitles.** SRT/VTT (text) and PGS/VobSub (image) supported at launch; image subs burn in when the target can't render them. *Shipped;* PGS can also be drawn as an overlay on Apple and Android (`pgs-v1`) without changing the video. Subtitle extraction is shared across a cluster, and downloaded or AI-generated tracks can be added.
- **REQ-SUB-2 — Styled subs (ASS/SSA).** Full styling — fonts, positioning, karaoke — via libass on clients that can, burn-in during transcode elsewhere. May ship as a fast-follow to v1, but selecting original audio with subtitles or a dubbed track on dual-audio anime is a v1 data-model requirement. *Partly shipped:* the track-selection defaults and burn-in of ASS/SSA are in; ASS/SSA is never converted to a native text rendition, and no client renders it with libass, so styling is only preserved by burning in.
- **REQ-PLAY-7 — Trickplay/seek.** Accurate seeking in all modes (direct, remux, transcode); chapter support; resume from watch state on any client. *Shipped:* seeking in all modes, chapters, chapter thumbnails, scrub previews ([SCRUB-PREVIEWS.md](server/SCRUB-PREVIEWS.md)), resume everywhere.

## 3a. Live TV and DVR (one HDHomeRun tuner)

One over-the-air tuner, played live on every first-party client. *Shipped 2026-09 and extended since:* ATSC 1.0 and unprotected ATSC 3.0 played end to end on a real FLEX 4K; see [HDHOMERUN-LIVE-TV-STATUS.md](features/HDHOMERUN-LIVE-TV-STATUS.md). *Changed 2026-09:* the original text said "explicitly **not** a DVR". Recording is now in scope, narrowly: the owner node writes one programme's transport stream from the tuner to a configured DVR root, Recordings is a library, and reminders and series rules exist ([LIVE-TV-DVR-STATUS.md](features/LIVE-TV-DVR-STATUS.md)). There is still no streaming-service aggregation and no cloud guide.

- One HDHomeRun, configured by hand as a private or link-local IPv4. No
  broadcast discovery.
- One cluster node owns the device and is the only one that opens it; every
  other node relays the same stream over the authenticated cluster API.
- Live viewing uses one tuner open and one FFmpeg process per session; a bounded six-segment live
  HLS window; sessions addressed by an opaque capability that carries no
  account bearer. Recording writes the tuner's own stream without an encoder, and back-to-back airings on one channel share one tuner connection.
- Live viewing and recording are separate switches, off by default. Always compiled — there is no build variant — and enabled by
  an administrator as a replicated runtime setting. The Developer card that explains readiness is advisory and never blocks the switch.
- Guide data comes from the HDHomeRun guide service or an operator-supplied XMLTV document and is a feed, never a dependency of tuning.
- DRM-flagged channels are listed and refused. Captions are out of scope until
  a 608/708 fixture exists. ATSC 3.0 reception does not imply the installed
  FFmpeg can decode HEVC or AC-4.
- Losing the owner node ends the live session. Automatic timeout-based takeover
  is out of scope: elapsed time cannot prove a tuner socket closed.
- **Library channels** (added after the interview) make continuous channels from titles the household already owns, for installs with no antenna. They have their own channels page and guide, and need no tuner.

## 4. Users, auth, remote access

- **REQ-USER-1 — Local accounts.** Users and profiles live on the server: per-user watch state, ratings, library access permissions. Admin role for server settings. Argon2id password hashing; token-based client auth. *Shipped,* plus personal access tokens, scoped API keys and an Access tokens page listing every credential. *Open:* per-user library access permissions are not built; every signed-in user sees every library, and a profile hides nothing by rating.
- **REQ-USER-2 — OIDC (optional).** Google and Apple sign-in supported as *optional* identity providers mapped onto local accounts. Never required; the server is fully functional with zero internet. *Not built.* An optional household sign-in delegated to Curator was built and locally qualified; main qualification was still pending when its ledger was last updated ([CURATOR-LOGIN-STATUS.md](features/CURATOR-LOGIN-STATUS.md)).
- **REQ-USER-3 — BYO remote access.** No relay service, no NAT traversal service. Cinema works cleanly behind a reverse proxy (TLS termination, path/host routing), WireGuard/Tailscale, or a plain port forward. Documentation treats Caddy + Tailscale as the blessed paths. *Shipped* as documentation; optional native HTTPS is in Settings → System (physical trust acceptance on every client is still open).
- **REQ-USER-4 — LAN discovery.** Zero-config discovery on the local network (our own mDNS/`_plurx._tcp` + Plex GDM responder for compat clients — see §8). *Shipped;* the apps find servers through Bonjour with a manual-address fallback.
- **REQ-USER-5 — Parental controls.** Content-rating restrictions per profile. (v1.x, not v1.0.) *Not built.*

## 5. Library & scanner

- **REQ-LIB-1 —** Point at folders; scanner identifies movies/shows/anime from filenames and structure (Plex/Jellyfin-style naming conventions honored). *Shipped.*
- **REQ-LIB-2 —** Deep media inspection per file: container, codecs, profiles/levels, bit depth, HDR metadata (HDR10/HDR10+/DV profile), audio layouts, subtitle tracks — this feeds the playback decision engine directly. *Shipped,* including every Dolby Vision RPU extension level and per-shot HDR10+ facts.
- **REQ-LIB-3 —** Watch folders for changes (inotify + periodic rescan); incremental, resumable scans that don't hammer shared storage. *Partly shipped:* incremental, resumable, scheduled reconcile scans and targeted scans of one path (used by Curator) are in; **live filesystem watching is not built** and the inotify half of this requirement is dropped in favour of those, which cover "something changed and said so" and "something changed and didn't".
- **REQ-LIB-4 —** Multiple versions per item (4K + 1080p editions), multi-part files, extras/trailers. *Shipped* for editions and multipart files (including audiobooks); extras and trailers are recognised by name and left out of the library, not surfaced.

## 5a. Home video & photos (`home` libraries)

Added 2026-07. Camera files — phone clips, camcorder dumps, scanned photos —
have no metadata provider to match against, so this library kind trusts what
is on disk and nothing else. Full design record: [HOMEVIDEO-PLAN.md](features/HOMEVIDEO-PLAN.md). *Shipped:* all six requirements below are implemented.

- **REQ-HOME-1 — Folders are the organization.** The directory tree is mirrored
  as browsable folder items (`2019/Beach Trip` → nested groups); loose files at
  a root stand alone. No albums, no playlists-as-events, no configuration —
  how the owner arranged the files *is* the answer.
- **REQ-HOME-2 — The NFO is a one-time seed, not a data backend.** A
  Kodi-dialect `<basename>.nfo` is read the first time a clip is ingested and
  never again; after that the DB owns the metadata. Cinema never writes an
  `.nfo` (or anything else) into a library path. A sidecar added later still
  seeds, because the check is on the item, not on the file's size and mtime.
- **REQ-HOME-3 — No provider ever runs against a home library.** There is
  nothing to match "Christmas 2019.mp4" against, and a false match would be
  worse than nothing. Artwork is local: art beside the file wins, otherwise a
  frame grab, cached like any other poster.
- **REQ-HOME-4 — Capture date is the organizing fact.** `recorded_at` comes
  from the NFO, then the container's `creation_time` (EXIF for photos), then a
  date on the filename, then mtime — and "date recorded" is the default sort.
- **REQ-HOME-5 — In-UI editing, scoped to home libraries.** Admins edit title,
  date, description, and tags; the endpoint refuses items elsewhere, since a
  provider-owned field would be overwritten by the next refresh (that case is
  REQ-META-5's fix-match UI, not this).
- **REQ-HOME-6 — Photos are scanned, dated, thumbnailed, and viewed.** Nothing
  else in v1: no editing, no rotation, no favorites, no face or object
  detection. Home libraries are not exposed through the Plex façade.

## 6. Metadata

- **REQ-META-1 — TMDB** primary for movies and TV (artwork, cast, ratings). *Shipped.*
- **REQ-META-2 — TVDB** supported for TV, especially libraries organized around TVDB IDs/ordering. *Not built;* TMDB covers TV and TVDB ordering is not offered.
- **REQ-META-3 — AniDB/AniList** for anime: absolute episode numbering, cours/split-seasons, romaji/English/native titles, correct specials handling. An item matched as anime uses anime-correct ordering rules, not forced TVDB season shapes. *Shipped with AniList only;* AniDB is not used.
- **REQ-META-4 —** Local artwork respected (poster.jpg, fanart, theme). Provider metadata cached locally so a scanned library keeps working offline indefinitely. *Shipped.* (.nfo sidecar support: for `home` libraries only, as a one-time seed — REQ-HOME-2.)
- **REQ-META-5 —** Manual match/fix-match UI in the web app; ID badges (tmdb/tvdb/anidb) stored per item. *Shipped* for TMDB (movies and series, per file, without Curator); custom tags were added alongside.

## 7. High availability — the cluster contract

- **REQ-HA-1 — Topology: 1 or 3+.** Single node uses the same one-voter replicated path as HA with zero required configuration and stays within the latency, memory, write-rate, and disk-growth budgets in [CLUSTERING-PLAN.md](cluster/CLUSTERING-PLAN.md) §1, measured in M0. HA requires 3+ nodes (odd counts recommended) for raft quorum. **2-node HA is explicitly unsupported** — documented clearly, with the recommendation to add a cheap third voter (Pi/NAS-class) if desired later; no witness process in v1. *Shipped:* the cluster reports two voters as a reconfiguration waypoint, never redundancy. Non-voting **learners** (read and media workers that replicate but hold no vote) were added; a learner never counts toward quorum and must be promoted to become a voter. *Open:* the single-node budgets are measured by `make cluster-growth` and the M0 baselines.
- **REQ-HA-2 — Active-active.** All nodes serve API traffic and streams concurrently against the same media on shared storage (NFS/SMB/clustered FS mounts — media storage HA is the operator's domain, not Cinema's). *Shipped:* any node serves any request, and Remote media placement can run a stream's work on another node.
- **REQ-HA-3 — Replicated state.** Users, settings, library metadata, watch state, and playback-session state replicate across nodes via embedded consensus. **No external database, broker, or coordinator — ever.** Three copies of the same binary discover each other and form the cluster. *Shipped:* embedded Hiqlite (Raft); standalone installs use native SQLite and can be upgraded in place to the replicated store, with exact parity checks and rollback.
- **REQ-HA-4 — The failover promise.** A node dying mid-stream costs the viewer seconds: the client retries against a surviving node, which picks the session up from replicated state and resumes at position — including in-flight *transcode* sessions (deterministic segmenting makes any node able to regenerate any segment). Settings/watch-state writes survive any single-node loss (3-node cluster) with zero data loss once acknowledged. *Built, acceptance open:* singleton job fencing, Session takeover and the failure-injection suites (`plurx-cluster-check`) are in the tree; Session takeover is a cluster feature switch. The full physical power-pull corpus in [CLUSTERING-PLAN.md](cluster/CLUSTERING-PLAN.md) §6.10 and the exit demo in [ROADMAP.md](ROADMAP.md) have not been recorded as complete there.
- **REQ-HA-5 — Cluster UX.** Nodes share one logical identity: one server name, one settings surface, cluster health visible in the admin UI. Adding a node = install binary, paste a join token. *Shipped:* Settings → Cluster has + Add node, promotion, removal, health, a replicated server name, backup and restore, and rolling-upgrade rules ([OPERATIONS.md](OPERATIONS.md)). Clients see one server by default; an admin can show the nodes instead, and can give the web app one public address ([CLUSTER-IDENTITY-OPERATIONS.md](cluster/CLUSTER-IDENTITY-OPERATIONS.md)).
- **REQ-HA-6 — Client failover.** Clients receive the node list and fail over client-side; deployments may also front the cluster with a VIP (keepalived) or k8s Service/Ingress — both documented. *Shipped:* the Apple and Android clients save the node list, sign in through any listed node, and retry reads and media on another one; a write is never replayed. The web app has no client-side node list and relies on its public address, the ingress and server-side proxying. HAProxy, keepalived and Kubernetes Service examples are in [`deploy/cluster-routing/`](../deploy/cluster-routing/README.md). The node list holds committed voters only, so a learner is never a client failover origin.

## 8. Plex API compatibility

The compatibility façade lets third-party Plex clients connect directly to Cinema with local credentials. The optional source connector imports libraries from Plex servers through linked Plex accounts.

- **REQ-PLEX-1 — Tier 1 (v1 target): direct-connection clients.** Implement the PMS HTTP surface used by clients that support manual/direct server connections with no plex.tv account: **Composite for Kodi, PlexKodiConnect, python-plexapi tooling, Home Assistant.** *Shipped* as `plurx-compat-plex`; python-plexapi is the validated reference. Requires: GDM discovery responder, `/identity`, library sections/metadata browsing, image transcoding, direct part serving, `/video/:/transcode/universal/decision|start.m3u8`, timeline/scrobble progress, search, playlists; XML default + JSON via `Accept`; `X-Plex-Token` mapped to Cinema tokens. Since Sept 2025 Plex publishes **official API docs** (developer.plex.tv), making this dramatically more tractable.
- **REQ-PLEX-2 — Reality check (recorded 2026-07-19): Infuse, VidHub, Symfonium, and all official Plex apps cannot connect without plex.tv sign-in.** Serving them would require emulating plex.tv itself (PIN auth, resources endpoint) plus DNS redirection on the client's network — fragile and adversarial. **Tier 2 (plex.tv emulation) is explicitly deferred**; revisit only after Tier 1 proves out. It is still deferred. Mitigation: Apple TV users got Kodi(+Composite) first and now have the native tvOS app; Cinema's own clients are the long-term answer. A separate experimental Jellyfin façade (off by default, Settings → Integrations) is the route to Infuse; see [CLIENTS.md](CLIENTS.md) §3.
- **REQ-PLEX-3 —** Compat layer is a *translation façade* over the native API — no Plex-isms leak into core data models. **The façade** (`plurx-compat-plex`) never contacts plex.tv. GDM responder answers only on LAN interfaces. Plex wire types stay in `plurx-compat-plex` and `plurx-plex`. *Shipped.*
- **REQ-PLEX-4 — Plex source connector.** An administrator can import a Plex Media Server their linked Plex account reaches as a Shared Libraries source; its titles browse and play like any other shared source. The connector (`plurx-plex` and `plurxd-http`’s `plex_source`) is the **only** component that contacts plex.tv, and does so server-side only: when a user links their own Plex account (PIN link), when an administrator lists or imports servers, and when a viewer's own link is asked which servers it reaches. Plex tokens are sealed at rest, are sent only in the `X-Plex-Token` header, and never reach a client, a log line or a response. It never bypasses Plex's own entitlement (remote playback, a viewer's share). Generic layers stay source-neutral: shared-library pages and generic refusal codes name no source product, and a Plex-only failure travels as a neutral `reason` on a generic code; Plex wording appears only where the code, screen or data is Plex's (`sharing_plex_*` codes, Settings → Account's Plex card, Plex log reasons and `plurx_plex_source_*` metrics). Plex adjunct rows in `plurx-core` (`plex_source`, `sharing_plex_sessions`, `plex_accounts`) are typed adjunct storage, not Plex wire types, and are allowed. Detail: [features/PLEX-SOURCE-CONNECTOR-PLAN.md](features/PLEX-SOURCE-CONNECTOR-PLAN.md), operations: [features/PLEX-SOURCE-CONNECTOR-OPERATIONS.md](features/PLEX-SOURCE-CONNECTOR-OPERATIONS.md).

## 9. Deployment targets (all first-class)

| Target | Requirement |
|---|---|
| Docker / Compose | Official multi-arch images (amd64/arm64); documented GPU/QSV device passthrough; example HA compose |
| Bare metal | Single static binary + systemd unit; Linux amd64/arm64 first, macOS/Windows server later |
| Kubernetes | Helm chart: StatefulSet (3 replicas), pod anti-affinity, device-plugin notes for GPU transcode |
| NAS packages | Unraid template + TrueNAS SCALE app first (Docker-based); Synology/NAS native packages later |

*Shipped 2026-12:* the Docker image is built for linux/amd64 and linux/arm64, and Compose is the default install (`make install-docker`). Bare metal covers more than planned: Debian/Ubuntu `.deb` and Fedora/RHEL 9+ `.rpm` packages (amd64, arm64) with a systemd unit, a macOS arm64 installer and menu-bar tray, and a native Windows x64 service; an install script and a Raspberry Pi 5 setup (`make pi-setup`) sit alongside. An Unraid template is in [`deploy/`](../deploy/README.md#unraid). **Not built:** a Helm chart (Kubernetes and TrueNAS get a documented Service/Ingress pattern and rules for per-voter storage, not a chart), a TrueNAS catalogue app, and Synology packages.

- **REQ-OPS-1 —** Prometheus `/metrics`, structured logs, health/readiness endpoints per node + cluster. *Shipped* (`/healthz`, `/readyz`, per-node and cluster status, Activity, Logs).
- **REQ-OPS-2 —** Config = sane defaults + one file + env overrides; secrets never logged; settings edited in the web admin replicate cluster-wide. *Shipped.*
- **REQ-OPS-3 —** Online upgrades: rolling node upgrades within a minor version; state migrations are forward-safe. *Shipped:* a cluster protocol range, an upgrade fence that refuses to narrow it while a running binary is unproven, and documented one-node-at-a-time upgrades.

## 10. Client platforms

Hybrid strategy (detail and the current platform matrix in [CLIENTS.md](CLIENTS.md)): a browser app served by the daemon that doubles as the admin UI; native Swift for iPhone, iPad and Apple TV; Kotlin + Media3 for Android phones, tablets, foldables and Android/Google TV (covers Sony and Shield). **Web app shipped first.** *Plan changed:* the shared web core was meant to seed Samsung Tizen and LG webOS ports, and BrightScript/SceneGraph was meant to cover Roku; none of those three has been started, and the Linux player (Dolby Vision) and the Raspberry Pi HDMI player were added instead. Third-party Plex clients (Tier 1) still cover living rooms that have no native app.

## 11. Posture & constraints

- **Team:** solo + AI pair programming, steady nights-and-weekends cadence → roadmap must be small, always-shippable increments; every phase ends with something usable.
- **License:** Apache-2.0, adopted 2026-09-17 after a full dependency audit ([THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md)). Nothing in the graph forecloses it: GPL ffmpeg is invoked as a subprocess, not linked, and `make license-check` keeps it that way.
- **Quality bar:** playback correctness (HDR color, audio sync, seek accuracy) outranks feature count. A small library that plays flawlessly beats a big one that stutters.
