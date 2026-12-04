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
| T3b-3 | Direct play (range proxy), sidecar text subtitles, make-before-break successors |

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
- **Playback identity.** The route's playback id is `hash(user, playback_id, request_id)`, like Cinema's `receiver_playback_id`: unique per Start, so a fresh Start from a player never meets the live session's playback pointer, and identical on an exact retry, which claims under it again and replays the published answer. The row's `player_key` (v156) is `hash(user, playback_id)`: it names the viewer's player for supersession (§4).
- **Budget.** At most 2 unsettled transcodes per import, counted in the activation transaction across the cluster. An `ending` row still counts until it settles.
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
- **Playing account (D1, D3).**
  - An owned server plays under the viewer's own link when it is the linking account, otherwise under the admin's link.
  - A shared server plays only for the linking account (`409 sharing_plex_viewer_link_required`) until T4.
  - The sealed token is re-resolved on every renewal. Unlink, user delete, assignment removal and import disable end the import's sessions.
- **Pre-session decision.** `{file_base}/decision` for a Plex file is answered by `plex_source::decision`, never by a transcoder:
  - The same local checks as a Cinema file read (active import, generations, assignment, `ensure_current`), under the catalogue request budget, then one metadata read of the item. The part and revision are checked as the Start checks them.
  - Refusals certain from local facts answer with the Start's own code: `409 sharing_plex_viewer_link_required` (a shared server, a viewer without a link), `409 sharing_plex_viewer_address_unverified`, `400 sharing_invalid_request` for a track the Start could not map. `force=transcode` is accepted and changes nothing. `force=original` (sent whenever the viewer's saved quality is Original) is answered with the same transcode and a reason saying the original is not offered from Plex yet: direct play from Plex is T3b-3. Its Start carries no height, so it plays at the source's height and Plex copies H.264 video.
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
  - Progress comes from segments served, not `/transcode/sessions`.
- **Control.**
  - `ControlResponseV1` answers `action: none`.
  - Selection changes answer `action: none` with `delivery.preparation: "none"`, the declined-successor answer, so every client makes a fresh Start.
  - Seek needs nothing (F2).
  - End: DELETE → 204; `demand: end` → 200 with `lease.state = "ended"`; later requests → 410.
  - Every control and resource request re-proves the authority (§3).
  - The control lease (`lease.expires_at_unix_ms`) is the idle deadline below.
- **Idle end.** Each session keeps an activity clock, touched by every media, status and control request it serves (direct or forwarded) and held while a segment body is open. When no body is open and no request has arrived for more than `VOD_LEASE_TIMEOUT_MS` (300 s), the actor's next tick ends the session `expired` through the normal End (`stop`, stopped timeline, settle). This mirrors Cinema's sliding VOD idle TTL (`vodserve::SESSION_IDLE_TTL`, 300 s, strictly greater than, touched by served media and accepted control, with the control lease answered as the idle deadline), which is what ends an abandoned Cinema receiver's Source session. The route records no `expired` terminal reason, so an idle end retires the route as `deleted` (the client's release) and logs `expired`.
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
