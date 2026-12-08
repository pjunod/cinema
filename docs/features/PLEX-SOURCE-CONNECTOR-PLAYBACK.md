# Plex source connector: playback design (T3b)

**Status:** design, reviewed by Fable on 2026-12-04 (approve-with-changes, every finding accepted). Implementation is in progress on the effort branch.

This document is the implementation design for plan task T3b
([PLEX-SOURCE-CONNECTOR-PLAN.md](PLEX-SOURCE-CONNECTOR-PLAN.md) §3.3, §7, §9).
Where the two disagree, this document wins: it records what review and the
T3b measurements changed. The review itself is logged in
[PLEX-SOURCE-CONNECTOR-REVIEW.md](PLEX-SOURCE-CONNECTOR-REVIEW.md) under
"T3b design review".

## 1. Slices

| Slice | Scope |
|---|---|
| T3b-1 | Foundations: the PMS playback client and its fixtures; purpose keys while Plex is on; the end-outbox defence; the Plex session store (authority, activation, renew, retire, settle) |
| T3b-2 | Single-owner transcode playback end to end |
| T3b-2b | Cluster forwarding of Plex media and control to the owner node, carrying the viewer address |
| T3b-3c | Make-before-break successors for HLS (§5.2). Needs no capture; built first |
| T3b-3b | Sidecar text subtitles (§5.4). The whole-track route needs capture T0-S1, and native HLS renditions also need T0-S2. SRT→WebVTT conversion and the rendition playlist generator can be built before them |
| T4a | Progress binding and the timeline position (§6). Needs no capture |
| T4d | Scrobble at End, the watched route's marks and the resume fallback (§9). Synthetic fixtures until a recapture before T6 |
| T3b-3a | Direct play, a range proxy (§5.3). Needs captures T0-D1 and T0-D2. The capture-independent parts (proposal, decided part key and size, range planner, chunking, the forwarded Direct operation, the split budget, client decoders) may be built first, but every direct Start stays refused until T0-D1 and T0-D2 are measured (A-A6BC6BCF) |

## 2. Measurements (T0 server, 2026-12-04, PMS 1.43.6)

| # | Observed | Settles |
|---|---|---|
| F16 | A shared account's token lists `/transcode/sessions` and stops its own transcode (200, then 404). `/status/sessions` answers 403 to it. | The sweep can use the playing token. A Plex classification check is possible only with the owner's token. |
| F17 | Without a `subtitles` parameter, Plex picks the playing account's default subtitle and sends it as a separate `segments-subs` stream. `subtitles=burn&subtitleStreamID=N` burns it; `subtitles=none` ignores it. | Cinema always states `burn` or `none`, and refuses a decision that leaves a subtitle as a separate stream. |
| F18 | Once a timeline has been reported, the owner's `/status/sessions` lists the session with `Session.location`. A LAN viewer of a shared account was reported as `wan`. | The D2 check for owned servers: forwarded a public address but Plex says `lan` → stop. A `wan` answer for a local viewer is stricter and harmless. |
| F19 | A `state=stopped` timeline ends the transcode; a following `stop` answers 404. | End sends `stop` first, then the stopped timeline. A 404 settles. |

## 3. Session store (T3b-1)

- **Authority.** `PlexSessionWriteAuthority` is minted by `prepare_plex_session_authority`. It is separate from Cinema's `ReceiverSessionWriteAuthority`, whose writers key on the Cinema recipe and whose SQL the goldens pin.
  - It reuses the `SCOPE` text and the login policy predicate.
  - It adds the Plex switch, the `PlexSource` floor and a kind pin: the import must have a `sharing_plex_imports` row, so a Cinema import cannot mint a Plex authority.
  - A golden pins the Plex SQL.
- **Recipe.** `PlexSourceRecipe {kind: "plex_source", version, reference, file_id, file_revision, lifecycle_generation, plex_session, request_json, parent_login_hash}` with `deny_unknown_fields`.
  - It holds no delivery: Plex chooses that after the row is written.
- **Activation** is one transaction:
  - the `media_sessions` row, request, lease and pointer, through the shared activation function with a Plex hook;
  - the `sharing_plex_sessions` row in `starting`, with the proposal, viewer address and `player_key`.

  It is written before the decision request, so a crash still owes a stop.
