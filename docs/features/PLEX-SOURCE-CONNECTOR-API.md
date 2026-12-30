# Plex source connector: HTTP API

**Status:** open — T1 account routes and T2 refusals implemented on `effort/plex-source`; admin server and import routes arrive with T3.
**Updated:** 2026-12-04 · **Owner:** Claude (effort `E-F9EFF0DDC0`) · **Plan:** [PLEX-SOURCE-CONNECTOR-PLAN.md](PLEX-SOURCE-CONNECTOR-PLAN.md)

This is the detailed reference for the Plex source connector. Each route also
has a one-line row in [API.md](../API.md) §4, which lists every route.

## Account link (any signed-in user, self only)

| Method | Path | What it does |
|---|---|---|
| GET | `/api/v1/plex/account` | The caller's link and any link in progress |
| POST | `/api/v1/plex/account/link` | Starts a plex.tv PIN link |
| DELETE | `/api/v1/plex/account` | Unlinks and signs this server out of the account |

Every route acts on the caller's own link. No route reads or uses another
user's Plex account, and no response carries a token. All three are in the
`json_long` timeout class, because link and unlink call plex.tv (15 s client
timeout).

The response body is the same for all three:

| Field | Meaning |
|---|---|
| `linked` | A Plex account is linked |
| `username` | The plex.tv username, when linked |
| `linked_at_ms`, `last_checked_at_ms` | When the link was made and last confirmed by plex.tv |
| `last_error` | Why the last check failed, if it did: `"token_rejected"` (plex.tv refused the link; the web card says so and offers *Link again*). Clients show an unknown value as a generic problem, never raw |
| `pending` | A link in progress: `code` to enter at `link_url` (`https://plex.tv/link`), `expires_at_ms`, and `error` once it has stopped |

**Linking.** `POST …/link` asks plex.tv for a four-character PIN and returns
at once. A background task polls plex.tv every 2 s until the PIN is claimed
or expires (at most 30 minutes). On success Cinema reads the account
(`/api/v2/user`), seals the token to the user and the Plex account, and
stores it. A finished link clears `pending`; a failed one keeps `pending`
with `error` until the user starts again.

**Limits.** One link in progress per user; a new `POST` within 10 s of the
last is `409`. At most 8 links are polled at once across the server; the
ninth is `409`. plex.tv unreachable is `503`.

**Unlinking.** `DELETE` stops any link in progress, asks plex.tv to sign this
server out of the account (best effort), and deletes the row only if it is
still the link that was read, so it cannot remove a newer link made at the
same moment.

**Device name.** plex.tv lists the server as one authorized device named
"Cinema", with a client identifier derived one-way from the server's
instance id, so every cluster member presents the same device.

## Plex imports on existing Shared Libraries routes

A Plex import (created by the T3 admin routes) is an ordinary Shared
Libraries import. Each import summary carries `kind`: `"plex"` or `"cinema"`. Routes
that only make sense for a Cinema peer refuse it with a typed answer:

| Route | Answer for a Plex import |
|---|---|
| `GET /api/v1/sharing/imports` | Listed with `endpoints: []` and `pairing_code: null` |
| `PUT /api/v1/sharing/imports/{id}/endpoints`, `POST …/re-pair` | `409 sharing_plex_import`: a Plex import has no Cinema endpoints or pairing |
| Receiver playback start (`…/files/{locator}/hls/sessions`, `…/playback`) | Plays through Plex's transcoder; see [Playback](#playback) |

Catalogue, artwork and scope reads for a Plex import go to the Plex server
itself, under the importing admin's linked account: the same item, page and
artwork shapes a Cinema peer returns. Page cursors are opaque and expire with
`410 sharing_cursor_expired` when the section changes underneath them. Plex
imports are on only while `plex_source_enabled` is true: linking an account
turns it on, removing the last link turns it off, and a restored backup starts
with it off.

The two receiving switches are independent: every receiver route follows the
switch of the import it reads, so a Plex import's catalogue, artwork and
playback need only `plex_source_enabled`, and a Cinema import's only
`sharing_enabled`. Art of an import whose switch is off is `404
sharing_art_not_found`, as Cinema art always was. The lists that span imports,
`GET /api/v1/shared/libraries` and `GET /api/v1/shared/continue-watching`,
include only imports whose switch is on, and answer `503
sharing_body_authority_unavailable` only when both switches are off.

