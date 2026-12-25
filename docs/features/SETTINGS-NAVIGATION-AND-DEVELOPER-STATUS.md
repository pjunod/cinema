# Settings navigation and Developer — implementation status

**Status:** review addressed; promotion gate required · **Owner:** Codex implementation task · **Started:**
2026-09-09

Companion to [FEATURES.md](../FEATURES.md) (current settings behavior),
[API.md](../API.md) (settings and readiness endpoints), and
[DEVELOPMENT_PIPELINE.md](../DEVELOPMENT_PIPELINE.md) (the main-bound pull
request workflow) — this page answers what is built, reviewed, and proved for
the settings navigation and Developer-page redesign.

## Delivery state — one bounded web change

| Phase | State | Evidence |
|---|---|---|
| Isolated implementation branch | complete | `codex/settings-navigation-developer`, based on Forgejo `main` at `4cef0da7` |
| Navigation and control ownership | complete | Live TV owns tuner and guide cards · Playback owns quality switching · Cluster owns transport guidance · Developer owns compatibility and experiments (as delivered; since 2026-09-28 Developer holds only unfinished features — see decisions 5 and 6) |
| Readiness layout and responsive treatment | complete | Shared nonshrinking rows · neutral static throughput support · closed native disclosures · deliberate stacking below 360 CSS px |
| Interaction and stale-response correctness | complete | Independent save payloads · returned-value badges · Live TV route fencing · card-local repaint and sibling-draft preservation |
| Portable UI structure golden | complete | 78 deterministic captures · 7,536 structural facts · settings and Developer drift accepted across all three layouts at desktop and mobile widths · no console or page errors |
| Current-reference documentation | complete | `FEATURES.md` names each control owner and advisory semantics · `API.md` names all three readiness consumers and the moved fencing action |
| Actual-app visual evidence | complete | Isolated daemon at `127.0.0.1:32419` · 1280, 880, 390, and 320 CSS px · light and dark · 640 CSS px as the 200% responsive equivalent · expanded readiness on desktop and phone |
| Adversarial review | complete | The one permitted review reported five findings; all five are addressed on the draft branch without a re-review |
| Fast lane | required | PR #228 is the authoritative record for current-head attempts and corrections; runs begin only after the one review is addressed |
| Merge to `main` | required | Requires a green Main promotion gate on the current head |

No separate unit, integration, browser, simulator, emulator, recovery,
playback, package, or smoke suite has run for this branch. The main-bound
workflow deliberately defers those suites; fast-lane attempts and any
current-head corrections begin only after the single adversarial review is
addressed.

## Actual-app evidence

The branch was compiled and served as an isolated single-node installation on
loopback-only ports. A disposable local admin account was used; no production
data or existing plurx installation was touched.

**Screenshot refresh, 2026-09-15:** the linked images now show `main` at
`39625f9fe`, rebuilt with Rust 1.97.1 and a disposable synthetic library for
the public documentation. They retain the previous image dimensions and use
noirr cinema branding. Prepared-quality readiness is now on Developer; the
existing `settings-playback-readiness-expanded-*` filenames are retained for
link compatibility. The original branch validation narrative below is a
historical record; these replacement images do not repeat those interaction
tests.

| Surface | Evidence |
|---|---|
| Developer, desktop | [1280 px dark](../img/settings-developer-1280-dark.png) · [1280 px light](../img/settings-developer-1280-light.png) |
| Developer, responsive | [880 px](../img/settings-developer-880-dark.png) · [390 px](../img/settings-developer-390-dark.png) · [320 px](../img/settings-developer-320-dark.png) |
| Developer, zoom pressure | [640 CSS px](../img/settings-developer-200-percent-equivalent.png), the layout-equivalent viewport for a 1280 px window at 200% browser zoom |
| Control ownership | [Playback quality](../img/settings-playback-1280-dark.png) · [Live TV tuner and guide](../img/settings-live-tv-1280-dark.png) · [Cluster recovery](../img/settings-cluster-recovery-1280-dark.png) |
| Expanded readiness | [1280 px](../img/settings-playback-readiness-expanded-1280-dark.png) · [390 px](../img/settings-playback-readiness-expanded-390-dark.png), including long evidence and status pills |

Manual actual-app exercises also confirmed that:

- saving prepared quality changes updates only that card and renders the
  returned enabled/disabled state;
- changing and saving the guide source preserves an unsaved tuner-address
  draft; and
- leaving Live TV while a saved-configuration check is pending keeps the
  destination route on Developer when the response completes.

