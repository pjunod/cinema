# Shared playback refinement: findings, proposals and tasks

Effort E-1E90EAFB6C (coordinator: Claude). Audited at plurx main `14d27b955`, 2027-01-01.
Full audit reports with every code reference are in `audit/` beside this file:
`audit-bytepath.md`, `audit-timing.md`, `audit-decision.md`, `audit-docs.md`, `audit-ui.md`.
Mockups: `mockups.html` beside this file (also published to the owner as an artifact).

Terms: **Source** = the sharer's server. **Receiver** = the viewer's server (called B in the code).
Paths are under `crates/` unless they start with `clients/`.

How findings were established: by reading code. Nothing was run or measured. Items marked
**checked** were re-read by the coordinator; the rest come from the audit agents. Every task
below starts by reproducing its fault (test or trace) before changing anything.

## 1. What is wrong

The owner's hypothesis was that timing differences between remote and direct playback cause
the failures. That is half of it. Several deadlines are LAN-sized and do not nest across the
internet hop. The larger part is that shared playback uses different mechanisms from local
playback, and those mechanisms turn a slow moment into a dead session.

### 1.1 Faults that end a healthy play

| # | Fault | Evidence | Local playback does |
|---|---|---|---|
| F1 | A segment that is only "not ready yet" ends the session. On the Source, a VOD segment wait that ends Pending, Busy or Capacity maps to terminal `ended`; the outer 25 s timeout is terminal too. **checked** | `plurxd-media-core/src/transcode/source_actor.rs:1988-2005` (child segments at `:1968-1974` map the same errors to transient), `:1796` | Typed 503 with Retry-After; client retries |
| F2 | The Receiver retires the session as Revoked on any Source answer that is not 429 or 503-with-Retry-After. Many temporary Source conditions answer a bare 503: store errors in `current_reference`, ingress registration errors and timeout, the 32-connection custody cap, direct-open deadline. A playlist body cut mid-read becomes `InvalidResponse`, also terminal. **checked** | `plurxd-http/src/http/shared_receiver_playback.rs:2973-2978`; `plurxd-app/src/sharing_client.rs:2004-2012`; `plurxd-http/src/http/shared_receiver_refusal.rs:218-265`; `shared_source_playback.rs:1636-1646, 2935-2971`; `shared_source_ingress.rs:953-1092`; `shared_source_direct.rs:559-561` | No equivalent: there is no second server |
| F3 | Each relayed HLS segment has one 30 s deadline covering the Source's production wait, the head and the whole body. A miss truncates the body after a 200, and the retry starts from byte zero because Range is not passed upstream. Shared direct play already uses "30 s of silence" instead. **checked** | `plurxd-app/src/sharing_playback_client.rs:1098, 1221-1227`; `sharing_direct_client.rs:9-11`; `shared_receiver_playback.rs:2936-2940` | 300 s total, 30 s no-progress, Range honoured (`plurx-core/src/cluster/timing.rs:142,148`) |
| F4 | The Receiver's lease on the Source is 30 s, renewed every 10 s over the internet. Two failed renewals, or one hung exchange (5 s connect + 10 s status), end the session even if the client has a minute buffered. Media bytes arriving do not count as proof the Source is alive. **checked** | `shared_receiver_playback.rs:2487, 2529, 2571-2576` | 300 s VOD idle lease |
| F5 | Apple shared player: production can freeze about 80 s after Play. The Source pauses reading when produced media is a high watermark ahead of its estimate of the viewer position. Only a control exchange moves that estimate (`observe_demand` has one caller). The Apple shared controller sends control only on a viewer action; its 10 s timer sends progress and status, which carry no demand. The re-anchor safety net fires only when a viewer waits on an unpublished segment, which a native HLS player never requests. Android sends control every 5 s; web uses its normal reporter. **checked in code; confirm on a device first** | `plurxd-media-core/src/copyrange/production.rs:433-520`; `transcode/source_control.rs:643-647`; `transcode/source_actor/growing.rs:430-443`; `clients/apple/Sources/SharedPlayerController.swift:662-709`; `clients/android/.../player/SharedPlaybackOwner.kt:246-262` | Local controller reports on a cadence |
| F6 | Native shared players are separate controllers with almost no recovery. Apple: an HLS item failure is terminal. Android: `rendererFailed` is terminal except one direct 404/410. Their local players retry, reopen on stall and budget recoveries. | `SharedPlayerController.swift:652-660`; `SharedPlaybackOwner.kt:598-614`; compare `clients/apple/Sources/PlayerController.swift:1046-1303` | Retry, stall reopen, recovery budget |
| F7 | Direct play through a cluster node that is not the session owner is cut at 300 s total. | `shared_receiver_forwarding.rs:280-292`; `shared_source_forwarding.rs:1383-1397` | Not forwarded |