**Shared servers (T4c).** A server shared with the admin (not owned by the
admin's Plex account) may be assigned to anyone. The user who imported it
reads it with the import's token; any other viewer reads it with their own
linked Plex account's server token for that server (from plex.tv
`resources`), so Plex's own sharing decides what they see, and is never shown
the importer's view:

- `GET /api/v1/shared/libraries` lists the viewer's assigned libraries of
  that import intersected with the sections their own token lists (reused
  for 60 s). A viewer with no linked account the server is shared with keeps
  the assigned rows, each with `availability: "account_link_required"`, and
  nothing is read for them. Every other row says `"unverified"`.
  `availability` is an open word: clients decode it as a string and treat an
  unknown value as `"unverified"` (`tests/sharing/protocol-cases.json`
  `assigned_libraries`).
- Every read of that import for such a viewer (libraries, items, children,
  item details, batches, art) answers `409
  sharing_plex_viewer_link_required`; a link plex.tv refuses answers `409
  sharing_plex_viewer_relink_required`, a server token the server rejects
  even freshly fetched `409 sharing_plex_viewer_token_rejected`, and plex.tv
  unreachable `503 sharing_plex_account_unavailable`.
- Catalogue reads with viewers' own tokens share a budget of 20 a second
  per Plex server on each node (one charge per page, image, item, batch or
  library list); a read waits up to 1 s for it, then browse answers `429
  sharing_metadata_capacity` (art `429 sharing_art_source_busy`). A decision
  or Start is never refused by it.
- A parent or item the viewer's share hides answers `404 sharing_not_found`.

## Playback

Before a Start, a client asks `POST …/files/{locator}/decision` (the same
`caps` body and `audio`, `subtitle`, `audio_offset_ms`, `force` query as for
any shared file). For a Plex file it is answered from the catalogue, without
asking Plex's transcoder, in the ordinary decision shape:

- `method: "transcode"`, `delivery: {mode: "transcode", sessions_url, audio}`
  and `play_url` equal to `sessions_url` (`{file_base}/hls/sessions`): the
  only delivery is the Start;
- `container: "mpegts"`, `delivered_dynamic_range: "sdr"`, no Dolby Vision
  preservation or conversion, `markers: []`;
- `delivered_audio`: AAC, encoded, at most 2 channels, 48 kHz and 160 kb/s,
  which is what every Plex Start asks Plex for;
- `ladder`: the heights a Start accepts, at or below the source; no
  `quality_candidates`;
- `source`, `audio` and `subtitles` from the catalogue. Every subtitle is
  `native: false` and is burned in when selected
  (`selection.subtitle_requires_burn_in`); ASS/SSA and `mov_text` are also
  `text: false`.

`force=transcode` is accepted and changes nothing. `force=original`, which
every client sends when the viewer's saved quality is Original, is answered
with the same transcode and a `reasons` entry saying the original is not
offered from Plex yet; its Start carries no height and plays at the source's
height (Plex copies H.264 video). A refusal the Start would certainly answer
is answered here with the same code: `409 sharing_plex_viewer_link_required`,
`409 sharing_plex_viewer_address_unverified`, `400
sharing_invalid_request` for an unknown track, and the playing-account
refusals below (`409 sharing_plex_viewer_relink_required`, `409
sharing_plex_viewer_not_permitted`, `409 sharing_plex_viewer_token_rejected`,
`503 sharing_plex_account_unavailable`). Other failures are the usual
decision failures (`503 sharing_decision_unavailable`, `429
sharing_decision_busy`).

A Shared Start for a Plex import (`POST …/files/{locator}/hls/sessions` or
`…/playback`, the same `CreateSession` body) plays through the Plex server's
own transcoder (playback design §4). The answer is the ordinary Shared Start
envelope:

- `vod: true`, `start_seconds: 0`, `media_origin_ms: 0`: every session plays
  the whole title from zero, and the client seeks to its resume point;
- `encoder: "plex"`, a one-rung `ladder` at the height Plex chose;
- `session_id`, `playlist_url` (`/api/v1/hls/{session}/master.m3u8`) and a
  `control` bootstrap for this server's own session. Plex never sees the
  session id.