- **Playback identity.** The route's playback id is `hash(user, playback_id, request_id)`, like Cinema's `receiver_playback_id`: unique per Start, so a fresh Start from a player never meets the live session's playback pointer, and identical on an exact retry, which claims under it again and replays the published answer. The row's `player_key` (v157) is `hash(user, playback_id)`: it names the viewer's player for supersession (§4).
- **Budget.** At most 2 unsettled transcodes per import, counted in the activation transaction across the cluster. An `ending` row still counts until it settles. The one exception is a make-before-break successor, which may briefly make it 3 (§5.1, A-17288344).
- **Transitions:**
  - `starting → active` records the delivery Plex chose and publishes the Start answer (route ready, request resolved) in one transaction, so an exact Start retry replays it.
  - A refusal retires the session (`media_sessions` row, request and pointer; Plex row to `ending`) and then settles the Plex row as `absent`. These are two transactions. A crash between them leaves an `ending` row, which the sweep settles.
- **Renew** carries the full authority in its SQL: login and policy, `SCOPE`, Plex switch, floor, exact owner node and epoch (PF-23). Only an `active` row renews, the lease never moves back, and a refused renewal ends the session.
- **Retire** is fenced by the exact owner node, epoch and floor, and needs no login authority. It only ever ends access, and it must still work after unlink, user delete or import disable have removed that authority.
- **Settle.** `ending → ended` with `stopped`, `absent`, `token_refused` or `expired`. A `starting` or `active` row whose route is no longer live settles directly, so the sweep can close an orphan. Replaying the same settlement is a no-op; a different one is refused.

## 4. Playback (T3b-2)

- **Viewer address (D2, PF-20).** Computed once at Start from the socket peer and the trusted-proxy list:
  - A global address is forwarded as `X-Forwarded-For` on every Plex request of the session.
  - A non-global address is allowed only when the dialled connection is `Local` and the viewer shares an attached subnet with the dialled PMS address.
  - Loopback, link-local and unspecified addresses are refused. v4-mapped addresses are normalised.
  - A request from an untrusted peer that carries `X-Forwarded-For`, `Forwarded`, `X-Real-IP` or `Via` is refused: it is evidence of an unconfigured proxy.
  - The refusal is `409 sharing_plex_viewer_address_unverified`.
  - A session admitted as local ends if a later request arrives from outside the admitted subnet.
- **Playing account (D1, D3).** T4b and T4c replace this rule (§7, §8).
  - An owned server plays under the viewer's own link when it is the linking account, otherwise under the admin's link.
  - A shared server plays only for the linking account (`409 sharing_plex_viewer_link_required`) until T4c, which lets a viewer play it under their own link (§8).
  - The sealed token is re-resolved on every renewal. Unlink, user delete, assignment removal and import disable end the import's sessions.
- **Pre-session decision.** `{file_base}/decision` for a Plex file is answered by `plex_source::decision`, never by a transcoder:
  - The same local checks as a Cinema file read (active import, generations, assignment, `ensure_current`), under the catalogue request budget, then one metadata read of the item. The part and revision are checked as the Start checks them.
  - Refusals certain from local facts answer with the Start's own code: `409 sharing_plex_viewer_link_required` (a shared server, a viewer without a link it is shared with), `409 sharing_plex_viewer_address_unverified`, `400 sharing_invalid_request` for a track the Start could not map. `force=transcode` is accepted and changes nothing. `force=original` (sent whenever the viewer's saved quality is Original) is answered with the same transcode and a reason saying the original is not offered from Plex yet: direct play from Plex is T3b-3. Its Start carries no height, so it plays at the source's height and Plex copies H.264 video.
  - It is built as the closed `EngineDecision` and goes through `project_decoded_decision`, like a Source's. `method: "transcode"` (never `remux`: Apple and Android derive a copy from any other method), `delivery {mode: "transcode", sessions_url, audio}`, and `play_url` equal to `sessions_url`; the projection accepts the Start as a transcode's play URL only when it is the delivery's own `sessions_url`.
  - `delivered_dynamic_range: "sdr"`, no Dolby Vision, `container: "mpegts"`, `markers: []`. `delivered_audio` states what every Plex Start asks for: AAC, always encoded (`directStreamAudio=0`), held by client-profile upper-bound limitations to at most 2 channels, 48 kHz and 160 kb/s; Plex chooses the exact encoding within them, and the `reason` says so. Upper bounds rather than exact values: an exact channel count would risk Plex refusing or upmixing a mono source (Plex may have a `match` limitation; unverified). With `directStreamAudio=0`, an AAC source is re-encoded too.
  - `ladder` lists the rungs the Start maps a height to, at or below the source; `quality_candidates` is absent, because the Plex Start takes a height, never a candidate id.
  - `source`, `audio` and `subtitles` come from the catalogue. Every subtitle is `native: false`; ASS/SSA and `mov_text` are also `text: false`, because Plex can only burn them. A selected subtitle sets `selection.subtitle_requires_burn_in`.
  - It is advisory: the Start's own Plex decision is authoritative.
