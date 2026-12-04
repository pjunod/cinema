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

Catalogue, artwork and scope reads for a Plex import answer
`protocol_unsupported` until the Plex catalogue lands (T3a). Plex imports are
on only while `plex_source_enabled` is true: linking an account turns it on,
removing the last link turns it off, and a restored backup starts with it off.
