# Plex source connector — operator guide

**Status:** open — built on `effort/plex-source` through T5 · **Updated:** 2026-12-05.

## At a glance

<!-- agent head: read this section first; the body below is reference. Keep it current when the status changes. -->

- **What this is:** How to run the Plex source connector (REQ-PLEX-4): what it
  needs from the network, how linking and importing work, which limits and
  timeouts apply, how to read its metrics, and what each refusal and log
  reason means.
- **Where it stands:** open, with the effort branch `effort/plex-source`
  (T5). The design is in [PLEX-SOURCE-CONNECTOR-PLAN.md](PLEX-SOURCE-CONNECTOR-PLAN.md),
  the routes in [PLEX-SOURCE-CONNECTOR-API.md](PLEX-SOURCE-CONNECTOR-API.md),
  playback in [PLEX-SOURCE-CONNECTOR-PLAYBACK.md](PLEX-SOURCE-CONNECTOR-PLAYBACK.md).
- **Read further only for:**
  - a refusal or log line you are looking at: `## Troubleshooting`
  - a metric: `## Metrics`

## What it does

An administrator links their own Plex account (Settings → Account, a plex.tv
PIN), then imports a Plex Media Server that account reaches from the *Your
Plex servers* card on the same page. The import is an ordinary Shared
Libraries import (`kind: "plex"`): its libraries are assigned to viewers in
Settings → Sharing and browse and play like any other shared library, through
Plex's own transcoder.

This is the only part of plurx that contacts plex.tv. The Plex-compat
façade for Kodi-family clients (REQ-PLEX-3) never does.

## Network

- **Egress to plex.tv** over HTTPS, from every node that may serve a Plex
  import: linking, the server list, an import or refresh, and a viewer's own
  link's server list (cached 60 s) all call it.
- **Egress to each imported server** over HTTPS only. Plex publishes its
  connections as `*.plex.direct` names that encode the address (for a LAN
  server, something like `10-42-0-5.<hash>.plex.direct`); plurx resolves those
  names locally from the encoded address, so no DNS lookup of them is needed.
  Plain HTTP connections are never used; a server that offers none over HTTPS
  shows *no secure connection* and cannot be imported.
- **No inbound port.** Plex never connects to plurx.

## Linking and importing

- Any user may link their own Plex account; no route reads another user's
  link, and no response carries a token. Tokens are sealed at rest and sent
  only in the `X-Plex-Token` header.
- An administrator's import uses that administrator's server token. Only that
  administrator can *Refresh* the import (new token and connections). Another
  administrator who needs to take it over disconnects it under Settings →
  Sharing, imports it again and assigns its libraries again: the import id
  stays the same, viewer assignments do not.
