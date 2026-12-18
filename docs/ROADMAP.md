# Cinema — Roadmap

For the current project queue, read [Project backlog](features/PROJECT-BACKLOG.md).
It reconciles detailed plans with their newer delivery records; the phases below
keep their original scope and rationale, annotated with what shipped. Status
was reconciled against `main` and the changelog on 2026-12-18. This page does not
schedule future work: where a phase is unfinished it says what is shipped and
points to the plan or the backlog. [STATUS.md](../STATUS.md) lists what is being
built now.

Sized for one developer + AI pair at a steady cadence. Every phase ends with something you actually use in your own living room — no phase is "infrastructure only" except where the infrastructure *is* the product (Phase 4). Phases are gates: a phase's exit criteria must hold before the next starts, but item order inside a phase is flexible.

## Phase 0 — Skeleton (small) ✅ DONE

Repo scaffolding: cargo workspace (`plurxd`, `plurx-core`, `plurx-compat-plex`), CI (fmt/clippy/test, cross-compile amd64+arm64), Docker image build, `docs/` as the source of truth. The `Store` trait boundary exists from the first commit (single-node SQLite behind it) so Phase 4 is a backend swap, not a rewrite.

**Exit:** `plurxd` runs, serves `/healthz` and an empty native API, in Docker and as a bare binary. ✅

## Phase 1 — It plays (the old-Plex kernel) ✅ DONE

- ✅ Scanner v1: movies + TV naming (Plex/Jellyfin + scene styles), ffprobe inspection (codecs/HDR/audio/subs), incremental rescan by size+mtime, vanished-file reconcile. (Live inotify watch was deferred and never built; scheduled and targeted scans cover the flow.)
- ✅ Metadata v1: TMDB agent (title+year matching, movie/show/episode), artwork caching, offline-safe when no key set. (Manual fix-match UI shipped later, for TMDB.)
- ✅ Native API v1: auth (local accounts, Argon2id, tokens, first-run setup), library CRUD, browse (grids, detail, hubs), item detail with files, search (FTS5), watch progress/scrobble, artwork, scan status.
- ✅ Playback v1: decision engine + data-driven device profiles, direct play (HTTP range), on-the-fly MKV→fMP4 remux (`-c:v copy`, audio-only transcode fallback), watch state + resume (client-seek for direct, server fast-seek for remux).
- ✅ Web app v1: embedded SPA — login/setup, library grid/detail, in-modal `<video>` player, continue-watching, search, admin (libraries, scan, TMDB key).

**Exit:** ✅ a real library, browsed and played (direct/remux) in a browser, resume working — verified end to end in a real (Playwright) browser: WebM streamed from the direct endpoint decoded and played to completion; MKV→fMP4 remux produces valid h264+aac; 49 tests green. Multi-user accounts exist, so "someone other than the developer" is supported. (No OpenAPI description was ever produced; [API.md](API.md) is the specification. Live file watching was dropped, see Integrations below.)

## Phase 2 — Old-Plex parity ✅ DONE

- ✅ Transcode pipeline: hardware encode (validated NVENC/QSV/VA-API/VideoToolbox + software x264 fallback), bitrate ladder, HDR→SDR tone-map (zscale default, libplacebo opt-in), text/ASS sub burn-in, HLS session lifecycle + reaper. (Bitmap-sub burn-in and GPU filter graphs followed; see Performance.)
- ✅ Audio policies: downmix + per-profile codec handling in transcode.
- ✅ Anime: AniList agent (no key), anime detection + absolute-numbering ordering, dual-audio default-track rules (tracks module). (ASS styled rendering on clients was not built; ASS/SSA tracks burn in. See Phase 6.)
- ✅ On-deck refinement: next-up episodes hub. **Deferred and still not built:** TVDB agent (TMDB covers TV) and movie collections.
- ✅ **Plex-compat Tier 1**: GDM responder + PMS endpoint subset; validated end-to-end with python-plexapi (the reference client). 
- ✅ Ops v1: Prometheus `/metrics`, structured logs, config file + env, Docker/Compose + bare-metal systemd + Unraid templates. (No TrueNAS catalogue app; TrueNAS runs the Docker image.)

