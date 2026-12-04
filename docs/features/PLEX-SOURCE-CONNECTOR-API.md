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
| `last_error` | Why the last check failed, if it did |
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
| Receiver playback start (`…/files/{locator}/hls/sessions`, `…/playback`) | `503 sharing_plex_playback_unavailable` until Plex playback lands (T3b) |

Catalogue, artwork and scope reads for a Plex import go to the Plex server
itself, under the importing admin's linked account: the same item, page and
artwork shapes a Cinema peer returns. Page cursors are opaque and expire with
`410 sharing_cursor_expired` when the section changes underneath them. Plex
imports are on only while `plex_source_enabled` is true: linking an account
turns it on, removing the last link turns it off, and a restored backup starts
with it off.

**Shared servers.** A server shared with the admin (not owned by the admin's
Plex account) is readable only by the user who linked that account, until
viewers' own links land (T4). `PUT /api/v1/sharing/imports/{id}/assignments`
assigning such an import to anyone else is
`409 sharing_plex_viewer_link_required`.

## Admin routes (admin bearer)

| Method | Path | What it does |
|---|---|---|
| GET | `/api/v1/sharing/plex/servers` | The Plex servers the admin's own linked account can reach, and their import if any |
| POST | `/api/v1/sharing/imports/plex` | Import one of those servers: body `{"client_identifier": "…"}` |
| POST | `/api/v1/sharing/imports/{id}/plex/refresh` | Re-read the server's connections and libraries for an active Plex import |

**Listing.** `GET /sharing/plex/servers` answers
`{"servers": [{client_identifier, name, owned, online, connections, import}]}`.
`connections` counts the HTTPS connections Cinema may try (plain HTTP is never
used). `import` is `null` or `{id, state, rebuilt}`; `rebuilt: true` means the
import was disabled because the server's library database was rebuilt.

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