The request maps onto Plex's: `height` picks the Cinema ladder rung (its
height, 16:9 width and bitrate), `audio` is a track index, and any selected
subtitle (`subtitle_burn` or `subtitle`) is burned in. `start` is ignored.
Direct play (`"presentation":"direct"`) is not offered yet: until the native
clients' re-decide release, every direct Start answers
`422 sharing_start_unsupported`. Once offered, a direct ask that cannot play
directly answers `422 sharing_plex_direct_unavailable`, and the client decides
again once with `force=transcode`. An exact retry of a Start (the same
`request_id` and body) returns the same answer while the authority still
holds. A fresh Start (a new `request_id`) with the same `playback_id` is the
same player starting again, as after a selection change: it stops that
player's live Plex session first and then starts its own, so it never needs a
second transcode slot. If the old session could not be stopped and the import
already plays two, the answer is `429 sharing_start_capacity`.

The session's media is `/api/v1/hls/{session}/master.m3u8`, `index.m3u8`,
`seg<n>.ts` for the segments the index lists (any other number is 404),
`status` (the Shared status envelope, reporting a finished VOD) and
`control` (`action: none`). A selection change that alters the Plex
transcode (quality, audio track, burned subtitle) from a client that accepts
`prepare_replacement` and `shared_prepare_replacement` and declares
`dual_player_preparation` stages a make-before-break successor on Cinema's
wire: `delivery.preparation` is `staging`, then `offered` with a `prepare`
action (the same `action_id` on every repeat), or `none` when the import's
budget (a successor may be the third Plex transcode, never the fourth), Plex
or the Start refuses. The client's `committed` acknowledgement ends this
session as `superseded`; `aborted` or `failed` withdraws the successor, which
is also withdrawn after 60 s unacknowledged, when this session ends, or when
a newer ask replaces it. Any other client gets `preparation: "none"` and
starts afresh. `DELETE
/api/v1/hls/{session}` answers 204; `demand: "end"` answers 200 with
`lease.state: "ended"`, and every later request answers 410 (control) or 404.
A session that no request has reached for 300 s, with no segment still
downloading, ends on its own; the control answer's `lease.expires_at_unix_ms`
is that deadline, and any media, status or control request moves it.

Every request re-proves the viewer's authority through the session's last
renewal (every 10 s): an unlinked account, a deleted user, an unassigned
library, a disabled import or `plex_source_enabled` turned off ends the
session. A session is owned by the node that started it, and any node
answers its media, status, control and DELETE: another node forwards the
request to the owner over the authenticated cluster link, carrying the
viewer's address as it saw it, and the owner answers exactly as if the
request had arrived directly. If the owner cannot be reached, the answer is
`503` with `Retry-After` (control: `503 control_unavailable`); a session
whose owner stopped renewing it answers as ended. Plex is told to stop every
ended session; a node that stopped answering for its sessions is cleaned up
by any other node within a minute.

The viewer's address is decided at Start. A public address is passed on to
Plex, which decides by itself whether the viewer is remote. A private address
plays only when this server reaches Plex on its local network and the viewer
is on the same subnet as the Plex server; a later request from outside that
subnet ends the session. A request that carries forwarding headers from a
peer that is not a configured trusted proxy is refused: at Start and on the
session's media and status (`409 sharing_plex_viewer_address_unverified`),
and on control (`400 invalid_control`).