**Exit:** ✅ old Plex, honestly replaced for movies/TV/anime on LAN — verified: HEVC/HDR10 transcodes to tone-mapped SDR HLS and plays; python-plexapi browses + direct-plays + marks watched; anime scans with absolute numbering and AniList metadata; watch state (resume, continue-watching, next-up) is trustworthy. 84 tests, clippy clean.

## Phase 3 — Cluster spike (decision gate) ✅ DONE

Time-boxed spike, not a feature phase. Full findings in [PHASE3-SPIKE.md](cluster/PHASE3-SPIKE.md).

- ✅ **Store backend decided: hiqlite 0.14.** API (`execute`/`query_map`/`txn`) maps onto the existing rusqlite row mappers; compiles clean in the workspace; a live node ran migration + raft insert + typed read-back; upstream's suite proves 3-node replication + self-heal. openraft fallback not needed.
- ✅ **Deterministic-segment behavior measured** against CFR, sparse-keyframe, and VFR sources: any node produces a valid segment N (accurate seek even with keyframes only at 0/10 s); independently-produced segments sequence to the correct 12.000 s via the playlist; same segment is byte-identical across runs (`threads=1`).
- ✅ **Sharp edges + fallback scoped:** PTS resets and one audio-boundary discontinuity at a *failover* (not normal playback) → emit `EXT-X-DISCONTINUITY`. The "restart-at-position" contract turned out to be the clean primary design, not a fallback.

**Exit:** ✅ written decision recorded (this doc + ARCHITECTURE §2 updated). Phase 4 adds `HiqliteStore: Store` behind the unchanged trait, replicated session recipes, and client-retry failover.

## Home video & photos ✅ DONE

Its own shippable slice, between Phase 3 and Phase 4 — HA-neutral (no new
replication classes; scan and local artwork ride the already-planned
leader-scheduled singleton). Design record: [HOMEVIDEO-PLAN.md](features/HOMEVIDEO-PLAN.md),
scope in [REQUIREMENTS.md](REQUIREMENTS.md) §5a.