### 1.2 Inefficiency that removes the margin

| # | Fault | Evidence |
|---|---|---|
| F8 | Every playlist, init and segment opens **two new** connections to the Source (one for a status call, one for the bytes): TCP + TLS + identity GET + request, twice. About 8 round trips before the first byte, and TCP slow start from zero on every segment. HTTP/1.1, one request per connection, TLS config rebuilt per dial so no resumption. **checked** | `shared_receiver_playback.rs:1658-1700`; `plurxd-app/src/sharing_client.rs:386-460, 508`; `plurx-core/src/sharing_tls.rs:127-146, 232` |
| F9 | Each of those connections is registered and acknowledged in the (replicated) store: at least four durable writes per segment, behind one gate per session. | `shared_source_ingress.rs:54-60, 952, 1020-1092` |
| F10 | Deadlines do not nest. Web waits 10 s for a first byte; the Source may hold 25 s plus two dials. Web allows 120 s per fragment; the Receiver cuts at 30 s. Cluster forward 25 s is shorter than the chain it wraps. A client that gives up does not cancel the upstream request, so retries pile up on the same link. | `crates/plurxd/src/web/player/player.js:525-546`; `shared_source_playback.rs:2117`; `shared_receiver_forwarding.rs:16-17`; `shared_receiver_playback.rs:1641-1657` |
| F11 | The start gate is sized in media seconds: 48 s of media (native HLS) or 16 s (hls.js) must be produced within about 35 s of Source work. At 80 Mb/s that is 480 MB, so the Source must read and remux at 110 Mb/s or the start fails. Every deep resume, out-of-range seek and quality change pays it again. | `transcode/source_actor/growing.rs:1188-1215`; `transcode/rolling/publication.rs:114-122, 201-215`; `source_actor.rs:329-340` |
| F12 | Prepared quality/audio switches rarely fit client bounds (Apple offer 12 s, first frame 6 s; web 8 s; Android 20 s) because the successor must pass the same 48 s gate over a link already carrying the current stream. The server allows 330 s. The offer already carries `expires_in_ms`. | `clients/apple/Sources/PreparedReplacement.swift:483-514, 833`; `plurxd-http/src/http/hls/preparation.rs:2724-2726`; `docs/playback-control/PREPARATION-DEADLINE-ON-THE-WIRE.md` |
| F13 | Play, pause and seek on Apple and Android wait for a control exchange through the Receiver before acting. | `SharedPlayerController.swift:417-441` |
| F14 | The Dolby Vision processed (FEL) upgrade is one-shot on shared: the first "busy" spends the offer for the whole film. Local waits for capacity and retries. | `shared_receiver_playback.rs` start owner (`processed_spent`); `plurxd-http/src/http/hls/processed_upgrade.rs:48-65` |
| F15 | Direct play writes a foreground source row per ranged body and refreshes it every 5 s; a failed refresh cancels read authority. | `plurxd-media-core/src/source_custody.rs:135, 860-985, 1039` |
| F16 | Capacity counts overlapping sessions, not viewers: 8 per server, 4 per share, 2 starts in flight. A replacement session overlaps its predecessor, so two viewers changing tracks can fill a share. | `plurx-core/src/store/sharing_source_sessions.rs:770`; `shared_receiver_playback.rs:975` |

### 1.3 The missing capability