- **Supersession.** A Start whose `player_key` matches an unsettled session of the same user retires it before its own activation. A session this node owns ends through its actor with reason `superseded` (route retired, `stop`, stopped timeline, settle). A session is registered on its node before Plex is asked, so a predecessor still starting here is found and ended by its own actor too. One another node owns, or a lapsed owner's, has its route retired by its exact owner from the superseding node, which then tells Plex through the import's verified connection; a refused retire (the owner epoch moved) sends no stop. The sweep, by contrast, never touches a live owner's route; ending a live remote predecessor through its own actor is an open follow-up (REVIEW, open items). The Start waits at most 10 s in all, however many sessions it supersedes; a session whose stop failed stays `ending`, still counts against the budget, and a full import then answers `429 sharing_start_capacity`. The budget never admits a third Plex session per import. One window remains: a predecessor another node is still starting can reach Plex's transcoder after its row was settled here; its activation then fails on the retired route and it stops itself. Because the store refuses an authority observation older than 5 s, a Start that superseded proves its authority again before activating.
- **Decision.**
  - Only `generalDecisionCode` 2013 is `sharing_plex_remote_not_allowed` (422, final). It is not 403: on the shared wire, 401/403 mean the viewer's authority is gone, and clients retire it (A-C7792419).
  - An HLS start also needs `transcodeDecisionCode` 1001. Anything else is refused and logged.
  - For owned servers, after the first timeline Cinema reads `/status/sessions` with the owner's token. A `lan` classification of a forwarded public address stops the session (D2).
  - Shared servers cannot be checked (F16); see ask A-3AC020F3.
- **Start answer.**
  - `session_id` and `control.generation` are canonical v4.
  - `vod: true`, `start_seconds: 0`, `media_origin_ms: 0`. Clients seek to the resume point themselves; web treats a nonzero `start_seconds` without an origin as playlist zero.
  - `control_epoch` is the route's owner epoch.
  - `encoder: "plex"`, a one-rung ladder.
  - The answer passes the same projection checks as Cinema's shared Start, and the web validator test asserts `vod` stays true.
- **HLS.**
  - The master is generated from the decision.
  - The index is fetched and validated once before Start is answered, then cached. `NNNNN.ts` becomes `seg<n>.ts`, and `ALLOW-CACHE` and `START` are stripped. It must end with `ENDLIST` and pass `validate_sharing_playlist` (1 MiB).
  - A segment request is served only for `n` below the listed count. Otherwise 404, with no Plex call.
- **Status.**
  - The six-key envelope carries the Start reference (import, item, file, revision).
  - `fetched_end_ms` comes from segments served, not `/transcode/sessions`; `reported_position_ms` is the viewer's own position (§6).
- **Control.**
  - `ControlResponseV1` answers `action: none`.
  - Selection changes answer `action: none` with `delivery.preparation: "none"`, the declined-successor answer, so the client makes a fresh Start. A client that can hold a prepared successor is instead staged and offered one, as Cinema offers it (§5.2).
  - Seek needs nothing (F2).
  - End: DELETE → 204; `demand: end` → 200 with `lease.state = "ended"`; later requests → 410.
  - Every control and resource request re-proves the authority (§3).
  - The control lease (`lease.expires_at_unix_ms`) is the idle deadline below.
- **Idle end.** Each session keeps an activity clock, touched by every media, status and control request it serves (direct or forwarded) and held while a segment body is open. When no body is open and no request has arrived for more than `VOD_LEASE_TIMEOUT_MS` (300 s), the actor's next tick ends the session `expired` through the normal End (`stop`, the stopped timeline when the session has a position (§6), settle). This mirrors Cinema's sliding VOD idle TTL (`vodserve::SESSION_IDLE_TTL`, 300 s, strictly greater than, touched by served media and accepted control, with the control lease answered as the idle deadline), which is what ends an abandoned Cinema receiver's Source session. The route records no `expired` terminal reason, so an idle end retires the route as `deleted` (the client's release) and logs `expired`.
- **End and sweep.**
  - `stop`, then `timeline state=stopped`. 2xx or 404 settles.
  - `token_refused` only on a 401 from `stop` itself. Any other failure retries with backoff, then `expired` at lease expiry plus 5 minutes.
  - Ownership is the `media_sessions` lease. A missing or lapsed route lets any node settle.
  - The sweep re-selects the connection through the verified selection, never the row's stored text.