- ✅ **Migration v6:** `libraries`/`items` rebuilt to drop the kind CHECKs (SQLite can't alter one); `recorded_at`, `tags`, `nfo_seeded_at`; FTS recreated over tags. The migration runner now disables FKs around each migration and runs `foreign_key_check` after.
- ✅ **Scanner `home` arm:** folder mirroring, photo candidates, filename-verbatim titles, the recorded-date ladder, folder-chain pruning.
- ✅ **NFO as a one-time seed:** Kodi `<movie>` dialect, lenient parser, seeded at most once per item — never re-read, never written.
- ✅ **Photos:** EXIF dates, thumbnails, range-served originals, a lightbox; excluded from *Recently added*.
- ✅ **Local artwork:** art beside the file wins, else an ffmpeg frame grab; folders inherit a child's poster.
- ✅ **Editing:** `PATCH /api/v1/items/:id` (admin, home libraries only) + the edit modal.

**Exit:** ✅ browse folders, play clips, view photos, edit metadata, thumbnails everywhere.

## Integrations — Cinema's side of the Curator pipeline ✅ DONE

Another shippable slice, HA-neutral (targeted scans ride the same
leader-scheduled scanner singleton as full scans). Design record:
[INTEGRATION-PLAN.md](features/INTEGRATION-PLAN.md); the master plan lives in Curator's
repo. Behaviour in [FEATURES.md](FEATURES.md) and [INTEGRATION.md](INTEGRATION.md).

- ✅ **Migration v8 — scoped API keys:** `plx_…`, SHA-256 at rest, shown once, scope list, admin CRUD. A second credential kind, so another application never needs a token that IS a user.
- ✅ **Targeted scan:** `scan_path` indexes one path and **never prunes** — the property that separates it from a full scan, and the one whose absence would eat a library.
- ✅ **`POST /api/v1/scan`:** path → library resolution (longest root wins), 200 with report + placed items, 202 + `request_id` when busy (queued, not dropped), `GET /api/v1/scan/requests/{id}` to poll, `correlation_id` echoed and logged on `plurxd::integrate`.
- ✅ **Scheduled reconcile scan:** per-library intervals with completion-stamped clocks — the slow sweep underneath the fast path, catching what nobody announced.
- ✅ **Migration v9 — enrich by id:** an id the caller supplied is used directly (movie/show detail; an IMDb id resolved in one lookup) and the title search is skipped, because the search is the step that can be wrong and a wrong TMDB id does not stay local — Trakt sync matches on it too. `metadata_at` replaces "has an id" as the enrichment marker: an item that *arrives* carrying an id needs enriching, not skipping.

**Exit:** ✅ Curator finishes an import and the file is in the library seconds
later, carrying the ids Curator already knew, with one `correlation_id`
traceable across both applications.

- ✅ **Coming-soon rail (master plan §11.2):** `GET /api/v1/coming-soon` proxies Curator's calendar server-side with a Curator API key from DB settings, cached 15 minutes, rendered as a home rail. Read-only, one endpoint, no Curator changes. The proxying *is* the feature: that key can edit Curator's library, so it never reaches a browser.

**Still to come from the master plan §11.1:** Cinema pushing watch state back
to Curator (monarr). Deliberately not started — the plan lists three open questions
(per-profile policy shape, multi-user semantics, and whether "watched" should
ever gate deletion automatically) that are decisions, not implementation.

**Live file watching was not built**, and is off the critical path. What shipped instead — scheduled scans plus targeted scans — covers both
"something changed and said so" and "something changed and didn't". A watcher
would improve only the case where a human moves files by hand *and* wants it
noticed sooner than the reconcile interval.

## Performance — start latency, 4K, pre-cache ✅ M0–M3 DONE

Design record: [PERF-PLAN.md](performance/PERF-PLAN.md) — where the seconds go when you
press Play, and the milestones that get them back: instrument first (M0),
single-node pacing/buffer/segment fixes (M1), GPU tone-mapping end to end
(M2), the pre-transcode cache (M3), and cluster transcode — placement,
restart-at-boundary failover, distributed pre-caching (M4). HA-neutral
through M3.

- ✅ **Weekend 1 shipped 2026-07-28:** telemetry (encode speed, TTFF/stall
  beacons, session status endpoint), chapters moved to scan time,
  burst-then-hold pacing replacing `-re`, the ahead-window suspend, and the
  progress-aware watchdog.
- ✅ **Reviewed 2026-07-28**, two rounds: [PERF-PLAN-REVIEW.md](performance/PERF-PLAN-REVIEW.md)
  → [PERF-REVIEW-RESPONSE.md](performance/PERF-REVIEW-RESPONSE.md) →
  [PERF-REVIEW-ASSESSMENT.md](performance/PERF-REVIEW-ASSESSMENT.md). The plan carries
  the corrected contracts and a decisions ledger (PERF-PLAN §8.6).
- ✅ **M1 complete 2026-07-28:** the correction pass (PERF-PLAN §2.8), the
  fixture-matrix benchmark, 2-second segments, bounded rate control on every
  encoder family with a probe that runs the production arguments, and the
  first encoder-aware Auto rung instead of 720p for everything. The original
  hardware ceiling was 1080p; the 2026-08-21 correction now preserves known
  SDR source geometry up to 2160p and leaves HDR at the separately measured
  1080p output point. Measured on the corpus: the CPU tone-map chain costs a
  quarter of the pipeline's throughput (0.98× → 0.71× at 4K), which is what
  takes a 4K HDR session below realtime.
- ✅ **M2 complete 2026-07-29:** GPU tone-map candidate graphs, the real-HDR
  boot probe, per-session routing and downgrade, and racing-safe hardware
  admission all shipped. The media1 acceptance run measured the QSV path at
  4.89× the CPU chain while holding the bitrate bound.
- ✅ **M3 complete 2026-07-28:** the resumable pre-transcode producer, LRU
  budget, viewer preemption, cache-hit VOD serving, offline-package pinning,
  and active-reader eviction protection are shipped. Cached TTFF and seek
  measurements remain operational evidence, not unfinished implementation.
- **M4 and what followed:** the cluster-transcode chapter was delivered as
  cluster features rather than as one milestone: Remote media placement,
  Session takeover and shared subtitle extraction (switches in Settings →
  Cluster), plus adaptive resource admission with per-node ceilings (Settings →
  System → Resources) and the Activity page's Starts and Nodes views. Rolling
  and split HLS, the shared index cache and prepared Dolby Vision enhancement
  upgrades shipped in the same period. Distributed overnight
  pre-caching is not recorded as built. The PERF-PLAN header still says M4 waits
  on Phase 4; the cluster documents and [OPERATIONS.md](OPERATIONS.md) are the
  newer record.

## Ebook reader — consumption inside Cinema ✅ M0–M3, M5 DONE; M4 and M6 acceptance open

The executable plan is [EBOOK-READER-PLAN.md](clients/EBOOK-READER-PLAN.md). Cinema
owns the read/resume/offline loop while Curator keeps acquisition and Runner
keeps transfer. Beyond the plan, Books libraries also hold multipart
audiobooks, which play through the ordinary playback path on web, Apple and
Android ([FEATURES.md](FEATURES.md)).

- ✅ **M0 complete 2026-08-20:** Curator book imports now trigger an exact-path
  Cinema Books scan and retain the returned item identity.
- ✅ **M1 complete 2026-08-20:** revision-bound per-user locators, SQLite and
  Hiqlite parity, authenticated reading-state routes, stale-write protection,
  and Apple/Android API models are shipped.
- ✅ **M2 complete 2026-08-20:** the bounded, revision-scoped EPUB publication
  API and in-app web reader ship Read/Resume, TOC, search, preferences,
  explicit completion, durable paragraph restoration, and hostile-content
  browser proof without changing A/V playback.
- ✅ **M3 complete 2026-08-20:** iPhone/iPad and Android phone/tablet now host
  the shared reader behind memory-only authentication and same-origin native
  navigation guards. Simulator/JVM plus real-browser contracts prove profile
  isolation, semantic headings, close flushing, and the same paragraph after
  font and orientation changes; tvOS and Google TV expose no reader action.
- ◐ **M4 offline reading, code complete, device drill open:** iPhone/iPad and
  Android phone/tablet keep an atomically published, profile/revision-scoped
  original EPUB, open it through a token-free local publication surface with
  the server stopped, and reconcile the newest offline locator when the server
  returns. Automated storage, security, process-death, and sync contracts are
  green; the physical airplane-mode/reconnect drill has not been recorded.
  Televisions stay deliberately excluded.
- ✅ **M5 complete 2026-08-21:** Cinema persists source-ranked author, cover,
  work, edition, and medium facts from bounded EPUB packages or explicit
  Curator hints. SQLite v21 and replicated v7 have tested upgrade paths;
  title/author similarity never creates an edition relation, and the paired
  Curator handoff carries the exact identifiers.
- ◐ **M6 format expansion:** one server-owned registry drives every client
  action and the checked-in support table in [CLIENTS.md](CLIENTS.md). EPUB is
  Read on web, Apple and Android. iPhone and iPad also Read PDF online
  (PDFKit, authenticated exact-revision temporary bytes, page-locator resume,
  local search, explicit completion, protected-document refusal). Every other
  format, and PDF on web and Android, is Open in… only. Physical VoiceOver and
  representative-device PDF acceptance remain.

## Phase 4 — HA for real (IN PROGRESS)

The executable handoff is
[CLUSTERING-PLAN.md](cluster/CLUSTERING-PLAN.md): it separates node identity from the
logical server first, then brings up the one-voter replicated store before
membership, singleton jobs, session takeover, and failure drills.

M0–M3 are complete and in the tree: identity, the one-/three-voter Hiqlite
proofs, the complete 120-method replicated Store backend, exact import parity
and failure-injected one-voter activation, and the membership surface (join
tokens, learner-to-voter growth, removal, health, one replicated server name).
SQLite remains the standalone store and the rollback source; installs upgrade
in place and normal daemon boots select the activated replicated store.

- ✅ **M0 complete 2026-08-07:** local node identity, rollback-tolerant
  cluster configuration, Hiqlite decision/cost record, deterministic-SQL guard,
  and the semantic spike are merged.
- ✅ **M1a complete 2026-08-07:** the backend-neutral `Arc<dyn Store>` contract
  inventory and replicated transaction/CAS policy are merged.
- ✅ **M1b complete 2026-08-07:** settings, users/tokens, and API keys replicate
  across three voters with schema preflight, replica digests, and induced
  follower/leader/quorum-loss coverage.
- ✅ **M1c complete 2026-08-08:** libraries, media, watch state, node-local FTS,
  root identity, and atomic bounded reconciliation are merged in PR #88.
- ✅ **M1d complete 2026-08-08:** the 120-method backend, shared three-voter
  contract factory, multi-writer Trakt/outbox safety, offline/cache identity
  guards, and the progress coalescer passed the full PR #90 review and CI
  sequence. The bounded post-coalescer gate now drives 10,000 incoming beats
  across 80 streams at a five-second logical cadence, commits 5,040 physical
  writes over 620 seconds per stream, and records 4,441,360 bytes (444.136
  bytes/beat) of growth after production-threshold compaction against a
  512-byte/beat budget. `make cluster-growth` reproduces the measurement; its
  uncoalesced 10,000-write control violates both the commit and byte limits.
- ✅ **M2 complete 2026-08-14:** content-addressed backup and fresh-target
  import preserve v14 through current durable rows, rebuild derived FTS, prove
  exact parity, then publish a fsynced marker and atomically activate one-voter
  Hiqlite. Four killed boundaries prove the next boot chooses either unchanged
  SQLite or the completed replicated target.
- ✅ **M3 complete:** bounded single-use join admission, real learner-to-voter
  growth, replicated node records, safe removal with deliberate offline-work
  resolution, node-specific discovery (Bonjour/GDM), and an Activity surface
  that names the node doing each delivery and every voter that did not answer.
  A non-voting **learner** role (read and media workers that replicate without
  a vote) was added on top, with readiness, promotion, removal and a
  real-process lifecycle proof.
- ◐ **M4–M7 built in part:** singleton job fencing and expiry takeover
  (`job_lease`), the cluster features (Remote media placement, Session
  takeover, Local catalogue reads, the clock guard, shared subtitle tracks),
  quorum-aware backup and restore, a protocol range with a rolling-upgrade
  fence, the rebuilt Settings → Cluster page, ingress/VIP examples in
  [`deploy/cluster-routing/`](../deploy/cluster-routing/README.md), and
  Apple/Android media failover node lists are all in the tree and described in
  [OPERATIONS.md](OPERATIONS.md). `plurx-cluster-check` runs the loss,
  membership, singleton and serving-partition drills as real processes.
  CLUSTERING-PLAN's own milestone header was last revised 2026-08-25 and does
  not record M4–M7 as complete, and the physical failure-drill corpus has not
  been recorded as passed. Web has no client-side node list. Read the
  plan and [PROJECT-BACKLOG.md](features/PROJECT-BACKLOG.md) before treating any
  of M4–M7 as done. No Helm chart exists.

**Exit (not yet recorded as met):** the demo that defines the project — pull the power on a node mid-movie; playback resumes within seconds; settings/watch state show zero loss; `docker compose up` a 3-node cluster from the README in under 10 minutes.

## Live TV — one HDHomeRun tuner, and a DVR ✅ DONE

Not a reversal of the "no live TV" non-goal so much as a narrowing of it: no
streaming-service aggregation and no discovery feed. One over-the-air tuner,
played live on every first-party client, off until an administrator turns it
on. The plan and its contract are
[HDHOMERUN-LIVE-TV-PLAN.md](features/HDHOMERUN-LIVE-TV-PLAN.md); the running state is
[HDHOMERUN-LIVE-TV-STATUS.md](features/HDHOMERUN-LIVE-TV-STATUS.md).

- ✅ **M1 device, settings, lineup** — one manually configured private IPv4
  device; generation-fenced replicated settings; sanitized lineup with DRM
  channels listed and refused.
- ✅ **M2 live HLS and cluster relay** — one tuner GET and one FFmpeg process
  per session, a bounded six-segment window, owner-bound capabilities, signed
  relay and control between voters, idle and progress timeouts, activity and
  metrics.
- ✅ **M3 web client** — a live-only controller with explicit controls, frame-
  based progress, and a durable ownership marker that survives a page restart.
- ✅ **M4 Apple and Android** — iOS/tvOS and a dedicated Media3 Android player,
  each with the same uncertainty barrier and the runtime-only Developer card.
- ✅ **M5 acceptance** — the hardware pass ran on a real HDHomeRun FLEX 4K
  (2026-09-05): ATSC 1.0 and unprotected ATSC 3.0 play end to end, three
  defects it found were fixed, and protected ATSC 3.0 is refused by design.
  The status ledger lists the Android television instrumentation that was
  outstanding at that time.
- ✅ **DVR (added after the plan, 2026-09)** — record one airing or a series
  rule, reminders, manual timers, a `recordings` library that any node serves,
  and recording state in guide cells and Activity, on web, Apple and Android
  ([LIVE-TV-DVR-STATUS.md](features/LIVE-TV-DVR-STATUS.md)). Tuner hardware
  verification of recording is separate evidence
  ([DVR-HARDWARE-VERIFICATION-PROMPT.md](clients/DVR-HARDWARE-VERIFICATION-PROMPT.md)).
- ✅ **Library channels (added after the plan)** — continuous channels built
  from owned titles, with their own guide and player
  ([LIBRARY-CHANNELS-STATUS.md](features/LIBRARY-CHANNELS-STATUS.md)).

**Exit:** a real antenna on a real tuner plays on a phone, a browser, and a TV;
the numbers in the documentation come from that device rather than from a
fixture; and every tuner comes back when the last viewer walks away. The
status ledger records the 2026-09 hardware pass against this exit.

## Phase 5 — Native clients (order: cheapest coverage first) ◐ PARTLY DONE

1. ✅ **Android/Google TV (Kotlin/Media3)** — one adaptive APK for phones, tablets, foldables and televisions; true MKV direct play; trivial sideload. Parity record: [ANDROID-CLIENT-PARITY.md](clients/ANDROID-CLIENT-PARITY.md).
2. ✅ **Apple TV (Swift/AVPlayer)** — server-remux strategy; TestFlight cadence. Shipped together with iPhone and iPad as one SwiftUI source tree ([APPLE-CLIENT-PARITY.md](clients/APPLE-CLIENT-PARITY.md)).
3. ○ **Tizen + webOS ports** of the web core — not started; no code in the repository.
4. ○ **Roku (SceneGraph)** — not started.

Each shipped client came with its device profile, runtime capability probe, media failover node list and the shared playback-correctness fixtures. The current platform matrix, including the clients added outside this plan, is in [CLIENTS.md](CLIENTS.md):

- ✅ **Linux player** for Dolby Vision on Linux (Debian/Ubuntu packages; physical acceptance and APT publishing still being qualified, see [its ledger](clients/LINUX-PLAYER-CINEMA-UI.md)).
- ✅ **Raspberry Pi 5** server plus HDMI web player (`make pi-setup`; bounded physical acceptance passed, [status](clients/RASPBERRY-PI-STATUS.md)).
- ◐ **Desktop CEC remote** extension: source built, physical acceptance open ([README](../clients/desktop-remote/README.md)).

## Shipped since the plan (0.7.0 – 0.11.0 and main)

Work that the original phases did not list, in the order a reader is likely to look for it. Each item names its record; [CHANGELOG.md](../CHANGELOG.md) has the detail.

- **Books and audiobooks**, ebook reader and offline reading (see above).
- **Live TV, DVR and library channels** (see above).
- **Dolby Vision and HDR depth:** full enhancement layer (FEL) preparation and handoff on Safari, Android and Linux; every RPU extension level preserved; per-shot HDR10+ for DV titles shown as HDR10; HDR display-peak choice on Apple; Playback info that states what was sent and why. Record index: [streaming/](streaming/).
- **Adaptive playback and admission:** per-node resource ceilings, split and rolling HLS, shared index cache, prepared quality and track switches ([performance/](performance/)).
- **Layouts and themes:** Meridian and then Marquee beside Classic, Catalog and Theater on web, and Standard/Meridian/Marquee on Apple and Android ([MARQUEE-DESIGN-CONTRACT.md](clients/MARQUEE-DESIGN-CONTRACT.md)).
- **Operations surface:** rebuilt Activity (Now, Work, Starts, Nodes), Settings → Cluster, Maintenance with scheduled-job history, Access tokens (personal tokens, API keys, node join tokens), custom tags and tag-driven Home rows.
- **Subtitles:** `pgs-v1` bitmap overlays on Apple and Android, shared subtitle extraction across a cluster, downloaded and AI-generated tracks ([AI-SUBTITLES-PLAN.md](features/AI-SUBTITLES-PLAN.md)).
- **More servers and installers:** macOS Apple Silicon installer with a menu-bar tray, a native Windows service, Debian/Ubuntu packages, a Jellyfin-compatible façade (experimental, off by default) and a notification broker whose provider and native acceptance is still open ([README](../crates/plurx-notification-broker/README.md)).

## Phase 6 — Polish & bets (unordered backlog)

Status of the original list, 2026-12-18. None of the open items is scheduled here; the backlog decides.

- ○ **ASS/SSA styled subtitles** — only the burn-in path exists; no client renders them with libass.
- ○ **OIDC sign-in, parental controls, per-user library permissions** — not built. An optional household login delegated to Curator is built and was awaiting main qualification ([CURATOR-LOGIN-STATUS.md](features/CURATOR-LOGIN-STATUS.md)).
- ◐ **Trickplay, theme music, extras UX** — chapter thumbnails exist; scrubbing tiles (BIF), theme music and extras UX are not built.
- ✅ **Jellyfin-compat façade** — built for Infuse 8.5.6 and Jellyfin for Android TV 0.19.10, experimental and off by default; physical qualification open ([CLIENTS.md](CLIENTS.md) §3).
- ○ **plex.tv-emulation Tier 2** — still deferred; no revisit planned.
- ◐ **Packaging:** macOS (Apple Silicon) and Windows x64 server builds shipped; Synology/NAS native packages and a Helm chart not built.
- ○ **Music** — not reopened. Photos shipped as `home` libraries.

## Standing rules

- Playback-correctness corpus (HDR10/DV P5/P8, TrueHD/Atmos, PGS, VFR, 10-bit anime) runs in CI from Phase 2 on; a red corpus blocks release. See [VALIDATION.md](VALIDATION.md) for what CI gates today.
- Every change updates the docs it invalidates; REQUIREMENTS.md is the scope police — new ideas go to the backlog by default.
- Version discipline: nothing user-visible breaks within a minor version; the cluster protocol carries a version from its first byte.