| # | Fault | Evidence |
|---|---|---|
| F17 | Nothing chooses quality by link speed on the shared path. Shared planning rejects every link measurement, so with Auto an 80 Mb/s original starts as an 80 Mb/s copy on any link. There is no Receiver-to-Source throughput measurement at all. **checked** | `plurxd-http/src/http/hls/create.rs:4014-4027`; `plurxd-http/src/http/stream.rs:1623`; `sharing_decision_decode.rs` (refuses `prior_kbps`) |
| F18 | No step-down that works before the buffer empties. Web Auto acts only after 3 supply stalls in 60 s and then reopens. Candidate-based changes cannot be staged on shared. Apple and Android shared players do not adapt. | `crates/plurxd/src/web/player/stall-diagnosis.js:453-551`; `shared_receiver_successor.rs:369-373` |
| F19 | The ladder has nothing between "original" and 20 Mb/s at 4K, then 8 Mb/s at 1080p. A bitrate ceiling cannot be honoured closely. | `plurxd-media-core/src/transcode/ladder.rs:3-13` |
| F20 | No quality policy exists on either side. A share carries libraries and a name; nothing else. `force=original` skips height, bitrate and HDR checks and shared Start accepts it. | `plurx-core/src/store/sharing_schema.sql`; `plurx-core/src/playback/mod.rs:1966` |
| F21 | Nothing tests shared playback over a constrained link. The documented live matrix (two NATs, relay path, 10-minute high bitrate) was never run. | `docs/features/SHARED-LIBRARIES-HANDOFF.md` §5.2 |

### 1.4 Decisions already taken that this plan keeps

- No automatic fallback after a refused copy (E-1AD4A8E48B D1). Here a lower rendition is chosen
  **before** Start by measured link rate or an explicit limit, and shown to the viewer. It is a plan, not a retry.
- The Source plans; the Receiver never re-plans. Limits are applied by narrowing the capability
  document and checking the resulting plan (precedent: `withhold_dolby_vision`,
  `shared_source_playback/receiver_presentation.rs:72`).
- No new watchdogs, no longer client timeouts as a fix, no feature gates, no weakened custody or grant guards.
- The whole-file FullVod copy was retired on 2026-12-25 (E-45279CB676). This plan does not bring it back.
- The peer wire is closed (unknown fields refused). New behaviour is negotiated by a feature
  string in `Identity.features` plus a receiver affirmation header.
- Any change to the shared start path passes the shared-start qualifier
  (`docs/playback-control/SHARED-START-QUALIFICATION.md`).

## 2. Proposals

### P1. One rule for "temporary" and "over"
Every Source and guard answer on the media, status and control paths carries an explicit
persistence: `transient` (with retry-after) or `terminal` (with a typed code). The Receiver retires
a session only on a recognised terminal code or its own local authority. Unknown 5xx, timeouts and
mid-body loss are transient. A VOD segment not produced in time uses the same typed "not yet"
answer local playback uses. Clients get a typed `sharing_source_reconnecting` answer instead of a bare 503.
Fixes F1, F2 and the custody-cap case of F9.

### P2. Liveness from delivery, authority kept local
Split "may this viewer still watch" (local to the Receiver, stays strict, revocation still
immediate) from "is the Source reachable". Any authenticated Source response, including media
bytes, renews reachability. An unreachable Source puts the session in a reconnecting state for a
period aligned with the Source's own 60 s lease; the client keeps playing its buffer and shows
"Reconnecting to {name}'s Cinema". Fixes F4.

### P3. One delivery contract between Receiver and Source
- A small set of persistent, pinned, identity-verified connections per Source (HTTP/2, control and
  media on separate connections so a large body cannot delay a renewal). Identity verified once per
  connection. The per-segment status dial goes away: the resource request already checks grant,
  lineage, custody and lease. TLS config reused per pin. Fixes F8 and most of F9.
- One body-relay function for HLS and direct: head deadline, then idle-only. Range passed upstream;
  on upstream loss the Receiver resumes from the last delivered byte inside the same client
  response, bounded attempts. Fixes F3 and F7.
- Remaining time carried on the wire: the client's block budget is the outer value, each hop
  subtracts its measured round trip, the Source answers "not yet, retry after" before it expires.
  The Receiver joins identical in-flight requests for a session. Prepared-switch client bounds
  derive from the offer's `expires_in_ms`. Fixes F10 and F12.