- **Who plays as whom.** On a server the importing account owns, a viewer
  whose own linked Plex account the server is shared with plays under that
  account (Plex's share filters and their Plex history apply); any other
  viewer plays under the administrator's account. A server shared *with* the
  administrator plays for the administrator, and for any other viewer only
  under their own linked Plex account that the server is shared with, which
  also browses it (T4c): they see what Plex shares with them. Other viewers
  see its libraries marked "link your Plex account" and are refused with
  `sharing_plex_viewer_link_required`. A viewer sees only the assigned
  libraries their own share holds (none: no rows for that server), and only
  while the importing account still holds them. Assigning shows the
  importer's library names, also to another administrator. A poster a viewer
  was served can stay in this node's art snapshot for about 5 minutes after
  they unlink or their share narrows (their own view, never the importer's).
  The viewer read budget (20 a second per server) and the section cache are
  per node.
- **Unlinking** removes the link first, then ends this node's sessions under
  that account and every session of the imports it made, waits at most 10 s,
  then signs out of plex.tv. Other nodes' sessions end at their next renewal
  (about 10 s). The account's imports stop playing for everyone
  (`sharing_plex_token_rejected`) until another administrator imports them.
- **Restore.** A restore clears `plex_source_enabled`, so a restored cluster
  serves no Plex import until a link or an import turns it on again.
- **Native apps.** Apple and Android have no Plex screen: linking and import
  management are in the web app, and refusals that need them say so. An app
  version that cannot list a Plex import fails its whole Settings → Sharing
  list; update the apps before the first import (the fix is tracked as M2).

## Trusted proxies and the viewer's address

Plex decides by itself whether a viewer is remote, from the address plurx
forwards. plurx must therefore know the viewer's real address:

- A public address is forwarded to Plex as is.
- A private address plays only when plurx reaches the server on a local
  connection and the viewer is on one of this node's own attached subnets
  (for example a viewer at 10.42.0.20 and a server at 10.42.0.5 on a node
  attached to 10.42.0.0/24). A viewer who later leaves that subnet ends the
  session.
- A request carrying `X-Forwarded-For` or `Forwarded` from a peer that is not
  listed in `PLURX_TRUSTED_PROXIES` is refused
  (`sharing_plex_viewer_address_unverified`; on control, `invalid_control`).
  Behind a reverse proxy, list its address there.

## Budgets and timeouts

| What | Value |
|---|---|
| Transcodes per import | 2, plus a third only as a successor of the same player and account; cluster-wide. Full: `429 sharing_start_capacity` |
| Catalogue reads | 1 in flight per import and 4 per node; full: `429 sharing_metadata_capacity`. Replies cached 30 s. A concurrency budget, not a rate (A-D66818FD) |
| Artwork | its own 4-operation pool |
| One PMS catalogue request | 6 s; a connection probe 2 s; a chosen connection is reused 300 s |
| One playback request | 30 s; first byte of a segment 15 s idle, 3600 s ceiling |
| plex.tv server list for a viewer's link | 5 s per request; answer cached 60 s (8 s when plex.tv was unreachable) |
| Session renewal and Plex timeline | every 10 s; lease 30 s; an idle session ends after 300 s |
| Scrobble and unscrobble (T4d) | 5 s each, the view-count read before the mark included; the watched route's mark waits 0.5 s, then reads Cinema's state and Plex's count; at most 256 pending and 4 sending per node, 15 s per pass |
| Resume from a viewer's own Plex position (T4d) | 2 s in all, one charge to the server's viewer budget; otherwise no position |
| Sweep of abandoned sessions | every 30 s; an unreachable stop settles `expired` after the lease plus 5 minutes |
| Linking | 8 PINs polled at once per server, one new link per user per 10 s, 2 s poll, 30 min life |

## Metrics

All series are node-local and every label is a closed set; none names an
import, a server, a connection, an account or a user. Per-import detail is
in the logs (`import` field) and in the administrator's server list.

| Metric | How to read it |
|---|---|
| `plurx_plex_source_requests_total{endpoint,outcome}` | Every request to plex.tv (`tv_pins`, `tv_user`, `tv_resources`, `tv_signout`) and to a Plex server (`pms_identity`, `pms_sections`, `pms_section_items`, `pms_metadata`, `pms_children`, `pms_art`, `pms_decision`, `pms_master`, `pms_index`, `pms_segment`, `pms_part`, `pms_stop`, `pms_timeline`, `pms_status_sessions`, `pms_transcode_sessions`, `pms_scrobble`, `pms_unscrobble`, `other`), by HTTP outcome: `ok`, `unauthorized` (401: a token rejected), `forbidden` (403), `not_found`, `busy` (429/503: the server pushes back), `status` (any other), `transport` (no answer: connection, TLS or the first-byte deadline), `cancelled` (the caller stopped waiting, e.g. a seek dropped a segment or a viewer left a browse; not a server problem). A rising `pms_*`/`unauthorized` means an import's token died: see `token_rejected` below |
| `plurx_plex_source_sessions{account}` | Plex sessions this node holds, by whose token plays them: `importer`, `admin` (the import's token for a viewer Plex does not know), `viewer` (the viewer's own). **Node-local**: the transcode budget is cluster-wide, so add every node's value before comparing with 2 per import |
| `plurx_plex_source_decisions_total{result}` | Plex's answers to Start decisions: `accepted`, `remote_not_allowed` (no Plex Pass / Remote Watch Pass), `refused` (any other refusal), `error` (no answer) |
| `plurx_plex_source_refusals_total{surface,code}` | Typed refusals answered viewers of Plex imports, by surface (`playback`: the decision and Start; `browse`: a catalogue read refused for the viewer's own Plex account or the viewer budget) and code (closed list; anything else is `other`) |
| `plurx_plex_source_viewer_reads_total{result}` | Catalogue reads (a page, an image, an item, a library list) viewers' own Plex tokens asked to make of a shared Plex server (T4c): `admitted` within the server's 20-a-second budget (after waiting up to 1 s), `throttled` past it (browse answers `429 sharing_metadata_capacity`). Per node: a cluster may send one server N × 20 a second |
| `plurx_plex_source_watch_marks_total{trigger,mark,outcome}` | Scrobbles and unscrobbles sent under a viewer's own Plex account (T4d), never the administrator's: `trigger` `playback` (End of a playback whose last beat was watched) or `watched` (the watched route); `outcome` `ok`, `already` (the account's own Plex view count already said it, so nothing was sent: Plex counted the view itself past its 90 %, the item was already watched there, or an unwatch found only a resume point), `refused` (401/403, a 404 on the item or the mark, or plex.tv refusing the viewer's link), `failed` (anything else: the 5 s deadline, a failed view-count read, a store read, the server or plex.tv unreachable, the 15 s bound of a watched-route pass), `skipped` (more than 256 pending on the node). Not counted: a non-Plex import, the administrator's account, a viewer with no link. A rising `already` under `playback` is Plex counting views itself, not a fault. Cinema's own history and the viewer's answer never depend on it |

## Troubleshooting

Viewer-facing messages are always sentences plurx wrote, never Plex's own
text. Log lines use the `plurx::sharing` target; Plex reasons appear only
there.

| Code or log reason | What happened | What to do |
|---|---|---|
| `sharing_plex_token_rejected` (409); browse answers `sharing_source_unavailable` with `reason: source_credentials_rejected`; log `plex_token_rejected`; the server list shows *sign-in rejected* | Plex rejected the import's token, or the administrator who imported it unlinked | The importing administrator presses *Refresh* under Settings → Account → Your Plex servers (or links again first if they unlinked). Anyone else disconnects it under Settings → Sharing, imports it again and assigns its libraries again. The *sign-in rejected* mark is node-local: another node shows it once it sees the rejection itself |
| `reason: source_unreachable`; log `plex_server_unreachable` | No connection answered, or a different server answered | Check the server is up and reachable over HTTPS from the node; *Refresh* picks up changed connections |
| `reason: source_access_refused`; log `plex_access_refused` | The server refused the read (403) | The server's owner changed what is shared with the importing account |
| `reason: source_protocol`; log `plex_protocol` | An answer plurx does not understand | Usually a Plex upgrade; collect the log line (it names the endpoint, never the token) |
| `sharing_metadata_capacity` (429), `sharing_decision_busy`; log `plex_busy` | The catalogue budget is full, or the server answered 429/503 | Wait; watch `outcome="busy"` |
| `sharing_start_capacity` (429) | The import already plays its two transcodes, or the server's transcoder is busy | Wait for a stream to end |
| `sharing_plex_remote_not_allowed` (422); log `plex_remote_not_allowed` | Plex refuses playback away from its home network | The server owner needs Plex Pass, or the viewer a Remote Watch Pass, or the viewer watches on the server's network |
| `sharing_plex_viewer_link_required` (409) | A server shared with the administrator, and a viewer with no linked Plex account the server is shared with | The viewer links such an account in Settings → Account (web app); the server's owner may need to share it with that account |
| `sharing_plex_viewer_address_unverified` (409) | The viewer's address cannot be confirmed (see *Trusted proxies*) | Configure `PLURX_TRUSTED_PROXIES`, or watch from the server's subnet |
| `sharing_plex_viewer_relink_required` (409) | plex.tv refused the viewer's own link | The viewer links again in Settings → Account (web app) |
| `sharing_plex_viewer_not_permitted` (409) | The viewer's own Plex account cannot play this title (their share hides it) | The server owner changes the share |
| `sharing_plex_viewer_token_rejected` (409) | The server rejected the viewer's freshly fetched token | Try later, or the owner checks the viewer's access |
| `sharing_plex_account_unavailable` (503) | plex.tv could not be asked which servers the viewer's link reaches | Wait; check egress to plex.tv |
| `sharing_plex_subtitle_unsupported` (422) | A native subtitle track was asked for | Choose burned-in subtitles |
| `plex_server_rebuilt` (admin), log `plex_server_rotated` | The server's library database was rebuilt; the import was disabled | Import it again (watch history stays with the old catalogue) |
| Log `plex_forwarded_viewer_classified_lan`, `plex_viewer_left_admitted_subnet`, `plex_forward_owner_mismatch` | Plex classified a forwarded viewer as local, or a LAN viewer left the admitted subnet; the session ended | Check proxies and the viewer's network |
| Log `plex_import_unavailable`, `plex_server_unavailable`, `plex_successor_refused` | A quality or track switch could not start its successor | The client reopens; check the import and server |