The in-app browser harness cannot set browser chrome zoom directly. Its 640
CSS px viewport exercises the same responsive width as a 1280 px window at
200%; the evidence names this limitation instead of claiming a native zoom
gesture was performed.

## Promotion-lane corrections

The main-bound lane began only after the sole adversarial review was addressed.
Its current-head attempts found and closed three branch-owned evidence gaps;
one unrelated test flake and one runner-capacity refusal were handled without
changing product behavior.

| Signal | Disposition |
|---|---|
| Retained decoder copy and history evidence | Restored the concrete producer-health explanation and recorded explicit `regressions.d` coverage |
| Intended settings DOM drift | Regenerated the portable golden: 78 captures and 7,536 structural facts with no console or page errors |
| Host-dependent decoder path counts | Render each measured path set inside one stable code container; the golden now records the same evidence shape on macOS and Linux |
| Rust deadline test | One unrelated timing assertion failed after 2,147 passes; the unchanged Rust suite passed on the next current-head attempt |
| VOD browser runner capacity | Job stopped before test execution at its 45 GiB disk preflight; idle `gha-lab4-general-02` was pruned with Docker's unused-data cleanup and the repository's bounded Cargo-cache pruner, leaving 48 GiB free |

PR #228 remains the authority for the final current-head Main promotion gate
and merge result; this document records causes and repairs without predicting a
result that does not yet exist.

## Sole adversarial review

The draft pull request received exactly one adversarial agent review. The
author addressed every finding directly; no second review or approval pass was
requested.

| Finding | Disposition |
|---|---|
| Off-route Live TV writes left the shared Settings cache stale | Cache the returned snapshot before suppressing route-local DOM work |
| Guide save and refresh failures could target a detached error node | Re-resolve the owning error slot after each awaited request |
| An older quality-save response could erase a newer edit | Track each card's draft revision and leave newer edits visible and unsaved |
| Guide readiness could be mistaken for validation of an unsaved draft | Label the persistent status and response with the saved source and look-ahead |
| Visual evidence omitted expanded readiness | Add desktop and phone captures with long evidence and nonshrinking status pills |

## Decisions — preserve operator choice

1. **Readiness remains advisory.** Missing, unmet, stale, failed, or
   unobservable evidence will never disable a toggle, reject its Save, or
   silently replace a saved choice. Existing input validation, authorization,
   generation conflicts, and real operation failures remain intact.