### P4. Demand that cannot be starved, and a start window sized from rates
- The Source treats delivery as demand: the highest segment served advances the production anchor,
  so a silent client cannot freeze its own producer. Apple's shared player also adopts the standard
  control reporter. Fixes F5.
- The start gate and the production bank are derived from the title's bitrate, the measured
  production rate and the measured link rate (bytes and seconds-to-deliver), not a fixed 48 s / 80 s
  of media. Fixes F11.
- The shared processed-upgrade offer reuses the local capacity wait. Fixes F14.
- Direct play registers once per session and file; a failed refresh inside a valid lease is
  tolerated. Capacity counts viewers, with occupancy shown in Activity. Fixes F15 and F16.

### P5. Native shared players sit behind the local controller
On Apple and Android, shared becomes a delivery source for the existing local player controller, as
it already is on web. Shared plays inherit retry, stall reopen, recovery budgets, buffer settings
and local-first pause/seek. Fixes F6 and F13.

### P6. Link-aware shared quality
- The Receiver measures the Source-to-Receiver rate per share from completed relayed bodies
  (excluding time spent waiting on production), keeps a rolling node-local estimate with its age,
  and sends it with the decision and Start under a new feature (`link_rate_v1`). The client-to-Receiver
  hop uses the existing prior. The planner uses the lower of the two.
- With Auto, a copy is chosen only when the title's peak-window bitrate fits the measured rate with
  headroom. Otherwise the existing encode ladder is used, with added bitrate rungs between original
  and 20 Mb/s at 4K (and at 1080p) so a ceiling can be honoured closely.
- Step-down by height is staged as a prepared successor before the buffer empties, on all clients.
Fixes F17, F18, F19.

### P7. Shared playback limits
One type, `SharedPlaybackLimits`, every field optional (absent = no limit):
`max_height`, `max_bitrate_kbps`, `allow_hdr`, `allow_dolby_vision`, `allow_dv_processing`
(the FEL/RPU/DYN processed upgrades, which is what "enhancements" means in this product),
and Source-side only: `when_over_limit` = `convert` | `dont_offer`, and `max_streams`.

Where it is set:

| Level | Who | Store |
|---|---|---|
| Source default | sharer, Settings → Sharing | settings key `sharing.limits.source_default` |
| Source per share | sharer, on the share's row | side table keyed by grant id; null field = use default |
| Receiver default | viewer's server admin | settings key `sharing.limits.receiver_default` |
| Receiver per share | viewer's server admin, on the share's row | side table keyed by import id |
| Device | each viewer | the existing client quality preference (unchanged) |

Resolution: numbers take the minimum, booleans AND, and the result records **which party set each
binding limit**, so the UI can say "limited by the sharer" or "limited by this server".

Enforcement:
- Source limits are enforced on the Source, in `source_decision`, `prepare_source_direct`,
  `prepare_source_playback` and the prepared-successor Start: narrow every codec entry's caps, clamp
  requested height and HDR, resolve `force=original` as Auto when the original breaks the limits,
  then **assert the chosen plan satisfies the limits**. That assertion is the security boundary.
  Applied after the recipe fingerprint, or frozen into the persisted recipe, so a limit edited
  mid-start cannot cause `sharing_start_conflict`.
- Receiver limits are applied by the Receiver narrowing the caps it already sends, so they work
  against today's Sources.
- A downgrade is a plan with a reason, not a failure. Refusal only when nothing permitted can be
  produced (new code `sharing_limits_unsatisfiable`), or when the sharer chose "don't offer".
- A changed limit applies from the next Start or quality change. Deleting a share still ends
  playback at once, as today.
- Wire: feature `playback_limits_v1` and a receiver affirmation header. When affirmed, the grant
  reply carries the Source's limits for that share and the decision carries a `limits` block
  (effective limits, binding party per field, what was reduced). New Source with old Receiver:
  limits enforced, no explanation shown. Old Source with new Receiver: viewer-side limits only.

### P8. "How this will play"
On a shared title's page the client asks for the existing shared decision (no session is started)
with its real device capabilities, after the page has loaded. The answer shows: delivered
resolution, dynamic range, bitrate and method; what was reduced and by whom; and whether it fits
the measured link. Lists show source facts plus limits only ("4K → 1080p"), never one decision per
row. When no link sample exists the page says "not measured yet". The same verdict appears in the
player's Playback info as "Limited by".