| Code | Status | Meaning |
|---|---|---|
| `sharing_plex_viewer_link_required` | 409 | The server is shared with the importing account, and the viewer has no linked Plex account the server is shared with (none, or plex.tv does not list the server for it). Answered by browse, the decision and the Start (T4c). The sentence asks the viewer to link such an account under Settings → Account in the Cinema web app |
| `sharing_plex_viewer_relink_required` | 409 | plex.tv refused the viewer's own linked account; the viewer links it again (the settings card shows `last_error: "token_rejected"`). Never played under the administrator's account instead |
| `sharing_plex_viewer_not_permitted` | 409 | The viewer's own Plex account cannot play this title from this server: their share does not show it or the server refused it access (403), or plex.tv stopped listing the server during the Start. Final; never played under the administrator's account |
| `sharing_plex_viewer_token_rejected` | 409 | The server rejected the viewer's own token, freshly fetched from plex.tv, which still lists the server. Final |
| `sharing_plex_token_rejected` | 409 | The import's own token cannot play: the server rejected it (on the decision's or the Start's catalogue read as well as Plex's decision), or the account that imported the server unlinked (nobody starts under the import's token then, not even as the administrator). The importing administrator refreshes the Plex import; any other administrator disconnects it under Settings → Sharing, imports it again and assigns its libraries again. The `message` is chosen for the viewer: an administrator is told that, anyone else whom to ask (A-29363311) |
| `sharing_plex_account_unavailable` | 503 | plex.tv could not be asked which servers the viewer's linked account reaches. A linked viewer of an owned server cannot start while plex.tv is down |
| `sharing_plex_viewer_address_unverified` | 409 | The viewer's address cannot be confirmed (loopback, an unconfigured proxy, or a private address Plex could not tell apart from its own network) |
| `sharing_plex_remote_not_allowed` | 422 | Plex refused remote playback: neither the server owner has Plex Pass nor the viewer a Remote Watch Pass. Final; not 403, which would retire the viewer's authorization |
| `sharing_plex_subtitle_unsupported` | 422 | A native subtitle track was asked for; this server can only burn Plex subtitles in |
| `sharing_start_unsupported` | 422 | Plex refused the decision, or the request asked for something Plex playback does not offer |
| `sharing_start_conflict` | 409 | The same `request_id` is starting, or was used for another request |
| `sharing_start_capacity` | 429 | The import already plays its two transcodes, or the Plex server is busy |
| `sharing_start_unavailable` | 503 | The Plex server, the import or the viewer's authority is unavailable; the file changed |
| `sharing_start_receiver_refused` | 503 | This server refused before it asked Plex: the import is absent or inactive, the Plex switch is off (`reason` `plex_source_disabled`), or its locator key or grant is missing. Carries `step` `admission` and a `reason` |

**Playing account (T4b).** On an owned server, the account that imported it
plays under the import's token. Any other viewer whose own linked Plex
account lists the server plays under that account's own server token, so
Plex's own sharing filters decide what they may play and their own Plex
history moves; a viewer Plex does not know (no link, or a link that does not
list the server) plays under the administrator's account. A shared server
plays for the account that imported it under the import's token, and for any
other viewer only under their own listed account (T4c); without one it
answers `409 sharing_plex_viewer_link_required`. The item is read with the
playing token first, so an item the viewer's share hides is `409
sharing_plex_viewer_not_permitted`. The choice is made once per
Start (and per decision); a quality, audio or subtitle switch keeps it, and
an exact Start retry replays without asking plex.tv. None of these refusals
is ever 401 or 403. A session whose account loses access mid-playback ends;
its later requests answer as an ended session, and the reopened Start
answers the typed code. Unlinking ends the viewer's sessions under their own
account (and every session of the imports they made) before this server
signs out of the account; their sessions under the administrator's account
play on.

**Watched state and resume (T4d).** Progress beats and
`POST …/items/{item}/watched` answer exactly as for a Cinema import, from
Cinema's own history. When the viewer plays or marks a title under their own
Plex account, Plex is told too, but only what it does not already say: each
mark first reads that account's own Plex view count. A playback whose last
beat was watched scrobbles at most once, at the last End the viewer drives,
only while Cinema still says watched and only if Plex has not counted the
view itself since the Start (past its own 90 %), so a view is never counted
twice. The watched route scrobbles only a count of 0 and unscrobbles only a
count of 1 or more, in the background; unwatching clears that account's
Plex view count and resume point, and sends nothing while Plex holds only a
resume point. Under the administrator's account nothing is sent
([WATCHED-STATE](PLEX-SOURCE-CONNECTOR-WATCHED-STATE.md)). `GET
…/items/{item}` of a movie or episode with no Cinema history may carry the
viewer's own Plex resume point as `watch`: `watched: false`, `sequence: 0`,
`updated_at_ms` from Plex's `lastViewedAt`. It is read best effort (2 s) and
never refuses the detail; the client's first beat (sequence 1) then starts
Cinema's history. Continue Watching and watched badges stay Cinema's alone.

Wire codes on this surface carry the `sharing_plex_` prefix; the unprefixed
`plex_*` codes below are the admin routes' and log reasons.

**Neutral reasons on generic codes (T5, A-30C5F960).** A Plex failure that is
not a typed refusal keeps the generic code and carries a `reason` from a
closed, source-neutral set, with a sentence this server chose for it:

| `reason` | On | From Plex | Sentence (meaning) |
|---|---|---|---|
| `source_unreachable` | `503 sharing_source_unavailable` (browse), `503 sharing_decision_unavailable` | transport failure or a different server answered (`plex_server_unreachable` in the log) | The server isn't reachable right now; try again later |
| `source_credentials_rejected` | `503 sharing_source_unavailable` (browse only) | PMS 401 on the import's token (`plex_token_rejected`). The decision and Start answer `409 sharing_plex_token_rejected` instead | The server no longer accepts this server's sign-in; an administrator reconnects it |
| `source_access_refused` | both | PMS 403 (`plex_access_refused`) | The server refused access; its owner may have changed what is shared |
| `source_protocol` | both | an answer of unexpected shape (`plex_protocol`) | The server answered in a way this server does not understand |

A 429 or 503 from Plex stays `sharing_metadata_capacity` /
`sharing_decision_busy`; any other status stays a bare
`sharing_source_unavailable` / `sharing_decision_unavailable`. Every `message`
on these routes is a sentence this server wrote; no Plex text (error bodies,
`generalDecisionText`) is ever copied into it. Native apps show the
`message` as sent; the web client keys its own copy on `code` and `reason`.

*As built against plan §10 (T5):* the plan's `plex_*` reasons are log and
admin-route reasons; the viewer wire keeps the generic codes above, and a dead
import token is `409 sharing_plex_token_rejected` with a sentence chosen for
the viewer (A-29363311). `sharing_plex_viewer_link_required` asks the viewer
to link a Plex account the server is shared with (T4c; until then it said
only the importing account plays, A-9890ACD9). Linking is web-only, so the
sentences natives show name the Cinema web app (A-1B232D3E).
`plex_library_unshared` is not a wire code: a section a viewer's own share
lacks is left out of their library list (T4c), and the admin assignment
editor already shows a vanished section as outside the Source's scope.

## Admin routes (admin bearer)

| Method | Path | What it does |
|---|---|---|
| GET | `/api/v1/sharing/plex/servers` | The Plex servers the admin's own linked account can reach, and their import if any |
| POST | `/api/v1/sharing/imports/plex` | Import one of those servers: body `{"client_identifier": "…"}` |
| POST | `/api/v1/sharing/imports/{id}/plex/refresh` | Re-read the server's connections and libraries for an active Plex import |

**Listing.** `GET /sharing/plex/servers` answers
`{"servers": [{client_identifier, name, owned, online, connections, import}]}`.
`connections` counts the HTTPS connections Cinema may try (plain HTTP is never
used). `import` is `null` or `{id, state, rebuilt, token_rejected, importer}`;
`rebuilt: true` means the import was disabled because the server's library
database was rebuilt. `token_rejected: true` (active imports only) means the
import's own token no longer plays: a server rejected it on this node since
its last refresh (node-local; a refresh clears it, as does an accepted read),
or the account that imported it unlinked. `importer` says whether the
calling administrator imported it: only they can refresh it.

**Importing.** The server must be one the admin's account reaches and must
answer on one of its listed HTTPS connections as itself (its `/identity`
matches the client identifier). The import's id is derived from the client
identifier, so importing the same server again revives its disabled row
rather than making a second one; a revived import starts with no viewer
assignments. The answer is the import summary, as in
`GET /sharing/imports`. Only the admin whose Plex account was used may
refresh the import.

**Rebuilt servers.** Every read checks each library's identity. If the
server's database was rebuilt (a library's UUID changed), the import is
disabled, watch history stays attached to the old catalogue, and refresh is
`409 plex_server_rebuilt`; importing again starts a fresh catalogue.

| Code | Status | Meaning |
|---|---|---|
| `plex_account_not_linked` | 409 | The admin has no linked Plex account |
| `plex_token_rejected` | 409 | plex.tv or the server refused the linked account; link again |
| `plex_server_not_found` | 404 | The account does not reach that server |
| `plex_no_usable_connection` | 409 | None of the server's HTTPS connections answered as that server |
| `sharing_already_imported` | 409 | The server is already imported and active |
| `plex_refresh_not_importer` | 409 | Only the admin who imported it may refresh |
| `plex_server_rebuilt` | 409 | The server's database was rebuilt; import it again |
| `sharing_import_inactive` | 409 | The import is not active |
| `sharing_capacity` | 429 | At most 32 imports may be active |
| `plex_server_unreachable` | 503 | plex.tv or the server did not answer; retry |
| `plex_cluster_unsupported` | 503 | A cluster member is too old for Plex imports; retry after upgrade |
| `sharing_unavailable` | 503 | The store is unavailable; retry |