2. **Every control has one owner.** Live TV owns tuner, enablement, fencing,
   and guide configuration · Playback owns prepared quality switching ·
   Cluster owns automatic transport-recovery guidance · Developer owns
   compatibility controls and experiments that are not yet fully active or
   tested. The decoder controls were Developer's until 2026-09-28; they now
   belong to Playback → Advanced server delivery (decision 6). On 2026-10-10
   Live TV took its enable and deinterlace cadence, Cluster its placement,
   catalogue-read, clock-guard, backup and shared-subtitle switches, Playback
   quality switching and the PGS overlay, Maintenance stored PGS tracks and
   Analysis subtitle backfill (see
   [the graduation pass](#graduation-pass-2026-10-10)).
3. **The prototype is a reference, not a base.** The implementation starts
   from current Forgejo `main`; only relevant ideas are ported from the local
   prototype, and unrelated work in the original checkout is left untouched.
4. **No feature gate is added.** Experiment toggles stay explicit and
   editable. Developer explains what safe enablement needs and which evidence
   the daemon can currently observe.
5. **Developer is a waiting room, not a home (Paul, 2026-09-28).** A fully
   active option has no reason to be in Developer. A feature enters Developer
   while it is not fully active or not fully tested, and every Developer card
   says what it is waiting on. When that lands the card leaves: to its proper
   settings section if a permanent enable/disable makes sense, otherwise the
   toggle comes out and the feature is simply on. See
   [the Developer lifecycle](#developer-lifecycle--every-card-graduates).
6. **Chapter thumbnails and both decoder controls graduate as permanent
   Playback settings (Paul approved graduating them, 2026-09-28; the
   destination is this change's call and Paul can overturn it).**
   - *Chapter thumbnails* → Settings → Playback, after the player defaults
     and the browser-local card.
     A permanent switch makes sense: every first open of a film costs an
     ffmpeg seek per chapter, and off is how an operator stops that on a
     CPU-poor node. Default unchanged (on).
   - *Verified decode artifacts* → Playback → Advanced server delivery.
     Turning it on or off renames cached transcodes on covered paths and
     takes a restart; the decoder plan (§9) treats it as the operator's
     fleet-wide upper bound. That is a lasting operator decision, so it
     stays a switch rather than becoming "just on". Default unchanged (off).
   - *Automatic decode recovery* → Playback → Advanced server delivery. Each
     recovery spends CPU on a software decode, and an operator containing a
     misbehaving GPU or driver needs to be able to say yes or no to that;
     the plan again treats it as operator policy. Default unchanged (off),
     so no settings migration is needed and no stored choice moves.
   Making either decoder control default on is the alternative. It would
   need a migration that keeps an explicit stored `0`, and it is Paul's to
   choose.

## Developer cleanup, 2026-11-18 (supersedes the lifecycle table below)

Paul: an unrun acceptance protocol doesn't mean a feature isn't done and
working. Developer now holds only features still in development, each as a
name, one line and its switch, with any detail in a collapsed Details. The
`devGraduation` "Leaves Developer when…" line is gone; the table and audit
below are history. Per-item rulings and the Fable review are in
[PLAN-developer-tab-cleanup-2026-11-18.md](../reviews/PLAN-developer-tab-cleanup-2026-11-18.md).

| Where it is now | Items |
|---|---|
| Developer | Mac video processing · Mac HEVC output · Unverified HEVC copy · Show individual nodes (2026-12-23) · Public address (2026-12-24) |
| Playback → Dolby Vision and HDR | Dolby Vision processing · Display-targeted HDR10-E / SDR · FEL preservation (P8.1) · F+ curves (with spool delete) |
| Playback → Reusable output | Complete-output preparation (plus the player's per-playback "Keep a reusable copy" switch) |
| Playback → Advanced server delivery | Reordered VOD frames |
| Sharing | Cinema shared libraries switch |
| Remotes & devices (new tab, also the non-admin device page) | Companion remotes · Background invitations · this device's CEC, receiver and companion preferences |
| Integrations | Jellyfin client compatibility |
| System | HTTPS · Playback restart recovery (read-only, collapsed) |
| Always on, switch removed | Adaptive Auto quality · Fit Auto to display · Network priors · Rolling output retention · Content-aware encoding |
| Removed | CODECS on SDR master playlists (feature and code deleted) · advisory-only cards: Indexing while serving, Applied view, Create plan, Processed DV upgrade, Diagnostic ZIP reports |

Old `#/settings/developer/<anchor>` links redirect to the new section
(`DEVELOPER_MOVED` in `web/pages/settings-panels.js`). The Apple and Android
Developer screens are gone; their items moved the same way.

## Developer lifecycle — every card graduates

2026-12-22: the Apple and Android apps have a Developer heading again, holding
one advisory
entry with no switch, [On-device captions](DEVICE-CAPTIONS.md). It leaves once
the feature is measured on devices.

Paul's rule, 2026-09-28: *"If it's a fully active option, then there's no
reason to have it in the dev tab. If it's still not fully active or tested or
whatever, then it goes in the dev tab. But everything in the dev tab
eventually moves out of it and into a proper place in settings if it makes
sense to have an enable/disable for it permanently, else they just come out
of the dev tab when the feature is done and ready to just use."*

It sits beside the standing rule that there are no feature gates: Developer
entries carry advisory readiness and safety information that never gates
enablement.

**Clarification, Paul, 2026-09-30:** an explicit Developer switch belongs
only where manual enable/disable has a meaningful purpose. Unfinished
implementation or acceptance alone is not a reason to add one. Internal
correctness fixes and automatic infrastructure can show read-only facts and
remaining evidence; advisory readiness still never disables a real control,
rejects Save or overrides its saved choice. A finished meaningful control
graduates to its proper settings section; an automatic feature's advisory
card leaves Developer when its acceptance is complete. K-06's clock
measurement retains its accepted no-switch design under this clarification.

| Stage | What happens | Where it is recorded |
|---|---|---|
| Enters | A feature that is not fully active or not fully tested gets a Developer card: its explicit switch (or, for automatic behaviour, an explanation), advisory readiness, and one **Leaves Developer when … Then …** line | `devGraduation(waitingOn, then)` in `web/pages/settings-developer.js` |
| Waits | The line names the plan acceptance or board evidence still owed, not a vague "qualification" | The owner plan and its workboard row |
| Graduates, permanent switch | The switch moves to its proper settings section; the Developer card is deleted in the same change | The plan's execution log and this page's audit |
| Graduates, no switch | The toggle is removed and the behaviour becomes the default; a server-side default change carries a settings migration that keeps an operator's explicit choice, plus a test | Same |

Where the line says **Paul chooses**, the destination is his call at
graduation time. `tests/web/settings-sections.test.js` fails when a card
rendered by `developerPanel` does not carry the line.

### Audit, 2026-09-28

Decision key: **(a)** not done, stays and states what it waits on; **(b)** done,
graduates in this change; **(c)** unclear, stays and is listed for Paul.

| Card (web Developer unless marked) | Switch | Owner row / plan | Owner status | Evidence still owed | Decision |
|---|---|---|---|---|---|
| HTTPS | Node-local `server.https.enabled` | [HTTPS build](../server/HTTPS-BUILD.md) | cohesive PR #1118 implementation locally verified; integration and fresh final-head gate pending | Browser/native trust installation, real media/cluster and physical-device qualification; Windows qualification remains unclaimed | (a) stays → Settings → System after acceptance; HTTP retained and restart required, readiness does not veto the saved choice |
| Enable Live TV (web, and native Developer on Android, iOS and tvOS) | `live_tv_enabled` | L-02, L-03 ([HDHOMERUN-LIVE-TV-PLAN](HDHOMERUN-LIVE-TV-PLAN.md)) | merged: code; acceptance open | L-02's leader-restart, cold/warm-start (L6) and scratch-fault (L9) fleet prompts; L-03 M2 capacity offer and caption-positive M4 | (a) stays → Settings → Live TV; the native cards print the web's line word for word and, like the web card, draw every `/live-tv/readiness` row as Met / Not met beside the switch, advisory only → **graduated 2026-10-10** to Settings → Live TV (web, Android, iOS and tvOS; first card) |
| Durable cluster work | `vod_index_cluster_cache`, `cache_produce_mins` | [DURABLE-WORK-QUEUE-STATUS](../cluster/DURABLE-WORK-QUEUE-STATUS.md) | merged M1–M3, E0–E3 (`82df7f59e`); deployed in `55aa430fd` to all four nodes on 2026-09-27 | none: the plan calls the queue infrastructure and OPERATIONS says there is no fleet receipt to obtain | **(b) graduated: card removed.** Its two switches were copies of the permanent ones in Analysis (`an-enabled`) and Maintenance (pre-transcoding cadence). `an-enabled` itself was retired on 2026-12-06: the shared index cache is always on and Activity's Run/Drain/Pause is the one analysis control |
| Cinema shared libraries | `sharing_enabled` | [SHARED-LIBRARIES-IMPLEMENTATION](SHARED-LIBRARIES-IMPLEMENTATION.md), S2–S8 | S2–S7 implementation integrated in effort; [completion batch](SHARED-LIBRARIES-STATUS.md) open | two-NAT/Serve/Docker and cluster lifecycle qualification; physical native playback and burn/HDR qualification; S8 qualification receipt | (a) stays → Settings → Sharing after S3–S8 acceptance; readiness never vetoes Save |
| Cluster media placement | `cluster_media_pool_enabled`, `cluster_session_takeover_enabled` | [CLUSTER-MEDIA-POOL-PLAN](../cluster/CLUSTER-MEDIA-POOL-PLAN.md) | built P0–P8 | physical-device corpus; ten-second takeover budget (§8.8–§8.9) | (a) stays → Settings → Cluster → **graduated 2026-10-10** to Settings → Cluster → Cluster settings |
| Local catalogue reads | `bounded_replica_reads` | K-04 | merged: M0–M3 server; web read-after echo and on-by-default preference shipped in `5ba02212f`, deployed | §5.1 lab readout, rolling-upgrade check | (a) stays → Cluster, or removed (Paul's choice) → **graduated 2026-10-10** to Settings → Cluster → Cluster settings |
| Shared storage budgets | storage domains | [DURABLE-WORK-QUEUE-STATUS](../cluster/DURABLE-WORK-QUEUE-STATUS.md) | as durable work: deployed | none | **(b) graduated: Settings → Libraries** beside its roots; desired revisions save immediately and the card reports pending readers/jobs until safe application ([status](../server/STORAGE-DOMAINS-DEFERRED-APPLY-STATUS.md)) |
| CODECS on SDR master playlists (added 2026-10-04) | `playback_sdr_master_codecs` (`playback.sdr_master_codecs`), default off | S-10 ([HONEST-MASTER-PLAYLIST](../streaming/HONEST-MASTER-PLAYLIST.md#the-sdr-codecs-developer-switch)) | SDR `CODECS` implemented; off restores the pre-S-10 master | Apple TV and iPhone device check that every SDR variant is still offered with `CODECS` printed (§5.4) | (a) stays → default on and the switch is removed |
| Unverified HEVC copy | `hevc_unverified_copy` | [HEVC-COLOR-CORRUPTION-RCA-AND-FIX](../streaming/HEVC-COLOR-CORRUPTION-RCA-AND-FIX.md) | proof-before-stripping containment `87ca67c0e` deployed in `55aa430fd` | complete-scan proof for every HEVC title VOD copies | (a) stays → removed, or Playback escape hatch (Paul's choice) |
| Show individual nodes (added 2026-12-23) | `cluster_present_nodes` (`cluster.present_nodes`), default off | the cluster identity presentation design (pull request 2943), slice 1 | GDM and the Plex facade built; later slices open | a real Plex-family client choosing the server with the switch off and on; the later slices | (a) stays → Settings → Cluster when the later slices land |
| Public address (added 2026-12-24) | `cluster_public_url` (`cluster.public_url`), default empty | [CLUSTER-IDENTITY-PRESENTATION](../cluster/CLUSTER-IDENTITY-PRESENTATION.md), slice 4 | page-load redirect, save-time check, `plurxd cluster clear-public-url` and the header's node label built | one sign-in at a real public address surviving the stop of the node that served it | (a) stays → Settings → Cluster beside Show individual nodes |
| Jellyfin client compatibility | `jellyfin_compatibility_enabled` | [Jellyfin build](../clients/JELLYFIN-COMPATIBILITY-BUILD.md) | J0/J1 integrated; J2 under implementation | frozen-candidate catalog, artwork, playback, tracks, watch and cluster qualification | (a) stays → Settings → Integrations |
| Mac video processing (2026-10-07) | `macos_video_processing_enabled` (`playback.macos_video_processing_enabled`), default off | [Mac processing status](../streaming/MACOS-VIDEO-PROCESSING-STATUS.md), M0–M6 | integrated on effort at `93658e211`; isolated SDR/HDR VOD bytes observed; independent review active | encoded VOD seek/resume, cancellation/recovery, cache and cluster revalidation, native bound-source planning for normalized continuous VOD, named-display visual checks, target Mac/client startup/concurrency/soak evidence | (a) stays → Playback → Advanced server delivery; saved choice is always accepted, readiness is advisory and graduation preserves explicit values |
| Live TV deinterlace cadence | `live_tv_deinterlace_output` | S-08 | merged: M1–M4 | M5 media1 QSV/VAAPI qualification | (a) stays → Settings → Live TV → **graduated 2026-10-10** to Settings → Live TV, after the HDHomeRun tuner card |
| Portable cluster backup | `backup_*` | K-01 | merged: M1–M4; amd64 container smoke passed in run 3205 | M4 arm64 in-lane leg; M5 loss drills, physical restore, RPO/RTO | (a) stays → Settings → Cluster → **graduated 2026-10-10** to Settings → Cluster → Cluster settings |
| Seek scratch accounting | none (automatic) | [SEEK-SCRATCH-RESERVATIONS-STATUS](../streaming/SEEK-SCRATCH-RESERVATIONS-STATUS.html) | merged and deployed | physical acceptance | (a) stays → card removed → **removed 2026-10-10**; no switch, the behaviour is simply on |
| Cluster clock observation (added 2026-09-30) | none (automatic; meaningful-control clarification above) | [K-06 measurement](../cluster/CLOCK-SKEW-MEASUREMENT-IMPLEMENTATION.md) | measurement implementation; release review and gate pending | identified measurement fleet receipt, separate enforcement and its acceptance | (a) stays → read-only diagnostics move to Settings → Cluster → **graduated 2026-10-10** to Settings → Cluster → Cluster settings (as *Cluster clock guard*) |
| Adaptive Auto quality | `playback_auto_abr` | A-04, A-05 | A-04 blocked: incomplete D3 matrix; A-05 unclaimed | Safari, HDR and Apple/Android physical traces; native controllers | (a) stays → Playback toggle, or removed (Paul's choice) |
| Fit Auto to display | `playback_display_aware_auto` (`playback.display_aware_auto`) | [Combined Auto plan](../streaming/DISPLAY-AWARE-AUTO-QUALITY-PLAN.md) | source implementation in progress; qualification open | source-grade worker proofs, display-fit candidates and physical runtime recovery; D6 fixed or accepted (2026-10-04: readiness rows `auto_abr`, `network_priors`, `local_session_owner`, `ipv4_client` name it — Auto moves up only with network priors on, only on the session's owning node, only for IPv4 clients) | (a) Playback toggle if permanent choice remains useful, otherwise removed |
| Network priors (added 2026-10-04) | `playback_network_priors` (`playback.network_priors`) | [Combined Auto plan](../streaming/DISPLAY-AWARE-AUTO-QUALITY-PLAN.md) §5, D6 | server fold and link-receipt paths built; default off; no Settings control existed before this card | Fit Auto to display graduates and D6 is fixed or accepted; a fleet run showing priors improve cold starts without upgrading into stalls | (a) stays → Paul chooses: Settings → Playback beside Auto quality, or removed if priors become how Auto works |
| Complete-output preparation (added 2026-10-04) | `vod_output_preparation` (`off` / `copy` / `copy_and_encoded`; no readiness `setting` because the switch walk PUTs booleans) | main-merge defects build, 2026-10-04 | built; default off | a qualified fleet run per kind: jobs drain on every node, Stop cancels, the retained registry stays inside its budget | (a) stays → Paul chooses: Settings → Playback beside the cache budget, or removed if preparation becomes how plurx works |
| Rolling output retention (added 2026-10-04) | `vod_rolling_retention` | main-merge defects build, 2026-10-04 | built; default off | a qualified fleet run: retention stays inside its headroom on every node and released artifacts are deleted within a tick | (a) stays → Paul chooses: Settings → Playback beside the cache budget, or removed |
| Prepared quality handoff | `prepared_quality_handoff` | [QUALITY-SWITCH-CONTINUITY-BUILD](../playback-control/QUALITY-SWITCH-CONTINUITY-BUILD.md) | in execution | M2-Android, M1-web, M3; physical-client fleet receipt | (a) stays → Settings → Playback → **graduated 2026-10-10** to Settings → Playback |
| Second player in this browser | browser-local | same | same | same | (a) stays → moves with prepared handoff → **graduated 2026-10-10** to Settings → Playback |
| Generate subtitles offline | `subtitle-transcription` configuration | [Managed usability ledger](SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md) | Maintenance placement in the consolidated 2026-10-15 candidate; essential final-tree acceptance pending | Retained provisional single-server setup, cancellation and caption playback evidence does not replace final integrated-tree qualification | Permanent web server setup controls live in Settings → Maintenance; the old Developer deep link remains an alias |
| PGS subtitle overlay | `pgs_overlay` | [APPLE-PGS-OVERLAY-ACCEPTANCE](../clients/APPLE-PGS-OVERLAY-ACCEPTANCE.md) | open | Apple and Android physical acceptance | (a) stays → Settings → Playback → **graduated 2026-10-10** to Settings → Playback |
| Parallel playback subtitle ranges | none (automatic) | K-09 | merged: M0–M5 | fleet evidence of a peer range exchange | (a) stays → card removed → **removed 2026-10-10**; no switch, the behaviour is simply on |
| Stored PGS tracks | `subtitle_stored_sources` | K-09 | merged: M0–M5 | fleet and device evidence | (a) stays → Settings → Maintenance → **graduated 2026-10-10** to Settings → Maintenance, after the Stored subtitle tracks panel |
| Share stored subtitle tracks | `subtitle_cluster_sources` | K-09 | merged: M0–M5 | fleet evidence | (a) stays → Cluster, or removed (Paul's choice) → **graduated 2026-10-10** to Settings → Cluster → Cluster settings |
| Backfill subtitle tracks | `subtitle_backfill` | K-09 | merged: M0–M5 | fleet evidence | (a) stays → Settings → Analysis → **graduated 2026-10-10** to Settings → Analysis, after the Index analysis card |
| Chapter thumbnails | `chapter_thumbnails` | [WATCH-VIEW-LAYOUT](../clients/WATCH-VIEW-LAYOUT.md) | built; on by default; in the deployed main | none the plan names; the fleet observation its Developer line waited on was never recorded and was waived by Paul's approval | **(b) graduated to Settings → Playback** (Paul, 2026-09-28; decision 6) |
| Verified decode artifacts | `decoder_health_qualified_artifacts` | [DECODER_SELECTION_RECOVERY_STATUS](../DECODER_SELECTION_RECOVERY_STATUS.md) | M0–M7 merged | fleet qualification, which the plan calls optional | **(b) graduated to Playback → Advanced server delivery**, default off (Paul, 2026-09-28; decision 6) |
| Automatic decode recovery | `automatic_decoder_recovery` | same | M0–M7 merged; off by default | a matched hardware/software retained pair, which is advisory | **(b) graduated to Playback → Advanced server delivery**, default off (Paul, 2026-09-28; decision 6) |
| Android: Match television refresh rate | display cadence | D-01 | merged: M1–M3 | M0 three-TV measurement, M4, M5 HDMI | (a) stays → Paul chooses: Settings → Playback, or removed |
| Android: Prepared replacement | device-local | as prepared handoff | as above | as above | (a) stays → moves with prepared handoff to Settings → Playback → **graduated 2026-10-10** to Settings → Playback |
| Apple: Bounded pause/resume | device-local | M4 item 4 (hold/resume barriers) | built | matched physical Apple TV latency | (a) stays → Paul chooses: Settings → Playback, or removed → **graduated 2026-10-10** to Settings → Playback |
| Apple: Prepared quality handoff | device-local | as prepared handoff | as above | as above | (a) stays → moves with prepared handoff to Settings → Playback → **graduated 2026-10-10** to Settings → Playback |
| Android: Release startup profile | none (advisory status) | D-03 M10 ([ANDROID-CREDENTIAL-EXPOSURE-AND-RELEASE-BUILD](../clients/ANDROID-CREDENTIAL-EXPOSURE-AND-RELEASE-BUILD.md) §5.10) | tooling merged (build 136) | the Baseline Profile measured on the Lenovo release APK: five-run cold-start and first-frame medians with and without it (§6) | (a) stays → entry removed; the profile ships in every release build and has no switch → **graduated 2026-10-10** to Settings → About (status only; no switch) |
| Android and Apple: Library channels, Recording, HDHomeRun Live TV, Programme guide | server settings | web already moved these to Settings → Live TV | — | none: finished settings | **(b) moved in PR #602** (Paul: "fix it") to a native Settings → Live TV screen on Android, iOS and tvOS, in the web's order, reached like Developer; saves and readiness unchanged. The Live TV enable stays in native Developer, as on the web |

Two graduated on 2026-09-28, after the PR's one adversarial review showed
durable cluster work deployed with no fleet receipt to wait for: the Durable
cluster work card was removed (its switches already live permanently in
Analysis and Maintenance) and the Shared storage budgets editor moved to
Settings → Libraries. No other card's plan or board row records complete
acceptance evidence. The server still reports the `durable_cluster_work`
readiness item at `GET /api/v1/developer/readiness`; the web no longer renders it.
Three more graduated the same day at Paul's word: chapter thumbnails to
Settings → Playback, and verified decode artifacts and automatic decode
recovery to Playback → Advanced server delivery (decision 6). Their saves,
defaults and advisory rows are unchanged; they no longer carry a
graduation line because they are no longer in Developer.
Since PR #602 every native Developer row prints its
**Leaves Developer when … Then …** line too — Android: Enable Live TV, Match
television refresh rate, Release startup profile, Prepared replacement; Apple:
Enable Live TV, Bounded pause/resume, Prepared quality handoff.
`LiveTvSettingsPlacementTest` (Android) and `LiveTvTests` (Apple) pin which
screen draws each server Live TV card and that every native Developer entry
carries its line.

### Graduation pass, 2026-10-10

Paul, 2026-10-10: *"clean up developer settings; Live TV moves to settings
permanently; move out the rest that has been in there too long."*

The rule applied to each card:

- **Graduate** — merged, deployed and in use for one to four weeks, where the
  card was waiting only on a fleet receipt nobody is collecting.
- **Stay** — added in the last ten days or so, or still under active build.
- **Remove** — an information-only card with no switch; the behaviour it
  described is simply on.

Each graduated switch kept its saved key, default, Save and advisory
readiness rows; only its home in Settings changed. No settings migration was
needed and no stored choice moved.

| Card | Saved key | New home |
|---|---|---|
| Enable Live TV (web) | `live_tv_enabled` | Settings → Live TV, first card (titled "Live TV", toggle "Enable Live TV") |
| Live TV deinterlace cadence | `live_tv_deinterlace_output` | Settings → Live TV, after the HDHomeRun tuner card |
| Cluster media placement and session takeover | `cluster_media_pool_enabled`, `cluster_session_takeover_enabled` | Settings → Cluster → Cluster settings |
| Local catalogue reads | `bounded_replica_reads` | Settings → Cluster → Cluster settings |
| Cluster clock guard | `cluster_clock_guard_enforced` | Settings → Cluster → Cluster settings |
| Portable cluster backup | `backup_destination`, `backup_schedule_utc`, `backup_keep` (`backup.*` in config) | Settings → Cluster → Cluster settings |
| Share stored subtitle tracks | `subtitle_cluster_sources` | Settings → Cluster → Cluster settings |
| Quality switching | `prepared_quality_handoff` | Settings → Playback, after Chapter thumbnails |
| Second player in this browser | browser-local | Settings → Playback, beside Quality switching |
| Serve PGS subtitles as an overlay | `pgs_overlay` | Settings → Playback, beside Quality switching |
| Keep and read stored PGS tracks | `subtitle_stored_sources` | Settings → Maintenance, after the Stored subtitle tracks panel |
| Backfill subtitle tracks | `subtitle_backfill` | Settings → Analysis, after the Index analysis card |
| Android: Enable Live TV | `live_tv_enabled` | Settings → Live TV, first card |
| Android: Prepared replacement | device-local | Settings → Playback |
| Android: Release startup profile | none (status) | Settings → About |
| Apple: Enable Live TV | `live_tv_enabled` | Settings → Live TV, first section |
| Apple: Bounded pause/resume | device-local | Settings → Playback, with a "Pause/resume and quality handoff readiness" link to its advisory rows |
| Apple: Prepared quality handoff | device-local | Settings → Playback, under the same readiness link |

*Cluster settings* is a new section below the Cluster health board. It is
drawn only on a clustered server, as the switches it holds mean nothing on a
single node. The PGS overlay and quality switching sit in Playback's main
section, not inside Advanced server delivery: they are viewer-visible
choices, not delivery tuning.

Two cards were removed outright. Neither had a switch:

- **Seek scratch accounting** — automatic scratch reservations for seeks.
- **Parallel playback subtitle ranges** — automatic peer range exchange
  for subtitle tracks.

The server's Live TV refusal now reads *"Live TV is disabled; an
administrator can enable it in Settings → Live TV"* (it named Settings →
Developer before).

Still in web Developer: HTTPS, Jellyfin client compatibility, Cinema shared
libraries, Cinema remote control, Cinema background invitations, Adaptive
Auto quality, Fit Auto to display, Network priors, Dolby Vision for HDR
output, FEL preservation, Measured per-title encoding, Reordered VOD frames,
CODECS on SDR master playlists, Unverified HEVC copy, Complete-output
preparation, Rolling output retention, Mac video processing and Mac HEVC output.
Generate subtitles offline moves to Maintenance in the consolidated usability
candidate; this navigation change does not qualify broader fleet or movie-quality
claims. Android Developer keeps Match television
refresh rate (display cadence), shared libraries and the remotes cards; Apple
Developer keeps Cinema remotes, Screen invitations and the shared libraries
card. Each still prints its **Leaves Developer when … Then …** line.

## Remaining limits — evidence must name what it cannot prove

- Daemon readiness cannot certify physical first-frame handoffs, fleet memory
  stability, or measured fallback interruption when those facts are not
  reported. The UI must label them **not observable**, not pass or fail.
- Static throughput support proves the reporting path exists; it does not
  prove that a particular stream, client, or network has enough throughput.
- Fit Auto to display's `local_session_owner` and `ipv4_client` rows cannot
  see where a given session was placed or which clients connect over IPv6:
  `ipv4_client` always reads **unknown**, and `local_session_owner` reads
  **unknown** whenever the roster has more than one node (D6, 2026-10-04).
- Guide readiness describes saved configuration. It must not be presented as
  validation of an unsaved XMLTV draft.
- The final current-head gate and merge result remain on PR #228; historical
  prototype observations are not evidence for this branch.

### Video-quality additions, 2026-10-03

The [video-quality programme](../performance/VIDEO-QUALITY-PROGRAM.md) adds two
unfinished-feature cards in PR #766. Both switches save the requested value
regardless of readiness. Their runtime validation still rejects a stale source,
invalid fragment or unusable encoder result; that never changes the saved choice.

| Card | Saved key | Advisory readiness | Graduation |
|---|---|---|---|
| Measured per-title encoding | `transcode.content_aware_encoding` | Selected encoder, explicit rate override, software quality capability and scorer availability; the current implementation measures bounded SDR software-x264 samples. | Record representative-title quality/cost evidence for supported builds; move to Playback if a permanent choice remains useful. |
| Reordered VOD frames | `playback.vod_reorder_frames` (0 or 2) | Software x264 support and remaining compression/client presentation evidence. Other families retain their current recipes. | Record the compression and client matrix; remove the switch if this becomes the normal recipe, otherwise move it to Playback. |

Next-episode metadata preparation uses the existing autoplay preference.
HLS acknowledgement batching is part of normal delivery ownership. The plain
VAAPI HDR graph publishes its measured capability through system diagnostics.

The failed-subtitle 503 experiment is retired by the October subtitle repair.
Actual AVPlayer remained at time zero through eighteen seconds of permanent
503 responses while the empty-response control continued playing. Caption
failure is reported through playback control, without turning a subtitle
failure into a video transport stall. This is removal of an unsafe experiment,
not a readiness observation overriding an operator switch.