### P9. A constrained-link test rig
An in-process shaped link (rate, latency, loss, outage) between the Receiver and Source test
fixtures, plus a lab recipe (`tc netem`) for real titles. Acceptance for every task above is stated
against it. Fixes F21.

## 3. Tasks for Codex

Fifteen tasks, one effort and one session each, **all startable now and in parallel**. What makes
that possible is `CONTRACTS.md` beside this file: it fixes the interfaces between tasks, which files
each task owns, the branch everything targets (`effort/shared-playback-refine`) and the CI budget.
Read it before writing code. Nothing waits on another task merging: build against the contract and
rebase when the other side lands. Claude (E-1E90EAFB6C) reviews every PR; the umbrella session (E-B64211FA47) gates reviewed
PRs in batches and promotes the branch to `main` in two waves.

The visual spec is binding for T5, T8, T12, T13, T14 and T15: `mockups.html` and `screens/*.png`
beside this file, and the same files in the repo at `docs/mockups/shared-playback-refinement/`.
The owner approved them as drawn on 2027-01-01.

| Task | Effort | Delivers | Proposal | Wave |
|---|---|---|---|---|
| T1 | E-C86C2A1044 | Shared sessions survive temporary Source faults | P1, P2 | A |
| T2 | E-87E14535DE | Segment body rule and resume on the shared relay | P3 | A |
| T3 | E-493A388F7C | Persistent Source channel and request budget | P3 | A |
| T4 | E-578D67B43A | Production follows delivery; rate-sized start window | P4 | A |
| T5 | E-C8926FE5FE | Apple shared player through the local controller | P5, C7 | A |
| T6 | E-BE01EC494C | Link-aware planning on the Source, added ladder steps | P6 | B |
| T7 | E-EF20446D37 | Limits model, storage, API, Receiver narrowing | P7 | B |
| T8 | E-BD90AFF0D6 | Limits and How this will play UI: web | P7, P8 | B |
| T9 | E-F8BE5A28D5 | Shaped-link test rig and acceptance matrix | P9 | A |
| T10 | E-BC68BFA217 | Link measurement per share on the Receiver | P6 | B |
| T11 | E-272CCC95AD | Limits enforcement and pre-play decision on the Source | P7, P8 | B |
| T12 | E-8D1F5A65D1 | Android shared player through the local controller | P5, C7 | A |
| T13 | E-7FFEB592E0 | Web shared player: reconnecting, staged step-down, nested bounds | P1, P3, P6 | A |
| T14 | E-F840DA1B95 | Limits and How this will play UI: Apple | P7, P8 | B |
| T15 | E-EC51C056F1 | Limits and How this will play UI: Android | P7, P8 | B |

To start a task: `effort resume <effort>`; clone plurx into your own workspace and check out
`effort/shared-playback-refine`; `effort bind <effort> --workspace <your clone>`; unbind the
coordinator's clone from that effort; cut `codex/spr-t<N>-<slug>`.

Acceptance criteria for each task are in its effort. Test resources are limited: sessions dispatch
no workflow and request no lane (CONTRACTS.md section 2).

## 4. Decisions

1. Mockups: approved as drawn by the owner on 2027-01-01.
2. Over-limit titles are converted by default; `dont_offer` is a per-share choice (coordinator decision A-64F28FF4, open to the owner's review).
3. Viewer-server limits cover every user; each device keeps its own Quality setting (coordinator decision A-A2F129F7, open to the owner's review).
4. Bitrates on the wire and in the API are in kbps (`max_bitrate_kbps`), following `prior_kbps`.

## 5. Registry

Group G-83FCF880. Umbrella effort E-B64211FA47 (an Astra session: launches the task sessions, gates and merges reviewed batches, promotes the waves). Design, contract and review: E-1E90EAFB6C (Claude). Tasks T1-T15 are slices of the umbrella; their efforts are in the table in section 3.
Status page: /Volumes/Untitled/agent/claude/STATUS-shared-playback-refine.md