- **Subtitles.** T3b-2 burns any selected subtitle (`subtitle_burn` or `subtitle`) and reports it as burned. T3b-3 serves text subtitles as sidecars (A-D71FE0BC).
- **Codes.** Wire codes on the shared playback surface carry the `sharing_plex_` prefix. Unprefixed `plex_*` names are admin-route codes and log reasons (A-B67E92AA).
- **Routing.**
  - The Plex media layer runs before `receiver_media`.
  - A non-owner forwards a live route (active, lease unexpired) to its exact `owner_node_id` and `owner_epoch` over the internal cluster router (T3b-2b), on Cinema's receiver forwarding transport: `/internal/cluster/sharing/receiver/plex/forward` streams resources, `/internal/cluster/sharing/receiver/plex/control` carries status, control (canonical body, 64 KiB) and DELETE with a member-signed reply. Both authenticate the calling member over the exact request, with Cinema's body bounds and deadlines.
  - The edge computes the viewer address once (`client_ip` from its socket peer and trusted proxies), refuses forwarding headers from an untrusted peer as Start does, and carries the address in the envelope; no client header crosses the hop. The owner accepts the address only from that authenticated envelope and applies `still_admits` to it.
  - The owner serves the hop through the same `media::serve` as a direct request, so authority re-proof, the subnet check, segment bounds and ended answers are identical. It refuses a hop whose incarnation or owner epoch is not its live session's.
  - A relaying node passes a control answer on only if it is a `ControlResponseV1` valid for the exchange or an error among `ControlErrorBody`'s status pairs; otherwise it answers `control_unavailable`.
  - An unreachable owner answers 503 with `Retry-After` for resources and DELETE, and `control_unavailable` for control. A lapsed lease can never renew again (renewal requires a live lease), so its route answers as ended, with no hop, like an ended route; the sweep settles it. A Plex session never falls through to Local HLS.
  - Node drain and removal do not wait for Plex sessions. They use no local encoder, and a session never moves to another owner. A lapsed owner's sessions are stopped and settled by any node's sweep, and the viewer's client starts again (A-44B9A942).

## 5. T3b-3: successors, direct play and sidecar subtitles

Reviewed by Fable on 2026-12-04 (asks A-17288344 and A-A6BC6BCF). These rules amend the T3b-3 draft; where they disagree with the plan, they win.

### 5.1 Budget (A-17288344)

- **Superseding fresh Start.** Stop first, then start: at most 2 unsettled transcodes per import, flat (§4 "Supersession").
- **Successor.** A successor names an active predecessor P: the same import, user and `player_key`, and no other unsettled row names P. It passes when the import's unsettled rows other than P number fewer than 2, and the import's total, the successor included, stays at or below 3. So one player's switch can briefly run a third transcode, but two players switching at once cannot reach 4: the second successor finds 2 rows besides its own predecessor.
  - The row records `predecessor` (SQLite v158; the replicated store takes an exact upgrade step, like v157's). The activation transaction checks the rule, so it holds across the cluster.
  - An unacknowledged successor is withdrawn after about 60 s (§5.2).
- **Direct proxies** are counted separately: fewer than 4 per import (T3b-3a).

### 5.2 Make-before-break successors (T3b-3c, HLS only)

The wire is Cinema's shared successor wire (`http/shared_receiver_successor.rs`), unchanged: clients already speak it.

- **Trigger.** A control exchange that meets all of these:
  - the client accepts `prepare_replacement` and `shared_prepare_replacement` (Cinema's promise to consume a shared successor), and its latest capabilities declare `dual_player_preparation`;
  - the Plex digest of its selection differs from the session's. The Plex digest covers what a Plex Start can change: the quality, the audio track and the burned subtitle track. The session's own digest is that of its first accepted exchange (Cinema's and Local's rule); a successor's is the ask it was staged for;
  - the session has no successor slot in use.

  Each ask is dispatched once. The operator switch that Cinema's prepared handoff honours (`prepared_quality_handoff`) applies here too.
- **Start.** The successor request is Cinema's `successor_request` of the predecessor's retained request, with a fresh request id, anchored at 0 (a Plex session always starts at zero). It runs through the same internal Start as any Plex Start, with these differences:
  - The viewer address is the predecessor's admission. A forwarded address stays the original public address; a local admission has just passed `still_admits` on the triggering control.
  - The authority is proven afresh for the login that the triggering control request presented (its bearer), not for the predecessor's stored parent hash. A request that presented none proves the predecessor's own login afresh: a capability-only client, or an exchange forwarded over the T3b-2b hop, which carries no client header.
  - The playing account is the predecessor's (D3 gives the same answer), and so is the player (`player_key`).
  - It supersedes nothing: the predecessor plays on until the client commits.
- **Answers.** `delivery.preparation` is:
  - `staging` until the successor's Start is published;
  - then `offered`, with `ControlAction::Prepare` naming the successor's session, playlist, control bootstrap, `media_origin_ms: 0` and effective selection. Every repeat of the offer carries the same `action_id`;
  - `none` when the budget, Plex's decision or the Start refuses. A refused ask is never retried with other parameters, and the client reopens.
- **Acknowledgement**, sent to the predecessor's control:
  - `committed` with `committed_media_origin_ms: 0` and the same digest commits. The successor becomes an ordinary session, and the predecessor ends as `superseded` (stop, stopped timeline, settle).
  - `aborted` or `failed` withdraws the successor.
  - An `action_id` this slot never offered, or one past the deadline, answers `409 stale_control`.
  - Acknowledgement answers are retained and replayed byte for byte for an exact repeat, also after the commit retired the predecessor on this node. A changed body under an answered sequence is `stale_control`.
- **Uncommitted successor.**
  - It reports only `paused` timelines, at the predecessor's position.
  - It is withdrawn when its predecessor ends, about 60 s after it was dispatched without a commit, when a newer ask arrives, or on `aborted`/`failed`. Withdrawal is the ordinary End with route reason `replaced`: stop, the stopped timeline when there is a position (§6), settle.
  - A newer ask is dispatched only once the withdrawn successor has settled, so that its row no longer names the predecessor.
  - It stages nothing of its own until committed.
- **Idle end.** Requests to an uncommitted successor count as activity for neither it nor its predecessor; its deadline bounds it. A commit starts its idle clock.
- **Forwarding.** Successor control exchanges that arrive at a non-owner node go over the T3b-2b hop unchanged; the owner answers them through the same `media::serve`. A forwarding node cannot replay a commit answer once the predecessor's route is retired: it answers `410 session_ended` without a hop, so the client reopens, and the fresh Start supersedes the successor by player key.

### 5.3 Direct play amendments (T3b-3a)

1. Bytes go through `media::serve` (`still_admits`, `serving`) for local and forwarded requests alike. Revocation is bounded by one renew interval plus one 16 MiB chunk.
2. A Plex 403 mid-body aborts the body. The session ends with a recorded reason, and later requests answer that reason, not a bare 404.
3. A part 403 gets a neutral final code unless T0-D2 shows a distinguishable body. It never reaches the client as 401 or 403, is never retried, and is never moved to HLS by Cinema.
4. The timeline's state comes from byte activity, with a fixed position that cannot scrobble; T0-D1 measures its effect on `viewOffset`. The real position comes with T4 (§6 gives it to HLS sessions).
5. The container comes from the catalogue's `Media.container`, and the part key's extension must agree.
6. A Plex decision that names a different Media or Part is refused (multi-version test).
7. A direct ask that Plex answers with 1001 (a transcode) answers `422 sharing_plex_direct_unavailable`; clients decide again with `force=transcode`.
8. An owned-server direct session that Plex does not list is ended (fail closed). Direct play is not enabled on owned servers until T0-D1 is measured.
9. A paused direct session has no activity: Cinema's direct idle rule is mirrored.
10. An ended direct route answers `404 sharing_delivery_unavailable` only when no reason was recorded.

Every direct Start stays refused until T0-D1 and T0-D2 are measured (A-A6BC6BCF).

**Status:** built in `plex_source/direct.rs` short of T0-D1/D2. Its timeline waits for a beat, then holds the position under 90 %; tests lift the gate by a `cfg(test)` seam.

### 5.4 Sidecar subtitle amendments (T3b-3b)

- An over-size or unparseable subtitle is a typed refusal, not a missing track.
- The whole-track route is bound to a live session. This is a deliberate difference from Cinema's pre-session asset route (plan §7.2 point 4).
- External sidecar files (`Stream.key`) are out of scope.

**Status:** SRT→WebVTT (`plurx_plex::subtitles`) and the rendition generator are built and tested; they serve nothing until T0-S1/S2.

### 5.5 Provisional constants

The 16 MiB chunk and the 4 open bodies per session are provisional; revisit them at T6. They are not security bounds.

## 6. T4a: progress binding and the timeline position

Reviewed with the T4 design (Fable, 2026-12-04, amendment 1). Plan §8 holds: Cinema's per-viewer shared history (`sharing_watch`) stays authoritative; nothing Plex holds is read back.

- **Beats.** `POST /shared/imports/{import}/items/{item}/progress` looks a beat's `session_id` up among the Plex sessions this node owns before Cinema's receiver sessions. A Plex session records it under exactly Cinema's conditions, otherwise `503 sharing_progress_session_binding_unavailable`:
  - the beat's login, user, import and item are the session's (a committed successor's intent carries its triggering login, §5.2), and its `session_id` is the session's own;
  - the Start is published and the session still serves (not ending, no refused renewal, inside its lease);
  - the session is what the viewer watches: an uncommitted successor binds nothing, and beats keep naming the predecessor until the commit.

  Answers are Cinema's: 200 `{sequence}` for applied and replayed beats, 409 `sharing_progress_stale` or `sharing_progress_conflict` with `current_sequence`. A beat is no idle activity, as in Cinema.
- **One writer.** Cinema's `save_receiver_progress` and Plex's `save_plex_progress` are the same ordered writer, parameterised by the session kind's fresh values, live-session predicate, refusing assertion and library. The bounded preimage read, the sequence order, the library-conflict rule, the outcomes and the transaction's before/after proofs are shared. Cinema passes its own strings, and its SQL is pinned byte for byte (`store::cinema_goldens`).
- **Plex authority.** The Plex write is guarded by the full Plex authority (login, policy, scope, the Plex switch and kind pin), the exact published owner (the route active under its node, epoch and lease; the request resolved with the published answer; the Plex row `active` with Plex's delivery), the bearer session, the job lease fence, the playback pointer, the played item and the `plex_source_v1` floor. A retired route, a moved owner or epoch, a switched-off source or a lapsed authority refuses, and writes nothing.
- **Non-owner node.** The session registry is node-local, so a beat that reaches another node answers 503, exactly as a Cinema beat does. Forwarding beats for both kinds over the control hop is a shared follow-up.
- **Timeline position.** Each session keeps the viewer's last report: an accepted control exchange (`seek_target_ms` or else `position_ms`; paused when `playback_rate` is 0, which only `hold` allows, or the demand is `hold`) or an applied or replayed beat (its position; the last control's rate stays). Until the first report, the first segment fetched seeds it with that segment's start, `playing`, at the time of the fetch. Apple sends control only on play, pause, seek or a selection change, so its first report is often its first beat, about 10 s in. Every 10 s Plex is told:
  - that position, `playing`, or `paused` when the viewer paused or the report (or seed) is older than 30 s (a paused timeline still keeps the transcode alive, F14). A client that never reports is therefore paused where it started, not playing until its idle end;
  - nothing, before any segment was fetched: no position is made up, and never `paused` at 0, which could reset Plex's `viewOffset`.

  The highest fetched segment used to be sent as `playing` always: it ran ahead of the viewer, and a resume near the end could auto-scrobble the playing account early (F8). It is no longer sent to Plex at all.
- **Status and End.** The status's `reported_position_ms` and End's stopped timeline (`LastPosition`) carry the same position, so Plex's `viewOffset` is left where the viewer was. With no position (nothing fetched), the status omits it and End sends the stop without a stopped timeline. `fetched_end_ms` and control's `fetched_through_ms` stay the segment estimate: they say how far the client fetched.
- **Successors.** An uncommitted successor still reports only `paused` at its predecessor's position, and its stopped timeline carries that position. Once the predecessor is gone, or while it has no position, the successor reports nothing and its End sends no stopped timeline. A committed successor starts from its predecessor's last report, the report's age included, unless it already has a newer report of its own; its own first-fetch seed never outranks the predecessor's report.

## 7. T4b: viewer accounts on owned servers

Reviewed with the T4 design (Fable, 2026-12-04, amendments 2-8 and 11); owner decisions D1-D3, asks A-2B136608 (a linked viewer whose account cannot reach an owned server plays under the admin's account) and A-0D767D4F (a plex.tv 401 refuses with relink, no fallback). Shared servers for linked viewers are T4c (§8).

- **Choice (`plex_source::account`).** The decision and each fresh Start choose the account once, after the viewer is admitted; a Start chooses after its request is claimed, so an exact retry replays its answer without asking plex.tv. The first rule that matches decides:
  - the viewer imported the server: **Importer**, the import's token, row `user:{id}` with the link's `account_uuid`. plex.tv is not asked. Without that link (the importer unlinked): `409 sharing_plex_token_rejected`, permanent until an administrator refreshes the import (a store error is `503 sharing_start_unavailable`);
  - the viewer's own link lists the server with a token: **Viewer**, that token, row `viewer:{id}` with the link's `account_uuid`, on an owned or (T4c) a shared server;
  - plex.tv refuses the link (401): `409 sharing_plex_viewer_relink_required`, and the link records `last_error = "token_rejected"` (compare-and-set on the sealed token it read). No fallback;
  - plex.tv unreachable: `503 sharing_plex_account_unavailable`. No fallback: a linked viewer of an owned server cannot start while plex.tv is down;
  - otherwise (no link, or not listed) on a shared server: `409 sharing_plex_viewer_link_required` (D1, T4c);
  - otherwise (no link, or not listed) on an owned server: **Admin**, the import's token, row `admin:{importer}` with no account, only while the importing account is still linked; otherwise `409 sharing_plex_token_rejected`, so nobody starts under the token of an account that unlinked.
- **Every fresh Start proves its authority again after the choice.** Choosing may wait on plex.tv (up to 5 s, longer behind another request's fetch for the same user) whatever account it picks, and the store refuses an authority observation older than 5 s; a successor asks nothing and is not re-proven.
- **The viewer's token is proven on the item.** Under Viewer the item is read once more with the viewer's token, so Plex's own share filters decide. A 404 or 403 refuses finally (`409 sharing_plex_viewer_not_permitted`), never under the admin's account. A 401 under a reused token evicts it and fetches once more; a refetch that no longer lists the server refuses (`not_permitted`), and a 401 under a freshly fetched token is final (`409 sharing_plex_viewer_token_rejected`, not relink: plex.tv still lists the server). A PMS 401 at the Start's decision, start or index answers that code under Viewer, and `409 sharing_plex_token_rejected` under Importer or Admin (an administrator refreshes the import); T5 answers a 401 on the decision's and the Start's catalogue read with the import's token the same way, and marks the import for its administrator. **Every viewer-facing `message` on the decision and Start is a literal sentence this server wrote** (per code, per neutral `reason`, and admin or viewer for `sharing_plex_token_rejected`), never text from Plex (`generalDecisionText`, error bodies) or a peer; native apps show it as sent, web keeps its closed code table. A PMS 403 there under Viewer is the share refusing the title (`409 sharing_plex_viewer_not_permitted`, as on the item read); under Importer or Admin it stays `503`. None is ever 401 or 403 (A-C7792419).
- **Tokens never stored.** `PlexAccountManager` keeps each user's whole plex.tv `resources` answer in memory for 60 s (8 s when plex.tv was unreachable), keyed by the sealed link it was read with (a re-link reads afresh), one request per user at a time, each bounded at 5 s, counted in `plurx_plex_source_requests_total{endpoint="tv_resources",outcome}` (T5: every plex.tv and PMS request is counted where `plurx-plex` sends it; `outcome` is the HTTP class, see the operator guide). It is evicted on unlink, user delete and a PMS 401 under the viewer's token. The session holds the playing token in memory.
- **Which token for which call.** The playing token serves the session's own transcode: decision, start, index, segments, timelines and stop. The D2 owned-server check reads `/status/sessions` with the import's (owner's) token (F18).
- **Store (SQLite v159).** `sharing_plex_sessions.playing_account_uuid`, with a one-directional CHECK (a uuid needs a playing user). Writers require a playing user to name its uuid (`PlexSessionRow::valid`, `exact_row`). Activation (over the row JSON) and renewal (over the row) require `plex_accounts` to still hold that user with that uuid, so an unlink, a user delete or a re-link to another Plex account refuses the next renewal on every node (PF-23). A legacy `user:` row without a uuid fails its next renewal and the client reopens. `plex_accounts` is an ungated adjunct on every member, so the floor does not change. The replicated store takes the exact v158 → v159 step; the Hiqlite import projects the column as NULL below v159. Only the Plex golden moved; Cinema's are unchanged.
- **Successors keep the account.** A successor carries its predecessor's account (source, uuid and token) and never asks plex.tv; its budget predicate requires the predecessor to play as the same account. A fresh Start always chooses again, so a viewer who linked mid-session plays as themselves from their next fresh Start, which supersedes the Admin session; the predecessor is stopped with its own token.
- **Access lost mid-session.** A PMS 401 or 403 on a segment or a timeline ends the session `revoked`; only a 401 evicts a viewer's token. Later requests answer as an ended route (404 for resources, 410 for control), and the client's reopened Start answers the typed code. A `stop` refused with 401 or 403 settles `token_refused`. `plurx-plex` keeps 403 (`PmsError::Forbidden`) apart from 401 in both `body()` and `stream()`; existing callers treat it as before (an import read refused, a stop refused).
- **Unlink order.** The link row is removed first (compare-and-delete), so activation and renewal refuse cluster-wide at once; then this node ends, and waits at most 10 s for, the user's sessions under their own link (Importer and Viewer) and every session of the imports they made; then it signs out of plex.tv with the token read beforehand, so each stop still held a token Plex accepted. The user's sessions under another administrator's account play on. Other nodes' sessions end at their next renewal; if sign-out revokes resource tokens they settle `token_refused` and Plex expires the transcode (F11). A user delete ends every session of the user, waits the same way, then signs out. The cache is evicted before the delete and again after it, so a Start in between cannot keep the removed link's token. When a concurrent re-link wins the compare-and-delete, nothing is removed and nothing ends. A Start that activated before the delete but registered after this node's scan of its sessions survives until its first renewal (about 10 s), the same bound as sessions on other nodes.
- **Sweep, End and supersession (`token_for_row`).** `user:` and `admin:` rows stop with the import's token. A `viewer:` row stops with a token fetched for the same viewer, only while their current link is still the row's `playing_account_uuid`; otherwise no stop is sent (another account's stop could answer a misleading 404) and the row settles `expired` after the lease plus 5 minutes.
- **Progress.** T4a's beats bind to Viewer sessions unchanged; the progress predicate needs no account term (renewal ends a session whose link went).

## 8. T4c: shared servers for linked viewers

Moved to [PLEX-SOURCE-CONNECTOR-SHARED-SERVERS.md](PLEX-SOURCE-CONNECTOR-SHARED-SERVERS.md).

## 9. T4d: Plex's watched state under the viewer's own account

Reviewed with the T4 design (§4.2, §4.3, Q6, Q7; amendment 10 wins over §4.2's beat-time scrobble) and Fable's T4d review. Cinema's `sharing_watch` stays the only history Continue Watching and watched badges read (§6, plan §8). **Own** is the viewer's own Plex account: Viewer (their link's token) or Importer (they imported the server). Under Admin nothing below is sent or read: that account hears only the timelines, and Plex auto-scrobbles it near the end (F8).

- **Scrobble at End.** A session keeps whether its last applied (or replayed) beat said watched; a commit moves that to the successor and stops the predecessor taking more, so a playback scrobbles once, at its last End, even if the successor never beat. At End, after `stop`, the stopped timeline and the row's settlement, an Own session sends `GET /:/scrobble?key={ratingKey}&identifier=com.plexapp.plugins.library` with its playing token (any 2xx, body unread; 5 s) only if its last beat was watched, Cinema's watch still says watched (one read), Plex settled `stopped` or `absent`, and the viewer drove the End (`deleted` or `superseded`): never on idle expiry, a revocation (unlink, deleted user, refused token) or a withdrawn successor. It covers Cinema thresholds below Plex's own. Playback never unscrobbles. A failure is logged and counted; the settlement is what it was. A session the sweep ends (its node gone) never scrobbles: the watched flag lived in that node's memory.
- **Watched route.** After `viewer_watched` commits for a Plex import, one background task per (user, import, item) on the node waits 0.5 s, reads Cinema's watch then, chooses the account (§7) and, under Own, scrobbles or unscrobbles. A request while it runs makes it read again when done; it sends only what differs from its last send, so quick toggles end in Cinema's final state, sent once. At most 256 pending per node (past that: skipped, counted with the requested mark), at most 4 sending, 15 s per pass; a drop guard frees the key if the task panics or is aborted. Every failure is counted (store read, server unreachable, plex.tv down, a refusal, the 15 s bound); an unchanged mark, a non-Plex import, Admin and a viewer with no link are not. Single-flight is per node: toggles on two nodes can reach Plex out of order, and Plex then keeps the last to arrive until the next toggle. The answer never waits for it. **Marking unwatched under Own clears that account's Plex `viewCount` and `viewOffset`.** A 401 under a viewer's token evicts it, as on a Start.
- **Resume fallback.** `GET /shared/imports/{import}/items/{item}` of a Plex movie or episode with no Cinema history, under Own, reads the item with the playing token and answers `viewOffset > 0` as `watch: {position_ms: viewOffset, duration_ms, watched: false, sequence: 0, updated_at_ms: lastViewedAt × 1000}` (0 when absent). Best effort: 2 s in all, one charge to the server's viewer budget (spent: no fallback); any failure (budget, timeout, 404, plex.tv refusing or down) is no watch and a 200, never a 409. A plex.tv 401 there is kept for quiet asks but never sets the link's `last_error` (`server_access_quietly`); the next Start or browse reads plex.tv again and records it. A plex.tv lookup that times out is skipped for that user for `UNREACHABLE_TTL` (8 s), in the fallback only. Nothing is written. Clients accept `sequence: 0` (web `core/shared-decision.js` `integer`, Apple `SharedLibraryModels.swift`, Android `SharedLibraryModels.kt`; fixture group `item_watch`, with and without a time) and number their first beat 1, which creates Cinema's history, which then wins.
- **Metrics.** `plurx_plex_source_watch_marks_total{trigger,mark,outcome}`; `pms_scrobble`/`pms_unscrobble` in `requests_total`.
- **Not captured (T0 a, b).** Scrobble answers and `viewOffset`/`viewCount`/`lastViewedAt` under a shared token are synthetic (`crates/plurx-plex/tests/fixtures/pms/t4d-*-synthetic.json`). Recapture before T6 (plan §13).
