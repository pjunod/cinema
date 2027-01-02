# API — every endpoint plurxd serves, and what authorizes it

## At a glance

<!-- agent head: read this section first; the body below is reference. Keep it current when the status changes. -->

- **What this is:** Every endpoint plurxd serves and which credential authorizes it; the specification is this file (no OpenAPI document exists), written from the routers and handlers on 2026-10-26.
- **Where it stands:**
  - Live reference; maintained with behavior changes. The intro states the merged route inventory as of 2026-12-18.
- **Read further only for:**
  - the five surfaces and credentials: `## 1. Surfaces — five things on one port`; `## 2. Authentication — two bearer kinds and five capabilities`
  - error envelopes: `## 3. Errors — three envelopes, and the gates that answer first`
  - playback decision, HLS and control protocol: `## 7. Playback — the decision`; `## 9. Playback — HLS sessions`; `## 10. Playback — the control protocol`
  - libraries, subtitles and offline: `## 6. Libraries, scanning and browsing`; `## 11. Subtitles and overlays`; `## 12. Offline packages`
  - Live TV, cluster admin and sharing: `## 17. Live TV`; `## 19. Cluster administration`; `## 24. Sharing administration — local owners manage private peer authority`
  - what has no spec or is not implemented: `## 23. What has no spec, what is not implemented, and what older docs say`

Companion to [ARCHITECTURE.md](ARCHITECTURE.md) (why there are two façades)
and [PLAYBACK.md](PLAYBACK.md) (how a file becomes a stream) — this is *what
you can call, which credential it takes, and what comes back*. Read
[SECURITY.md](SECURITY.md) for the trust model the credentials below
implement, and [INTEGRATION.md](INTEGRATION.md) for the Curator seam in
particular.

**There is no OpenAPI document.** The native API was designed to have one and
does not: `crates/plurxd-http/src/http/mod.rs` still says a description "will be
generated from these routes as they stabilize", and nothing generates it yet.
This file is the specification in the meantime, written by reading the routers
and the handlers on 2026-09-07. Where a plan document and the code disagreed,
the code won and the disagreement is recorded in §23.

As of 2026-12-30, Cinema has 538 routes declared by the ordinary listener's
assembled router. The ordinary HTTP listener (`:32400` by default) and optional
HTTPS listener (`:32443`, off by default) serve the identical five surfaces
below. HTTPS requires restart and explicit client trust.
Sharing uses a separate private TLS listener with its own peer credentials
(§24). Every path here is absolute; the native
API is the only one under a version prefix, and §7-§18 state that prefix once
per section rather than repeating it in every row.

plurx has 538 routes across the registered routers.

A test keeps that number and this inventory honest:
`tests/operations/test_api_doc_routes.py` parses the router and fails the
build when a route registered there has no entry here, when a path named here
is not a route and is not listed in §23 as deliberately absent, or when the
count above stops matching.

---

## 1. Surfaces — five things on one port

When native HTTPS is active, public HTTP app/API requests return `307` with
`Cache-Control: no-store` to the same hostname and reachable HTTPS port;
path, query, method and body are preserved. HTTPS itself is not redirected.
Health, discovery, cluster RPC and compatibility exceptions are described in
[operations](OPERATIONS.md#optional-https-and-persistent-identity).

```
                         ┌────────────────────────────┐
   browsers, native      │        plurxd :32400       │
   clients, Curator ─────▶│                            │
                         │  /api/v1/…      native API │  §4–§18
   Kodi-family Plex ────▶│  /library/…     Plex Tier 1│  §20
   clients (X-Plex-Token)│  /identity, /:/timeline    │
                         │                            │
   the web app ─────────▶│  /, /assets/…, /icons/…    │  §22
   load balancer ───────▶│  /healthz /readyz /metrics │  §22
                         │                            │
   OTHER PLURXD NODES ──▶│  /_internal/… /internal/…  │  §21 — private
   (Ed25519 cluster auth)│                            │     control plane
                         └────────────────────────────┘
```

Five surfaces, five different rules:

- **Native `/api/v1`** — JSON, bearer or scoped-key credentials, WebSocket-free
  (clients poll). This is what the web app and the Apple and Android clients
  speak.
- **Jellyfin-compat `/jellyfin`** — default-off connection/catalog/direct-play facade
  for the pinned Infuse and Android TV clients, using shared native authentication
  and permanent item identities. Implementation and qualification remain open (§25).
- **Plex-compat** — XML at Plex's own absolute paths, `X-Plex-Token` carrying
  a Cinema token. Tier 1: the endpoint set the Kodi-family clients actually
  use. The façade never contacts plex.tv (REQ-PLEX-3); only the Plex source
  connector does, server-side (REQ-PLEX-4).
- **Web app and health** — unauthenticated static assets, plus the three
  endpoints a load balancer and a Prometheus scraper need.
- **Internal RPCs** — node-to-node only, signed with per-node Ed25519 cluster
  authority. Not public API, no compatibility promise, and account
  credentials are never accepted on it. §21 says this again, louder.

---

## 2. Authentication — two bearer kinds and five capabilities

### 2.1 One carrier chain, two credential kinds

Every bearer credential travels through one function, `token_from_parts`
(`crates/plurxd-http/src/http/extract.rs`), which checks three carriers in this
fixed order and takes the first hit:

1. `Authorization: Bearer <secret>` — the `Bearer ` prefix is stripped and the
   remainder trimmed.
2. `X-Api-Key: <secret>` — trimmed; an empty value is skipped as if absent.
   This is the header every \*arr application already sends, and refusing that
   convention would turn a valid key into a 401 that reads as "your key is
   wrong".
3. `?token=<secret>` in the query string, percent-decoded. `<img>`, `<video>`
   and `<track>` elements cannot set headers, so image and stream URLs carry
   the token inline.

There is no cookie path. Which *kind* of credential arrived is decided by a
prefix, not by the carrier:

| Kind | Shape | Minted by | Stored as |
|---|---|---|---|
| Login token | 64 hex chars (32 random bytes) | `POST /api/v1/auth/login`, `POST /api/v1/setup` | SHA-256 of the secret, in `tokens` |
| API key | `plx_` + 32 hex chars (16 random bytes) | `POST /api/v1/keys` | SHA-256 of the secret, in `api_keys` |
| Playback handoff token | 64 hex chars, like a login token | `POST /api/v1/playback-handoffs/redeem` (§13.2) | SHA-256 in `playback_handoffs_tokens` — never in `tokens` |
| Personal access token | `plt_` + 64 hex chars (32 random bytes) | `POST /api/v1/me/access-tokens` (§4.6), Settings → Integrations → Access tokens | SHA-256 in `access_tokens_personal` — never in `tokens` |

The `plx_` prefix says which table to look in *before* any lookup, so a key
and a token are never tried against each other's store and "not found" keeps
meaning something. Only the hash is ever persisted; the secret is returned
exactly once, at creation.

### 2.2 The four extractors

| Extractor | Accepts | Rejects with |
|---|---|---|
| `AuthUser` | any carrier resolving to a user row | 401 `authentication required`, or 401 `session_expired` for a login token idle past the window (§2.5) |
| `AdminUser` | `AuthUser` plus `user.is_admin` | 401, or 403 `admin privileges required` |
| `ScopedKey::require(scope)` | a `plx_` key, not disabled, carrying that exact scope | 401 for the wrong credential *kind*, 403 for a real key missing the scope |
| `CacheOnlyAdminUser` | a digest with a live admin proof in this process's cache | 401 only |

Admin-ness is re-read from the store on **every** request, so demoting a user
takes effect on their next request without revoking their token.

**Token audiences.** A login-token-shaped bearer authenticates for exactly one
audience (`TokenAudience` in `crates/plurx-core/src/store/mod.rs`):

| Audience | Row | Accepted by |
|---|---|---|
| `Native` | a `tokens` row with no Jellyfin marker | `AuthUser` and every extractor built on it |
| `JellyfinCompatibility` | a `tokens` row with a `jellyfin_login_tokens` marker | the Jellyfin façade only (§22) |
| `Native` (personal access token) | an `access_tokens_personal` row, before its `expires_at`, whose stored password digest still matches the account | `AuthUser` and every extractor built on it, exactly as a sign-in of the same account |
| `PlaybackHandoff` | a `playback_handoffs_tokens` row (not in `tokens`), unexpired, whose minting token still exists | `PlaybackPrincipal` (the decision, HLS create, direct play, text subtitle, item progress and client-log routes, for one file) and `HandoffToken` (self-revocation, restricted context and explicit next-episode advancement) — §13.2 |

`AuthUser` asks for the native audience, so a Jellyfin login or a playback
handoff token is an unknown bearer there: 401, exactly as for a token that was
never minted. A handoff token is kept out of `tokens` on purpose: every native
lookup reads only that table, so even a binary older than the handoff tables,
still serving during a rolling upgrade, finds nothing and answers 401. A
personal access token is kept out of `tokens` for the same reason: an older
node refuses it rather than treating it as a sign-in it cannot end. It is never
a cached proof of any kind: `CacheOnlyAdminUser` accepts one only through its
Store fallback, asked afresh on every request, so an ended or revoked token is
refused by the recovery reads at once. It is accepted only in the
`Authorization` and `X-Api-Key` headers — never as `?token=` (a URL ends up in
histories and logs) and never by the Plex mirror.

`ScopedKey` returns 401 rather than 403 for a login token because the
credential is the wrong *kind*, and 403 would suggest the right token could
work. The rule runs both ways, and both directions are load-bearing: a login
token must not open a key route, because "monarr can trigger scans" would then
be satisfiable with an admin token that can also read the TMDB and Trakt
secrets out of `GET /api/v1/settings`; and a key must not open a user route,
because a key has no user to attribute a watch state or a playback session to.

`CacheOnlyAdminUser` exists for exactly two recovery reads —
`GET /api/v1/cluster/status` and `GET /api/v1/cluster/support-bundle` — so
they still answer when the store cannot be reached. It never reads the store
and never falls back to it. A proof lives 5 minutes, capacity is 64 entries,
cache-only reads never renew it, and the whole cache fails closed while any
credential revocation is in flight. On a replicated backend it starts closed
and opens only once a committed roster proves every running member implements
peer revocation.

### 2.3 Scopes

`plurx_core::domain::scopes` is the complete, closed list — three entries:

```rust
pub const SCAN_TRIGGER:  &str = "scan:trigger";
pub const STATUS_READ:   &str = "status:read";
pub const PLAYBACK_READ: &str = "playback:read";
```

Matching is exact string equality: no prefixes, no wildcards, and `disabled`
beats every scope. Three routes accept a key, and nothing else in the codebase
calls `ScopedKey::require`:

| Route | Scope |
|---|---|
| `POST /api/v1/scan` | `scan:trigger` |
| `GET /api/v1/scan/requests/{id}` | `status:read`, or `scan:trigger` for a request that key created |
| `GET /api/v1/playback/devices` | `playback:read` (every account's devices); a signed-in user sees their own |

`POST /api/v1/keys` rejects an unknown scope at creation rather than storing
it, because a typo'd scope would otherwise produce a key that looks correct in
the settings UI, authorizes nothing, and surfaces as a 403 inside another
application hours later. Every scope is a promise about what a stolen key can
do, which is why there are three of them and not twenty.

A key's `last_used_at` is refreshed at most once every 60 seconds, so a busy
integration does not append a Raft log entry per request. It never affects
authorization.

### 2.4 Capabilities — credentials that are not bearers

Five kinds of opaque identifier appear *in a path* and are themselves the
authorization. No auth extractor runs on those routes, and an `Authorization`
header there is ignored:

| Capability | Routes | Owned by |
|---|---|---|
| HLS session id (UUID v4) | `/api/v1/hls/{session}/…` | §9 |
| Offline media token (256-bit) | `/api/v1/offline/media/{token}/…` | §12 |
| Live-TV capability (`ltv1.…`) | `/api/v1/live-tv/sessions/{capability}/…` | §17 |
| Publication session | `/api/v1/publication/{session}/…` | §13 |
| Join-token digest | `/api/v1/cluster/join/…` | §19 |

The reason is always the same: the fetcher cannot set headers. Safari's native
HLS and an Apple TV during AirPlay fetch playlist URLs themselves; AVFoundation
and Media3 fetch child HLS resources autonomously; a closing browser tab sends
`DELETE` with `fetch(…, {keepalive: true})`, which cannot set headers either.
The ids are 122-bit random values minted for an authenticated user and reaped
on idle.

`GET /api/v1/cluster/artwork/{filename}` is a sixth non-bearer credential of a
different shape — a filename-bound cluster HMAC (§19.6).

Capability values never reach the access log: `safe_trace_target` replaces the
segment after `hls`, `publication`, `offline/media` and `live-tv/sessions`
with `[REDACTED]` and drops the query string entirely, so `?token=` and Plex
tokens do not survive into a span either.

### 2.5 Revocation and expiry

**Idle expiry is a server-wide option, on by default.** "Sign-ins expire"
(Settings → Users; `auth_token_expiry`, default `true`) signs a device out
once its login token has gone unused for `auth_token_idle_days` (default
**90**, 1–3650). It is a sliding window measured from the token's
`last_seen_at` — the activity timestamp authentication already refreshes at
most once a minute — so a device in regular use is never signed out and the
option adds no write of its own. No token's window starts before
`auth_token_expiry_since`: the moment expiry first took effect (the first start
of a build with the option) or was last switched back on, so neither an
upgrade nor turning the option on signs anyone out on the spot. The policy is
read in the same snapshot as the token on every authentication, so every node
judges by the committed policy.

An expired token is answered with a typed 401 that clients match to land on
their sign-in screen with the reason:

```json
{ "code": "session_expired", "idle_days": 90,
  "message": "Signed out after 90 days of inactivity. Sign in again to continue." }
```

Its row is not deleted and its activity is not refreshed (that would revive
it); it stays in the devices list marked `expired` until revoked. Turning the
option off makes every login token valid again until revoked — today's
non-expiring behaviour. API keys (`plx_`) and personal access tokens (`plt_`)
never expire this way: each has its own absolute end date instead (§4.5,
§4.6), checked on every request, and a key or token past it answers the same
401 as an unknown one.

Otherwise a token stops working only when its row is deleted:

| Trigger | What is deleted |
|---|---|
| `POST /api/v1/auth/logout` | that one token digest |
| `PUT /api/v1/users/{id}` with a `password` | every token of that user |
| `DELETE /api/v1/users/{id}` | every token of that user, by cascade |
| `DELETE /api/v1/keys/{id}` | that API key |
| `POST /api/v1/keys/{id}/replace` | that key's old secret (the key keeps its id, name and scopes) |
| `DELETE /api/v1/me/access-tokens/{fingerprint}`, `DELETE /api/v1/users/{id}/access-tokens/{fingerprint}` | that personal access token |
| `POST /api/v1/me/access-tokens/{fingerprint}/replace` | that token's old secret |
| `DELETE /api/v1/playback-handoffs/self` | that playback handoff token |

A playback handoff token also stops working, with no delete, six hours after
redemption or as soon as the token that minted it is deleted by any row above
(§13.2). It leaves the devices list at that moment and is pruned within the
hour. A personal access token also stops working, with no delete, at its
`expires_at` and as soon as its account's password changes: the row stores a
digest of the password hash it was minted under, so a reset on any node ends
it even if that node predates the token table. Deleting the account deletes
its tokens by cascade.

Demotion (`is_admin: false`) deletes no tokens and does not need to, because
`AdminUser` re-reads the flag per request. Every revoking handler wraps its
store mutation in a cluster-wide cache revocation: a `Begin` phase fans out to
every committed peer, the SQL itself is made conditional on the revocation
lease still existing, and an `End` phase re-reads the roster so a member added
mid-operation is still invalidated. A lost lease is a 503 telling you to
retry; a fanout that cannot complete is
503 `admin_revocation_propagation_failed`.

Login is constant-time against unknown users: an absent username is verified
against a real Argon2id dummy hash, so unknown-user and wrong-password cost
the same and answer identically.

---

## 3. Errors — three envelopes, and the gates that answer first

### 3.1 The envelopes

**Legacy** — the common one, used by every `ApiError` variant below:

```json
{ "error": "human-readable message" }
```

| Variant | Status | Message |
|---|---|---|
| `BadRequest(msg)` | 400 | `msg` |
| `Unauthorized` | 401 | `authentication required` |
| `Forbidden` | 403 | `admin privileges required` |
| `NotFound(what)` | 404 | `{what} not found` |
| `Conflict(msg)` | 409 | `msg` |
| `UnsupportedMedia(msg)` | 415 | `msg` |
| `ServiceUnavailable(msg)` | 503 | `msg` |
| `Internal(msg)` | 500 | `internal server error` — `msg` is logged, never returned |

`StoreError` and `serde_json::Error` both map to `Internal`, so any storage or
serialization failure is a 500 with no detail.

**Unprocessable** — 422, body is a supplied JSON value verbatim with no
wrapper. It exists for one case, "path is not under any library root", which
lists the roots so a path-mapping mistake between two applications diagnoses
itself (§6.3).

**Typed** — the status is chosen by the call site:

```json
{ "code": "machine_readable_code", "message": "human-readable" }
```

A typed error may carry a flat detail map alongside; `code` and `message` are
inserted last so a detail field can never shadow the two keys clients dispatch
on.

There is **no central enum of typed codes** — each call site passes a
`&'static str`, and three more live as pre-serialized constants in middleware.
Roughly 75 distinct literals exist. The codes that matter are documented in
the section that emits them; the five below are emitted by middleware and are
therefore reachable on *any* route.

### 3.2 The gates that answer before any handler

Two middleware layers wrap the whole router, so they answer before routing,
before any auth extractor, and before every handler. They are the reason a
perfectly valid request can 503 on one node and succeed on its neighbour.

| Code | Status | Retry-After | Condition |
|---|---|---|---|
| `node_maintenance` | 503 | 1 | the node is in maintenance and the route is not on the maintenance allowlist |
| `learner_route_ineligible` | 503 | — | this node is a non-voting learner and the route is not on the learner matrix |
| `node_removal_fenced` | 503 | 1 | the node is draining or removed — or the serving role could not be read at all |
| `restart_drain_active` | 503 | 5 | the node is preparing for restart and refuses new *mutable media* work |
| `serving_fenced` | 503 | 1 | the node has lost quorum serving authority |

`learner_route_ineligible` carries no `Retry-After` on purpose: the refusal is
a role, not a transient.

**Before the router exists.** The listener is bound before the store is
selected, so a joining learner can answer clock observation. Until startup
hands the socket to the application, every other route answers `503
server_starting` with `Retry-After: 2` and `Cache-Control: no-store`. This
window is seconds on a standalone server and can last as long as a snapshot
transfer on a cluster node. A request whose `Accept` names `text/html` gets a
small page that says the server is starting and reloads itself, so a browser
tab opened during startup lands in the app without a manual refresh.
`/readyz` keeps its plain-text contract and answers `503 starting` (§22.1).
`/healthz` is part of the window too and answers 503 until startup completes,
so a liveness probe must allow for it: the container image's `HEALTHCHECK`
start period does. Several lab scripts read `/healthz` 200 as "the app is up",
which is why it is not answered early.

**The maintenance allowlist** keeps enough surface alive to administer the
node and to drain capabilities already issued: `/healthz`, `/readyz`,
`/metrics`, `/`, the web assets, `GET`/`POST` of `/api/v1/auth/login` and
`/logout`, `GET /api/v1/me`, `/api/v1/activity`, `/api/v1/activity/detail`,
`/api/v1/system/logs`, the read-only cluster routes, the maintenance routes
themselves, and existing-media reads, control and close (HLS, publication,
offline media, live-TV sessions and the live-TV keepalive). Catalogue browsing
is deliberately *not* on it — browsing is what leads a client to pick this
ingress for a new stream.

**Fenced** is narrower still: only `/healthz` and `/metrics`. `/readyz` is not
exempt, so a removed node reports itself unready through this envelope rather
than through a readiness string.

`restart_drain_active` applies only to routes that *start* mutable media work
(HLS, offline, publication and live-TV creation, and the direct and remux
reads); `serving_fenced` applies to the `/files/`, `/hls/`, `/images/`,
`/publication/`, `/subs/`, `/offline/` and Plex `/library/parts|metadata/`
families. No `/api/v1/cluster/*` path matches either.

---

## 4. Server, accounts and sessions

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/server` | public | Identity, version, and whether first-run setup is required |
| GET | `/api/v1/server/discovery` | public | Store-free `{ "advertise": bool }`: standalone/voter true, learner/absent false; available through learner, maintenance and fenced admission, with `Cache-Control: no-store` |
| GET | `/api/v1/server/node` | bearer | The answering node's `hostname`, the `display_name` clients show for this server, and `cluster_member` |
| POST | `/api/v1/setup` | public, only while zero users exist | Creates the first admin and returns a token |
| POST | `/api/v1/auth/login` | public | Verifies credentials, mints a token |
| POST | `/api/v1/auth/logout` | bearer | Deletes this token's digest, cluster-wide |
| POST | `/api/v1/auth/device-sign-ins` | public | A device that is not signed in starts a request and gets the code to show (§4.8) |
| POST | `/api/v1/auth/device-sign-ins/{id}/poll` | **none** — the request's `secret` is the credential | Where the request stands; once approved, the token, **once** |
| POST | `/api/v1/auth/device-sign-ins/claim` | bearer, not a personal access token | Looks a code up and binds the request to this sign-in |
| GET | `/api/v1/auth/device-sign-ins/nearby` | bearer, not a personal access token | Requests this client may offer to approve without a scan |
| POST | `/api/v1/auth/device-sign-ins/{id}/claim` | bearer, not a personal access token | Claims a nearby request by the number on its screen |
| POST | `/api/v1/auth/device-sign-ins/{id}/approve` | the bearer that claimed it | Signs the device in as the caller; 204 |
| POST | `/api/v1/auth/device-sign-ins/{id}/deny` | the bearer that claimed it | Declines; 204 |
| GET | `/api/v1/me` | bearer | The caller's own user record |
| GET | `/api/v1/features` | bearer | Which optional sections to list in navigation: `live_tv`, `recordings` (the DVR switch), `shared_libraries` (on while Cinema sharing or Plex sources are), `library_channels`. Presentation only — the routes stay reachable |
| GET | `/api/v1/me/devices` | bearer | This account's bounded token inventory; eight-hex digest prefixes only, plus `expires_at` (null while sign-ins do not expire) and `expired` |
| DELETE | `/api/v1/me/devices/{prefix}` | bearer | Revokes one other device through the cluster revocation fence; the current device must use logout |
| GET | `/api/v1/plex/account` | bearer | The caller's own linked Plex account and any PIN link in progress; never a token ([PLEX-SOURCE-CONNECTOR-API.md](features/PLEX-SOURCE-CONNECTOR-API.md)) |
| POST | `/api/v1/plex/account/link` | bearer | Starts a plex.tv PIN link for the caller (one at a time, at most eight across the server, 10 s apart per user) |
| DELETE | `/api/v1/plex/account` | bearer | Signs this server out of the caller's Plex account (best effort) and deletes the link |
| GET | `/api/v1/sharing/plex/servers` | admin | The Plex servers the admin's linked account reaches, with their import if any ([PLEX-SOURCE-CONNECTOR-API.md](features/PLEX-SOURCE-CONNECTOR-API.md)) |
| POST | `/api/v1/sharing/imports/plex` | admin | Imports one of those Plex servers as a shared source, or revives its disabled import |
| POST | `/api/v1/sharing/imports/{id}/plex/refresh` | admin | Re-reads an active Plex import's connections and libraries; only the importing admin |
| GET | `/api/v1/playback/devices` | bearer, or scoped key `playback:read` | Signed-in devices with the capabilities each last sent on a `POST /files/{id}/decision` that succeeded: `devices[{id (token prefix), user, device, client, soc (the chip the device named, kept as at most 64 printable characters, or null; never an input to a decision), last_seen_at, recorded_at (when the abilities, or the chip the device names, last changed), hdr{dolby_vision, dv_profiles, fel, profile5, hdr10, hlg, peak_nits_bucket, hdr10plus}}]`, most recently used first. `peak_nits_bucket` is the HDR10 target bucket of the display's reported peak (null when none was reported); `hdr10plus` is the display's own HDR10+ claim (null when the client cannot ask). A user sees their own (at most 256); the key sees every account's (at most 1024), for Curator's HDR ranking (Curator ADR 0031). The record is a row owned by the native login token (`playback_device_caps_r1`, foreign keys cascading from `tokens` and `users`): logout, `DELETE /me/devices/{prefix}`, a password reset and deleting the user remove it with the token; an idle-expired sign-in is not listed. A handoff token and a Jellyfin login record nothing; volatile fields (client build and user agent, window size, peak provenance, learned-limit wording) are not kept, and a document over 16 KiB is not kept |
| GET | `/api/v1/users` | admin | Every user; never any password hash |
| POST | `/api/v1/users` | admin | Creates a user |
| PUT | `/api/v1/users/{id}` | admin | Sets password and/or admin flag |
| DELETE | `/api/v1/users/{id}` | admin | Deletes a user; tokens and watch state cascade |
| GET | `/api/v1/users/{id}/devices` | admin | One user's bounded token inventory; eight-hex digest prefixes only, plus `expires_at` and `expired` |
| DELETE | `/api/v1/users/{id}/devices/{prefix}` | admin | Revokes one uniquely matched device token through the user-wide cluster fence |
| GET | `/api/v1/keys` | admin | Lists API keys; never the hash or the secret |
| POST | `/api/v1/keys` | admin | Creates a key, returning the secret **once** |
| DELETE | `/api/v1/keys/{id}` | admin | Revokes a key |
| PATCH | `/api/v1/keys/{id}` | admin | Renames, re-scopes, disables or enables a key, or sets or clears its end date (§4.5) |
| POST | `/api/v1/keys/{id}/replace` | admin | Gives a key a new secret, returned **once**; the old one stops |
| GET | `/api/v1/me/access-tokens` | bearer | The caller's own personal access tokens; fingerprints only (§4.6) |
| POST | `/api/v1/me/access-tokens` | bearer, not a personal access token; password re-entered | Mints a personal access token for the caller's own account, returning the secret **once** |
| PATCH | `/api/v1/me/access-tokens/{fingerprint}` | bearer | Renames one of the caller's tokens or changes its end date |
| POST | `/api/v1/me/access-tokens/{fingerprint}/replace` | bearer, not a personal access token; password re-entered | A new secret for one of the caller's tokens, returned **once** |
| DELETE | `/api/v1/me/access-tokens/{fingerprint}` | bearer | Revokes one of the caller's tokens through the cluster revocation fence |
| DELETE | `/api/v1/users/{id}/access-tokens/{fingerprint}` | admin | Revokes one of any account's tokens through the same fence |
| GET | `/api/v1/access-tokens` | admin | Every credential that can call the API, for Settings → Integrations → Access tokens (§4.7) |

### 4.1 `GET /api/v1/server`

Credential-free in both directions, by design: a client probing an unknown
candidate must not attach a saved token, and the answer must carry nothing a
stranger should not read. The cluster's other ingress origins are therefore
*not* here — they live behind `GET /api/v1/cluster/ingress` (§19).

Fields: `name` (the configured name; the default `plurx` means nobody chose
one, so a client must not list or title a server with it: use the announced
hostname), `version` (bare semver, which is what clients compare), `build`
(git description), `built_at`, `instance_id`, `node_id`,
`cluster_advertisement`, `present_nodes` (the replicated
`cluster.present_nodes` switch, default `false`: whether Plex clients are
shown each cluster node instead of one server; it has no effect on a server
outside a cluster), `public_url` (the replicated `cluster.public_url`, the one
address for the web app; absent when none is set), `uptime_seconds`, `setup_required`, `android_app`,
`playback_auto_abr` (always `true`: adaptive Auto is always on),
`display_mode_match` (the replicated Android-TV cadence switch; missing storage
is `false`). Also `decoder_compaction_contract`, `display_aware_auto_protocol`
(always `"route-v1"` on this build) and `playback_display_aware_auto` (always
`true`) — see §7.4. `capability_features` (added 2026-12-20) lists the
additive `DeviceCaps` features this server reads, as versioned tokens
(`video_packaging_v1`); a server that predates it sends no list, which a
client reads as none. A token covers its field's vocabulary: a new value
ships under a new token.

`GET /api/v1/server/node` (signed in) names the machine: `hostname` (the
answering node's short hostname, the name the cluster roster shows; absent
when it has none) and `display_name` — the operator's chosen name, else the
hostname, else `name`. `cluster_member` is true while the node is a member of a
cluster, by the rule that decides whether Plex-compatible clients may be shown
it; the web app names the node in its header only then. It is a separate route because a hostname is not for
an unauthenticated caller. `GET /api/v1/system` (admin) carries both too.

### 4.2 `POST /api/v1/setup`

`{"username", "password"}`. 409 `setup already completed` if any user exists —
checked before validation. 400 if the trimmed username is empty or the
password is under 8 characters. Success returns the same `{token, user}` shape
as login, so the client is signed in without a second round trip. The created
user is always an admin.

### 4.3 `POST /api/v1/auth/login` and `/auth/logout`

Login takes `{"username", "password", "device"?}` and returns
`{"token", "user"}`. Unknown user, wrong password, and a password changed
between the read and the token write are all the same 401.

Three sizes are stated rather than inherited. The whole request body is capped
at **8 KiB** by the route itself, so a large body is refused before it is
parsed, hashed or read against the Store. `password` is capped at **1024
bytes**. `device` — the label this session will carry in the inventory above —
is capped at **256 bytes** and a longer one is a 400 `device label must be at
most 256 bytes`, with no token minted: the label is bounded where it is
created, because `/me/devices` bounds rows (256) and not bytes, so an unbounded
label would make one devices read as large as the account cared to make it. A
label stored before this bound existed is truncated at a character boundary
where the inventory is projected, never dropped — a device you cannot see is a
device you cannot revoke.

Logout takes both the validated user and the raw token — the first so an
invalid token 401s rather than silently succeeding, the second so there is a
digest to delete. Returns `{"ok": true}`. Its two failure modes beyond 401 are
the cache-revocation ones from §2.5.

### 4.4 Users

`UserDto` is exactly `{id, username, is_admin, created_at}`; the password hash
is not in the DTO and cannot leak through these routes.

Two rules make a lockout impossible, and both are enforced inside the SQL
predicate rather than by a preceding count, so they cannot race: **the last
admin can be neither deleted nor demoted**, and **you cannot delete
yourself**. They surface as 409 `cannot remove admin from the last admin
account`, 409 `cannot delete the last admin`, and 400 `you cannot delete the
account you are signed in with`.

Deleting an account also ends its playback. While a server still runs or
releases one of its adaptive playbacks the account is kept and the answer is
409 `this account still has playback in progress; stop it and try again in a
few minutes; a server that played it must be running to finish`. What remains of a deleted account's playback history stays under
its old ID, and no later account ever gets that ID.

Passwords must be at least 8 characters. A duplicate username is 409. Setting
a password deletes every token of that user in the same transaction;
`is_admin: true` *plus* a password is executed as one statement rather than
two, so the demotion/reset pair stays inside a single peer bracket.

### 4.5 API keys

`KeyDto` is `{id, name, scopes, created_at, last_used_at, disabled,
expires_at}`. The
stored hash is deliberately excluded: listing keys is a routine, frequently
open settings screen, and the hash has no business on it.

`POST` takes `{name, scopes, expires_at?}` (the end date under the rules
below, written with the key: if it cannot be saved the key is withdrawn) and
refuses three things with a 400 that names
the fix: an empty name (`a key needs a name — it is how you will know which
one to revoke`), an empty scope list, and any scope outside §2.3. The response
is the only one that ever carries `key_secret`. It is not retrievable
afterwards, and losing it means issuing a new key — which is the correct cost
of never storing it.

`PATCH /api/v1/keys/{id}` takes any of `{name, scopes, disabled, expires_at}`
and answers with the edited `KeyDto`. Scopes are validated as at creation.
`expires_at` is Unix seconds at least a minute and at most ten years ahead, or
`null` to clear it; the end date lives in its own table
(`access_tokens_key_expiry`), so `api_keys` keeps its shape, and `ScopedKey`
refuses a key past it with the same 401 as a revoked key. During a rolling
upgrade a node built before end dates existed does not read them; the end is
enforced once every node runs a build that has it. `POST
/api/v1/keys/{id}/replace` returns the `KeyDto` plus a new `key_secret`; the old
secret stops in the same write and the key keeps its id, name, scopes and end
date.

### 4.6 Personal access tokens

A personal access token is a sign-in with a name and an end date, for a
development session, a script or the `plurxd` command line. It acts as the
account that made it, on every route a sign-in of that account opens, with
that account's **current** role: demote the account and its tokens lose the
administrator routes on their next request. It is a native bearer (§2.2), not
an API-key scope.

`POST /api/v1/me/access-tokens` takes `{name, password, expires_at?}`:

- **Self only.** It mints for the signed-in account. There is no route that
  mints one acting as somebody else; to make one for another account, sign in
  as that account.
- **Interactive.** `password` is the account's password, checked under the
  login throttle. A wrong one is 403 `password_incorrect` (not 401, so a
  browser does not treat its own sign-in as ended). A caller presenting a
  personal access token is refused with 403 `interactive_sign_in_required`
  here and wherever a credential is minted or a secret replaced — personal
  access tokens, `POST /api/v1/keys` and `/keys/{id}/replace`,
  `POST /api/v1/delegation/clients` and `/clients/{id}/secret`, both join-token
  routes — and when re-dating a token or starting a playback handoff, so a
  leaked token cannot multiply or extend itself.
- **Absolute end date.** `expires_at` is Unix seconds, at least a minute and at
  most ten years ahead; `null` means never, chosen explicitly; absent means 90
  days from now. A token is exempt from the idle sign-out of §2.5.
- **Bounded.** `name` is 1–100 bytes; an account holds at most 50 tokens
  (409 beyond that).

The answer is `{token, secret}` where `token` is
`{fingerprint, user_id, username, is_admin, name, created_at, last_used_at,
expires_at, expired}` and `secret` (`plt_…`) is shown this once. Only its
SHA-256 is stored; `fingerprint` is the first eight hex characters of it.
`last_used_at` is refreshed at most once a minute.

`PATCH /api/v1/me/access-tokens/{fingerprint}` takes `{name?, expires_at?,
password?}` with the same rules. Making a token last longer (a later end, or
`null`) needs `password` (403 `password_required` without it); shortening does
not. A token past its end cannot be re-dated (409): generate a new one. `POST …/{fingerprint}/replace` takes `{password}` and
returns `{token, secret}` with the same name and dates. `DELETE
…/{fingerprint}` revokes it; an administrator revokes any account's token with
`DELETE /api/v1/users/{id}/access-tokens/{fingerprint}`. Administrators can
revoke but not rename, re-date or replace another account's token. Revocation
and replacement are conditional on the cluster cache-revocation claim (503 to
retry if it is lost). `POST /api/v1/auth/logout` with a personal access token
is 400 `personal_access_token` and changes nothing: it is revoked here, not
signed out. An account holds at most 50 live tokens; ended ones do not count
and are cleared a month after they end. A personal
access token cannot start a playback handoff (§13.2): a handoff belongs to the
sign-in that started it and ends with it, so `POST /api/v1/playback-handoffs`
with one is 403 `interactive_sign_in_required`. Minting,
changes and revocation are logged under the `plurxd::integrate` target, as API
keys are.

### 4.7 `GET /api/v1/access-tokens`

The administrator's single read behind Settings → Integrations → Access
tokens:

| Field | What it holds |
|---|---|
| `now` | the server's clock, Unix seconds |
| `current` | the fingerprint of the credential this request carried |
| `personal_access_tokens` | every account's tokens, newest first, as in §4.6 (at most 1000) |
| `api_keys` | every `KeyDto` (§4.5) |
| `app_connections` | every active app connection `{id, name, redirect, generation, people}`; `people` counts accounts with a live grant (see "Optional Curator household login") |
| `join_tokens` | outstanding (issued, unexpired) node join tokens `{fingerprint, raft_id, role, created_at, expires_at}` in milliseconds, at most 100; `null` on a server that is not a cluster |
| `sign_ins` | every account's sign-ins, most recently used first, at most 1000: `{fingerprint, user_id, username, is_admin, kind, device, created_at, last_seen_at, expires_at, ends_at, expired, current}`. `kind` is `sign_in`, `jellyfin` (a Jellyfin-compatibility login) or `playback_handoff` (a live handoff token, whose `expires_at` is absolute); `ends_at` is when it stops if left unused, or the handoff's end; `current` marks the caller's own sign-in |
| `sign_in_idle_days` | the idle window while sign-ins expire, else `null` |

No secret and no digest beyond an eight-character fingerprint is ever in it.

### 4.8 Device sign-in — signing in a new device from a signed-in one

A device that is not signed in shows a QR code and a short code; a person
signed in on another device looks the code up, sees which device is asking and
approves. Design, QR payload and safety rules:
[features/DEVICE-SIGN-IN.md](features/DEVICE-SIGN-IN.md). Every body is capped
at **8 KiB**, and the routes answer on the same nodes as `/auth/login`
(maintenance yes, a non-voting learner no).

`POST /api/v1/auth/device-sign-ins` takes `{"device"?}` (the label rules of
§4.3) and returns 201 `{"id", "code", "secret", "expires_in": 300,
"interval": 2}`. `code` is two groups of four from
`23456789ABCDEFGHJKLMNPQRSTUVWXYZ`; `secret` is 43 base64url characters and
stays on the device. 429 `sign_in_requests_busy` while the caller's address (its
/64 on IPv6) holds 5 live requests, a proxy's address holds 64, or the server
512. With `"nearby": true` it also returns `"match"`, a number from 10 to 99 to
show on the device, when the caller connected directly from an RFC 1918 or IPv6
unique-local address outside Tailscale's range; otherwise the field is absent.

`POST …/{id}/poll` takes `{"secret"}` and returns 200 with `status`:
`pending` or `scanned` (both with `expires_in`), `approved` (with `token` and
`user`, as login returns them), `denied`, or `expired`. The token is created by
the poll that reports `approved`, in the transaction that spends the request,
so a second poll says `expired` even if the first response was lost; the unused
session then stays in `/me/devices` until revoked or idle-expired. `expired`
also covers an approver whose sign-in ended first. An unknown id and a wrong
secret are the same 404, and an ended request becomes a 404 once it is pruned,
10 minutes or more after its deadline.

`POST …/claim` takes `{"code"}` (case, `-` and spaces ignored) and returns
`{"id", "device", "address", "same_network", "expires_in"}`; `device` is null
when the device sent no label. `same_network` is true when both callers have
the same address or both are on private ones (loopback only with loopback), and
false when the address seen for either is a proxy's: a proxy in
`trusted_proxies` that named no client, or any `X-Forwarded-For`, `Forwarded`,
`X-Real-IP` or `Via` from one that is not listed. A proxy that is neither listed
nor adds a header cannot be detected, and can make it true for a device
anywhere. The first claim binds the request to that sign-in, which may claim it
again. 404 `sign_in_code_unknown` when no live, undecided request has
the code or another sign-in holds it; 429 `sign_in_code_backoff` with
`Retry-After` after 5 unknown codes from one account in 10 minutes (counted per
node); 403 `interactive_sign_in_required` for a personal access token.

`GET …/nearby` returns `{"requests": [{"id", "device", "expires_in",
"choices"}], "poll_after"}`: at most three unclaimed requests that asked for the
nearby prompt from the caller's home network and another address, oldest first.
The home network is a subnet the server itself is on that holds both (private
addresses only, no wider than /16 or IPv6 /48, no point-to-point link), or else
one /24 (IPv6 /64). `choices` is three numbers, ascending, one of them the
request's `match`; no address is returned. `poll_after` is 10 seconds, or null
when the caller came through a proxy or its address can never qualify.

`POST …/{id}/claim` takes `{"number"}` and answers as `…/claim` does. 409
`sign_in_match_wrong` for a wrong number, which ends the nearby prompt for that
request (its code still works) and counts with the wrong codes above; 404
`sign_in_request_gone` when the request is not one the caller may be offered,
expired, was answered or closed, or is claimed by another sign-in. The sign-in
that claimed it may send the number again.

`POST …/{id}/approve` and `…/deny` take no body and return 204; 404 for any
bearer but the one that claimed it, 410 `sign_in_request_gone` once the request
expired or was answered.

The new token is an ordinary sign-in (§2): listed by `/me/devices` under the
device's label, revoked by itself, and not ended by the approver signing out.
Requests live in the `device_sign_ins*` extension (SQLite v176; the same table
on a cluster) with the code and secret stored as SHA-256; the nearby opt-in and
its closing time are in `device_sign_in_nearby` (v177).

---

## 5. Settings, diagnostics and activity

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/settings` | admin | Full settings snapshot; capacity provenance includes a separate atomic revision snapshot |
| PUT | `/api/v1/settings` | admin | Partial update; returns the new full snapshot |
| GET | `/api/v1/settings/public-url` | admin | Asks the saved public address, from this node and for at most 5 s, whether it answers as this server; advisory |
| GET | `/api/v1/maintenance` | admin | This node's id, hostname and platform, and each Maintenance job's last run (`probe_retry`, `artwork_retry`, `transcode_cleanup` (this node), `scan_on_startup`, `cache_produce`): `started_at`, `finished_at` (null while running), `trigger`, `node_id`, a per-job `result` or an `error` |
| POST | `/api/v1/maintenance/jobs/{job}/run` | admin | Run now for `probe_retry`, `artwork_retry` or `transcode_cleanup`: 202 with the started run; 409 when it is already running or this node may not take the cluster-wide lease; 404 for any other job |
| PUT | `/api/v1/settings/transcode-capacity` | admin | Explicit Automatic/limit choices in one revision-CAS transaction; returns settings, or 409 on stale form/unavailable schema |
| GET | `/api/v1/system` | admin | Environment diagnostics, counters and `resource_ownership` (node-local selected playback accounting, explicit Unknown peaks, startup custody, `producer_containment` with `available` and the startup `reason` when no cgroup root was found, and optional bounded planning-owner/cleanup counts and `copy_cleanup` holds with original reservation vectors and typed reasons; null means unavailable, an empty array means no holds observed, and restart alone grants no refund; not whole-node coverage) |

| PUT | `/api/v1/system/transcoder` | admin | Saves this node's backend preference for its next restart |
| POST | `/api/v1/system/transcoder` | admin | Starts an idle-node capability check and benchmark |
| POST | `/api/v1/system/video-processing/reprobe` | admin | Requests a new node-local video-processing compatibility generation (macOS processing graphs, or Linux strict Dolby graphs with their per-graph refusal reasons) and returns the current reports. Saved preferences and running plans are unchanged |
| GET | `/api/v1/system/https` | admin | Addressed-node saved, desired and actually active HTTPS configuration, decimal-string revision, environment overrides and loaded public certificate facts; no-store |
| PUT | `/api/v1/system/https` | admin | Saves restart-only node-local HTTPS intent with required node identity and revision guards; 16 KiB JSON, no forwarding or replicated settings |
| GET | `/api/v1/system/https/certificate` | admin | Downloads only the loaded active public certificate chain as PEM; no-store, attachment, 404 when inactive |
| GET | `/api/v1/system/io` | admin, or Curator's key (`monarr_api_key`) as `Authorization: Bearer` | How Cinema uses the library disks, in the shape Curator also serves (Curator reads this report; Runner is not a peer): `devices` (one per NFS export, id in its `host:/path` form, `{device_id, label, kind:"nfs", state, stores:[{path, state, latency_ms, read_bps, write_bps, node, read_bytes_per_s, write_bytes_per_s, read_ms, write_ms}]}`, state `ok`/`strained`/`saturated`, the worst across nodes), `claims` (background reads, `{app, device_id, class, kind, bytes_est, started, ttl, node, title}`, `started` RFC 3339, `ttl` seconds), `generated_at` (RFC 3339) and `ttl_s` (60: older is unknown). Advisory; playback never waits on it |
| GET | `/api/v1/system/logs` | admin | Tail of the in-memory log ring |
| GET | `/api/v1/system/playback-events` | admin | Node-local playback observations |
| GET | `/api/v1/system/library-shape` | admin | Codec and HDR census over the library |
| POST | `/api/v1/system/storage` | admin | Re-measures storage. Costs real I/O |
| GET | `/api/v1/system/tone-map/census` | admin | Tone-map census status and this node's stored result |
| POST | `/api/v1/system/tone-map/census` | admin | Queues a tone-map census. 202; 409 while one is queued or running. Uses the GPU |
| POST | `/api/v1/system/tone-map/census/stop` | admin | Stops a queued or running census, killing its child |
| GET | `/api/v1/system/tone-map/census/stills/{name}` | admin | One PNG still from the stored census result |
| POST | `/api/v1/system/search-index/rebuild` | admin | Rebuilds the derived search index on every voter |
| GET | `/api/v1/developer/source-launch` | admin | Node-local launch verification: `node_name`, bounded launch-attempt counts (`launches`), plus `roots_configured` and, when false, `roots_unconfigured_reason` (launches then run unverified; nothing is blocked). Diagnostic only. |
| GET | `/api/v1/developer/readiness` | admin | Reports advisory observations for Playback, Analysis, Maintenance, Cluster and Developer settings; never gates controls |
| GET | `/api/v1/developer/dv-refit/spool` | admin | Lists this node's F+ statistics spool (`entries`: `key`, `complete`, `bytes`, `modified_ms`; total `bytes`). Node-local; never replicated |
| DELETE | `/api/v1/developer/dv-refit/spool` | admin | Deletes this node's F+ statistics spool and returns `removed`; stored curve tables are unaffected, and a later fit of a title decodes it again |
| POST | `/api/v1/developer/macos-video-processing/reprobe` | admin | Returns 202 with the current report and requests a bounded worker-local compatibility observation; saved preference and running plans stay unchanged |
| POST | `/api/v1/client-log` | bearer | Files one client-side playback error into the server log |
| GET | `/api/v1/scan/status` | bearer | Per-library scan status |
| GET | `/api/v1/activity` | bearer | Flat list of what the server is doing. Every signed-in household member reads it, so a `record` entry says only what is recording: `label` `Recording <title>`, `detail` `<channel number> <channel name> · <N> min left`, `percent` of the capture window. The capture's file path and the tuner's node are not in it; the recorder's owner is in a recording's diagnostics (`can_view_diagnostics`). Rows that stand for several viewers or jobs (`stream`, `live_tv`, `background_jobs`) also carry `count`; `stream` counts HLS sessions, remuxes and direct plays |
| GET | `/api/v1/activity/detail` | bearer; admin sees more | The activity page. Admin responses include `source_processed[]`: Source-owned Dolby Vision preparation and rendition work with one-way `stop_id`, optional one-way published `session_id`, title, `grant` (the receiving server's name), `viewer` (its one-way code), reason, and `node_id`. They also include `receiver_processed[]` for actual retained B processed successors, with one-way `stop_id`, Receiver node, Source server ID and current import display name where available, viewer ID and an honest shared-item fallback title. The page joins published Source rows to their delivery by `session_id` and shows separate preparation and B successor rows. No trial bytes, progress percentage or invented start time is implied |
| GET | `/api/v1/activity/starts` | admin | Query `limit`, `before`. One row per playback start across the cluster, newest first: each media-session create (route `vod` or `rolling`, a retry that replayed its owner's session included) and each direct or progressive request that opened a start (route `direct` or `progressive`, so a `vod_index_pending` fallback to the remux is its own row): time, title, client build, route, refusal, phases, owner node, time to first frame, outcome, the engine (`engine` `copy` or `transcode` and `encoder`, from the session's own start row; null for a refusal, a direct or progressive start, or a session another node owns), `rolling_reason` and `rolling_detail` (the VOD refusal that put a `rolling` start on the rolling engine, `requested_live`, `preferred_native_fel`, or `preferred_browser_hdr10_split`), `start_kind` (the client's `cold-start`, `resume`, …), on a rolling start the server's share of the start (`first_publication_ms` from the create's arrival to the first playlist the session could serve, `startup_policy` `native`, `hlsjs` or `mpv` for the window that playlist had to fill, `first_publication_media_ms` and `first_publication_bytes` for what it held, `producer_speed_milli`; null for already published output or when the answering node did not record both the create and the first publication, including cross-node starts), `source` (the file's container, video codec, height, `hdr` and `hdr_format`), index state and the `index now` action (from each title's own newest fragment-index request). `outcome` `unobserved` means no client report reached the node that handled the start (the report may have gone to another node). `before` is the `next_before` cursor of the previous page; a node's page never ends inside a millisecond, so rows sharing one are not skipped. Every committed member is asked, learners included; members that did not answer are listed under `unavailable`; their starts are missing, not absent |
| DELETE | `/api/v1/activity/sessions/{id}` | admin | Stops one local transcode or VOD session, or a Source processed operation by its Activity `stop_id`. A remote Source stop resolves its committed owner from the signed Activity snapshot and sends a signed, node-bound peer request; 503 means the owner did not confirm physical settlement |
| DELETE | `/api/v1/activity/offline/{id}` | admin | Cancels and deletes one visible offline package |
| DELETE | `/api/v1/activity/producer` | admin | Stops the pre-transcode producer after the current title |
| DELETE | `/api/v1/activity/retained/{nonce}` | admin | Releases one retained rolling output this node holds |
| DELETE | `/api/v1/activity/processes/{pid}` | admin | Kills one child process the Activity page lists |
| POST | `/api/v1/activity/streams/stop` | admin | Body `{node_id, kind, id}`, `kind` one of `session`, `direct`, `live`, `shared`. Stops one stream on the named node (`node_id` null or this node: here; otherwise forwarded, signed, to that node). See "Activity controls" below |
| POST | `/api/v1/activity/processes/stop` | admin | Body `{node_id, pid}`. `DELETE /activity/processes/{pid}` on the named node |
| POST | `/api/v1/activity/retained/release` | admin | Body `{node_id, nonce}`. `DELETE /activity/retained/{nonce}` on the named node |
| POST | `/api/v1/activity/offline/stop` | admin | Body `{node_id, id}`. `DELETE /activity/offline/{id}` on the named node |
| POST | `/api/v1/activity/producer/skip` | admin | Optional body `{node_id}`. Abandons the title the pre-transcode pass is on (its job is cancelled) and moves on to the next; 404 when no title is in progress |
| POST | `/api/v1/activity/disks/retry` | admin | Body `{node_id?, disk}`: the named node lifts its back-off on `disk` (an NFS `server:/export`) after a starved HDR10+ generation read, so the next title on it starts at once; 404 when that node holds no wait on the disk |
| POST | `/api/v1/activity/producer/stop` | admin | Optional body `{node_id}`. `DELETE /activity/producer` on the named node: its pre-transcode pass stops after the current title and an output preparation it runs is cancelled; 404 when that node's pass is not running |

Source readers (source-lease plan step 4) are configured per library root. `source_readers_per_root` (1–16, default 2) is the cluster-wide default maintenance budget for each root, plus one separate slot for live demand; playback is not counted. `source_readers_root_overrides` maps canonical `library_id/UPPERCASE_HEX_UTF8_ROOT_PATH` IDs to 1–16 or null (restore default). Numeric overrides name configured roots; null can clear a removed root. `storage_domain_source_readers` maps domain IDs to optional aggregate limits (1–16 or null); unset is unlimited, so merely mapping roots to one NAS does not serialize them. Lowering a limit saves without stopping existing readers; new admissions wait. `GET /api/v1/analysis/summary` reports `source_capacity` with `per_root`, `roots` (root ID, library/name/path, effective readers, override flag, occupancy and waiting-to-apply), informational `nodes` occupancy, and optional `domains` caps. `source_io_holders` identifies each lease/key, node, priority and live demand; `counts_against` is `root`, `domain`, `unrooted` or `none`. Current-root projection keeps existing readers and playback visible after root edits while retaining admitted physical scopes until they close.

`GET /api/v1/system` may include `resource_ownership.local_direct_service`.
It reports bytes emitted from verified ranges by active, admitted local Linux
file bodies. Deadline slack refers to the original read deadline. `null` means
observation is unavailable and `[]` means no active bodies were observed.
Cleanup continues under the original owner independently of this diagnostic.

### 5.1 Settings

`GET` builds its response from **one** snapshot read, not per-key reads: on
the clustered backend, reading each field independently turns one response
into dozens of leader barriers and can mix values from different commits.

The response returns configured secrets in cleartext — `tmdb_api_key`,
`omdb_api_key`, `monarr_api_key`, `trakt_client_id`, `trakt_client_secret` —
beside boolean `*_configured` companions. That is the concrete reason for the
key/token split in §2.3: an admin token handed to a neighbouring application
also hands over every secret on this route.

`PUT` is PATCH-shaped: **absent means unchanged**, and for credential fields
an **empty string clears**. `transcode_rate_mode` and `transcode_quality`
distinguish absent from explicit `null`: `null` mode returns the request to
each encoder family's code default (unset, distinct from an explicit
`"bitrate"` that survives a default change), and `null` quality restores the
family-tuned value. `GET` reports an unset mode as `null`, never as the default
it resolves to; `transcode_rate_mode_default`,
`transcode_rate_mode_default_encoder` and `transcode_quality_default` show what
this node's selected family resolves unset values to, for display only. A
client that writes back what it read must send those `null`s back, not the
defaults. Every fallible field is validated and normalized *before* the first
write, because settings are persisted one at a time and a later bad field must
not leave an earlier policy change in force —
`dv_disk_keep_original = false` is the destructive case that forced the rule.

`transcode_capacity_settings` is a read-only stored-provenance report for
`hardware_sessions` and `software_pool_threads`: `state` is `absent`,
`legacy_ambiguous`, `explicit` or `automatic`; `stored_present`, nullable
`stored_value` and `provenance_valid` distinguish storage from defaults and
malformed/binding-mismatched records. `zero_means` preserves hardware-disabled
versus software-serialized semantics. GET performs no initialization or write.
`transcode_capacity_revision` is the atomic revision for that report (null if
the provenance schema cannot be verified); unverified companions cannot report
Automatic. The two legacy numeric DTO fields still report resolved old limits.
An unchanged numeric GET→PUT echo preserves absence and mode.

`PUT /api/v1/settings/transcode-capacity` accepts `expected_revision` and only
dirty `hardware_sessions` / `software_pool_threads` choices, each either
`{"mode":"automatic"}` or `{"mode":"explicit","value":0}` (a nonnegative
signed-storage integer). Unknown fields, empty choices and corrupt rollback
caches are refused. Automatic preserves the stored numeric rollback cache; it
never persists this node's resolved core count. Numeric legacy writes, even
same-value raw UPSERT/REPLACE, invalidate old provenance and advance the revision.
This mode writer does not itself prove measured capacity or authorize expansion.
Recognized SQLite→cluster imports validate bound companions and load them last;
unversioned/mismatched companions are omitted, numeric ceilings retained. The
import receipt records hardware/software `capacity_provenance_preserved` flags;
parity digests describe this explicitly normalized import. Intact versioned
full-image restore retains matching records; schema-less restore is conservative.

`macos_video_processing_enabled` and `macos_hevc_output_enabled` are
admin-writable booleans, both defaulting to `false`. They independently choose
native Mac processing and negotiated HEVC output for new plans. Saving either
choice is accepted on every platform regardless of advisory readiness;
existing sessions retain their captured plan. `macos_video_processing` is the
read-only runtime report, including `hevc_output_enabled` and per-graph
observations.
The independent `dolby_vision_display_target` boolean defaults
false and saves regardless of readiness. Its Developer item reports helper and
HDR10-E preference, active processed-root peak reports, title-scan eligibility
counts and per-bucket live media versus retained-cache bytes. Display caps accept
optional integer `display.max_nits` and optional `display.peak_source` (`platform`
or `viewer`); no display minimum is collected. Optional boolean
`display.hdr10plus` says whether the display applies HDR10+ dynamic metadata
(Android reads it from the display's HDR types; browsers and Apple cannot ask
and omit it). It is diagnostic only and never changes the route. Unknown/out-of-range peaks keep
the master grade. See [the targeting contract](streaming/DISPLAY-TARGETED-DV-BUILD.md#server-phase-1).

The Developer readiness item `macos_hevc_output` reports
`hevc_effective_encoder`, `hevc_sdr`, `hevc_hdr10` and
`hevc_delivery_qualification` requirements. Missing
observations mean unobserved, not supported; a pending probe means unknown.
These observations never reject a saved choice.

`cluster_present_nodes` is an admin-writable boolean (default `false`), stored
as `cluster.present_nodes` and reported to every client as `present_nodes` on
`GET /api/v1/server` (§4). On, each cluster member presents its node id to Plex
clients instead of the cluster id. Saving it never depends on readiness.

`cluster_public_url` is an admin-writable string (default `""`), stored as
`cluster.public_url` and reported to every client as `public_url` on
`GET /api/v1/server` (§4). It must be an absolute `http` or `https` origin with
no path, query, fragment or user information, else 400; it is stored in
canonical form, and an empty value clears it. While it is set and
`cluster_present_nodes` is off, a browser page load of the web app on any other
host name answers 302 to the same path there. No API route is redirected.
`GET /api/v1/settings/public-url` answers `{"url", "answer"}` for the saved
address: `this_server`, `redirect_loop` (this server, but its page is redirected
back to the same address, because a proxy does not pass the original `Host`),
`another_server` or `no_answer`, and both null when none is set. It follows
redirects only to the same host name. It is advice only and no save depends on it.

`hevc_unverified_copy` is an admin-writable boolean (default `false`). It
allows new HEVC copy starts without configuration proof, including rolling and
progressive playback. It can restore known color corruption. Saving it never
depends on readiness. The retired `hevc_header_trace_available` field is no
longer reported: no HEVC proof reads FFmpeg's `trace_headers` any more.

SDR HLS master variants carry no `CODECS`; HDR and Dolby Vision variants keep
theirs. The retired `playback_sdr_master_codecs` field is no longer reported,
and a PUT that still sends it is accepted and ignored.

Live-TV settings are a separate transaction with their own generation
compare-and-swap, and mixing them into a request with any non-Live-TV field is
refused up front: a losing CAS must report 409 without an unrelated setting
having already committed.

Refusals worth knowing, each a 400 unless noted:

- `transcode_rate_mode must be bitrate, quality or null` — and whenever
  either rate-control field is sent (including as `null`), both are required,
  so a replicated update is one complete pair.
- `vod_working_set_bytes must be a number`, and a parsed **0** is refused
  rather than stored: 0 means "not configured" to the serving layer, so an
  operator who typed it would silently get a default.
- A `vod_blocked_get_cap` of 0 is refused because it would refuse every
  blocked GET — a setting that reads like "no limit" and behaves like "no
  playback".
- 409 when enabling `cluster_media_pool_enabled` before every committed voter
  publishes the protocol. Disabling always succeeds.
- `sign-in expiry must be between 1 and 3650 days` for `auth_token_idle_days`
  out of range. Switching `auth_token_expiry` from off to on also writes
  `auth_token_expiry_since` = now in the same commit (§2.5).

Two features govern work a playback can leave behind:

- `vod_output_preparation` — `"off"` (the default), `"copy"` or
  `"copy_and_encoded"`. What complete-output preparation a VOD start may
  queue. Anything else is a 400. It runs whether or not `cache_produce_mins`
  is on. Turning a kind off cancels that kind's queued rows within a minute,
  on every node.
- Rolling retention — always on: a rolling session's segments are
  hard-linked into a retained artifact as they are written. The GET still
  reports `vod_rolling_retention: true`; a PUT that sends it is ignored.

A player can turn both off for one playback: `overrides.retain_output: false`
on the session create (§9), or `POST /hls/{session}/retain-output` mid-playback
(§9.6). `content_aware_encoding`, `playback_network_priors`,
`playback_auto_abr` and `playback_display_aware_auto` are likewise always on:
the GET reports `true` and a PUT that sends them is accepted and ignored.

`cache_max_gb` is reported as 50 when no row is stored, and that is the budget
both features use. VOD rendition admission keeps its own rule: no stored row
means admission is closed. Storing `0` turns all three off.

Job intervals (`probe_retry_mins`, `artwork_retry_mins`,
`transcode_cleanup_mins`, `cache_produce_mins`) take 0 to mean off and
otherwise have a floor of 15 minutes, because the scheduler ticks once a
minute and anything shorter would be a lie dressed as a setting.

### 5.2 `GET /api/v1/system`

`node_id` identifies the responding node. `hwaccel_pref` is the preference
applied at startup; `encoder_selected` and `tone_map` report what its probes
actually selected. `hwaccel_requested` is the saved node preference, and
`hwaccel_restart_required` distinguishes a pending change from active state.

`decode_probe_identity` reports the node's current FFprobe binding. Its
`state` is `bound` or `missing`. While missing, `reason` describes the discovery
phase or failure. The `build_digest` is present once discovery succeeds.

`resource_limits` reports node-local `available_threads`, `cpu_ns_per_second`,
`memory_ceiling_bytes`, `open_file_ceiling` and `age_ms`. Dimensioned values use
`{"state":"known","value":123}` or `{"state":"unknown","value":"reason"}`;
unknown is never zero, idle, or permission to expand. Thread width is not measured
CPU demand. Linux cgroup-v2 constraints include visible ancestor ceilings.
A limit that is not set is the machine's: with no `cpu.max` CPU is the
scheduling width, and with no `memory.max` or `memory.high` on the cgroup path
`memory_ceiling_bytes` is `MemTotal` (a set limit is taken only below it; swap
is not counted). An unlimited NOFILE soft limit reports `fs.nr_open`. Each
level's own `cgroup.controllers` decides which limits it can set; a
controller's file that is listed but unreadable leaves only that dimension
Unknown, as do unsupported platforms and an unreadable `/proc/meminfo`. A
stricter limit above a private cgroup namespace's root is invisible from
inside it and is not reported. The read-only snapshot is cached for one second
and does not change admission or configure the host.

`resource_graphs` contains at most 64 current managed graphs plus `truncated`.
Each row reports its daemon-local `graph`, `managed_children`, sum of member CPU
ns per second and RSS bytes, and explicitly Unknown complete-graph CPU coverage.
Member RSS may count shared pages more than once; it is not a peak-allocation
bound. Group IDs are scoped to this daemon lifetime, not stable workload IDs or
metric labels. A child leaving this diagnostic inventory is not proof of reap.

`ffmpeg_support` reports `executable`, optional `expected_executable`,
`required_package`, `expected_version`, `executable_version`,
`source_revision` (the required source pin), `package_verification`,
`package_verified`, `package_problems`, `checked_at` (Unix seconds), and
`rows`. Each row carries `id`, `label`, `required_for`, `applicable`,
`required`, `included`, `missing`, `runtime` and optional `runtime_detail`.
The shared hardware contract is
[`ffmpeg-support-matrix.json`](../scripts/ffmpeg-support-matrix.json): Mac
requires VideoToolbox and Metal; detected Intel, AMD and NVIDIA nodes require
their applicable Quick Sync, VA-API and NVENC/CUDA surfaces. GPU nodes also
require Vulkan/libplacebo. Inventory is collected once at startup, separately
from the selected encoder. Mac package checks bind source, patches, binaries,
parser and font authority; Metal and Vulkan execute independent synthetic HDR
graphs. `included` alone proves no execution. `not_tested` is not a pass, and
synthetic completion does not qualify real-source playback or picture quality.
Settings prominently warns on package problems, missing required support, or
failed required probes; unrelated hardware requirements remain advisory.

`PUT /api/v1/system/transcoder` accepts `{"node_id":"…","preference":"qsv"}`.
The preference is one of `auto`, `nvenc`, `qsv`, `vaapi`, `videotoolbox` or
`software`. The response contains `node_id`, `preference` and
`restart_required`. A request routed to a different node returns 409 rather
than changing that node by accident; an unknown preference returns 400.
Unavailable hardware is advisory, so any recognized choice can be saved.
The setting is stored under `node.<node_id>.transcode.hwaccel` and overrides
the legacy cluster preference on that node after restart. Saving does not
change active sessions. Restart selects the encoder and probes its HDR graph
together; unavailable preferred hardware uses the existing encoder fallback.

`platform`, `application_executable` and `runtime_location` identify the
running application and its containing directory. `graphics_devices` lists
observed PCI identities, vendor/device IDs, optional model and render node.
`encoder_device_bindings` distinguishes configured bindings, driver defaults
and unresolved physical identity. Inventory alone never proves a backend used
that card. Missing model names remain unknown.

`transcoding_facts` contains six rows (`hardware_decoding`,
`hardware_encoding`, `tone_mapping`, `hardware_scaling`, `subtitle_burn_in`,
`deinterlacing`) with `label`, `enabled`, `hardware`, `backend`, `device_ids`
and terse `detail`. Enabled combines current configuration and detected
support; it does not describe a running session or require external acceptance.
`additional_media_support` lists `ac4`, `dolby_vision`, `vulkan` and `opencl`
with `support_available` and `detail`. Available alternative backends are not
claimed as selected. Linux package integrity remains separately unverified;
Mac package verification is not evidence for Linux.

`transcoder_optimization` contains `running`, `error`, `restart_required`, and
`report`. Its versioned `comparison` measures identical real-media frame
ranges through decode → processing → H.264 encoding against a software
baseline. Results compare production-default backend pipelines rather than
physical devices. Cases cover 1080p H.264 SDR → 720p SDR, 4K HEVC SDR → 1080p SDR and
4K HEVC HDR10 → 1080p SDR. Results contain `case_id`, `backend`, optional
`device_id`, `pipeline`, `decoder`, sanitized `command`, `completion`,
`fallback`, `median_seconds`, optional
`cpu_percent`, `realtime_ratio`, `relative_to_cpu`, `runs` and `error`.
`fixture_source` carries the title, attribution, public source page and
license link from the versioned fixture manifest. Missing measurements remain
null. FFmpeg process CPU excludes operating-system
and driver services; it does not rank Auto or measure total system energy.

Auto prefers working hardware and ranks eligible hardware using representative
playback speed. An explicit preference is preserved. CPU remains the fallback
when hardware is unavailable or rejects the workload. Legacy synthetic encode
rates remain diagnostic and cannot select CPU over working hardware. Partial,
aborted, fallback or stale results cannot become Auto evidence. Reading System
uses cached facts and never starts probing or FFmpeg.

`POST /api/v1/system/transcoder` accepts `{"node_id":"…"}` and returns
`{"running":true}`. Only an administrator may start it. A different node,
active playback, or an already running optimization returns 409. Poll
`GET /api/v1/system` for completion; disconnecting does not cancel the job.
The bounded idle-node lifecycle yields to playback. A changed Auto winner
requires restart so the active encoder and HDR graph stay paired. The source
fixtures are versioned and hash-checked; source acquisition and preparation
are excluded from measurement. See the
[System settings ledger](clients/SYSTEM-SETTINGS-STATUS.md) for qualification.

Two of its sub-objects are shaped by a diagnostic argument rather than by
convenience.

`blocked_gets` reports five numbers together — `waiting`, `cap`, `admitted`,
`refused_session_busy`, `refused_pool_full` — because no subset answers the
operator's question. `waiting` without `cap` cannot distinguish a node at its
limit from one nowhere near it, and folding the two refusal classes together
cannot distinguish one client's seek storm (`session_busy`) from a genuinely
full node (`pool_full`) — and only the second argues for raising the cap.

`integration` (`notifications_received`, `scans_by_trigger`,
`last_notification_at`, `last_notification_source`, `last_correlation_id`)
exists because `scan_requests` only holds requests that got as far as a
library. A path-mapping mistake is rejected before a record exists, so a
server being called constantly and rejecting everything looks identical there
to one nobody is calling — which is the difference between "fix Curator's path
mapping" and "check Curator's URL and key".

`GET /api/v1/system/library-shape` is a separate route rather than a field
here because it is a table scan, and `/system` is polled by the settings page
every few seconds.

### 5.2a Node-local HTTPS — `/api/v1/system/https`

These admin-only routes address the node that receives the request. They do
not forward to a leader or write replicated settings. Exact GET/PUT intent
and GET certificate operations remain eligible on learners and in maintenance;
existing authentication, removal and serving fences still apply.

GET is `Cache-Control: no-store`. Its `saved` configuration precedes explicit
environment overrides; `desired` is effective at the next boot; `active` and
`certificate` describe this process's loaded listener and identity. A changed
file does not change active facts. `restart_required` compares desired with
active. `overrides` names environment-controlled fields whose underlying saved
values must be preserved. The configuration fields are `enabled`, `port`,
`cert_file`, `key_file` and `sans`; paths refer to the server/container's file
system. Both paths empty select a persistent self-signed identity.

PUT replaces desired intent using a required node and revision guard:

```json
{"node_id":"addressed-node-id","revision":"9007199254740993","desired":{"enabled":true,"port":32443,"cert_file":"","key_file":"","sans":["localhost","127.0.0.1","::1","media1"]}}
```

`revision` is a canonical decimal u64 **string**, never a JSON number; the
node-local file retains an integer. Node/revision mismatch and attempted edits
to environment-controlled fields return named 409 conflicts. Overflow refuses
the save. Invalid intent or malformed/unknown JSON fields return sanitized
400 responses; bodies over 16 KiB return 413. Error text never repeats request
material. Every successful save increments the published revision, including a
save that leaves the same choices in place. Reload explicitly after a conflict;
never retry against another node automatically.

A save changes desired intent only and never restarts, provisions keys or
reloads the listener. Enabling validates existing material read-only; first
generated enable defers identity creation to startup. Disabling does not open
obsolete identity paths. Failure before publication leaves revision and intent
unchanged. Publication followed by failed directory sync is a committed success
with `durability_confirmed: false`; the new revision is current, and the UI
warns that crash durability is unconfirmed. Normal saves return true. The last
observed outcome remains on GET for this process, including when the original
HTTP waiter disconnected. Such cancellation cannot interrupt adoption after
publication.

GET `/api/v1/system/https/certificate` returns an attachment named
`plurx-https-certificate.pem`, `Content-Type: application/x-pem-file` and
`Cache-Control: no-store`. It derives only CERTIFICATE blocks from the active
loaded chain, never the managed private bundle; inactive HTTPS returns 404.
The JSON facts include mode, leaf DER SHA-256 fingerprint, SANs and expiry.
Trust installation remains an explicit client operation; downloading the chain
or displaying a URL does not establish browser or device trust.

### 5.3 `POST /api/v1/system/storage`

`?sustained=<seconds>` adds continuous reading per mount on top of the quick
probe, clamped to `0..=120`, because a diagnostic that can be told to read for
an hour is a denial-of-service with a nice UI. The call is synchronous and
returns the freshly measured report; an immediate 200 carrying the old figures
would be worse than a slow one. It is a POST precisely so that reading the
last numbers through `GET /api/v1/system` is never the thing that goes and
takes new ones.

### 5.3a The tone-map census — `/api/v1/system/tone-map/census`

An operator-run measurement of every GPU tone-map graph this node can pair
with its encoder, against the CPU chain, on authored PQ signals
([TONE-MAP-CENSUS.md](streaming/TONE-MAP-CENSUS.md)). It never runs on its own.

`POST` queues a run and answers `202` with the census object at once; `409`
while one is already queued or running. The run takes a **background**
hardware permit, so it waits while any viewer holds or wants the hardware and
yields (kills its ffmpeg, releases the permit) the moment a live start
arrives. `POST …/stop` stops it the same way. `GET` returns the object below;
`GET /api/v1/system` carries the same object as `tone_map.census`.

| Field | Meaning |
|---|---|
| `state` | `idle` · `queued` · `running` · `finished` · `yielded` (gave the hardware to playback — not a failure) · `stopped` · `failed` |
| `step`, `candidate` | What a queued or running census is doing, and which graph |
| `reason` | Why it failed, stopped or yielded |
| `since` | Unix ms of the last state change |
| `key` | `ffmpeg_version`, `encoder_family`, `gpu_device` — results are stored and shown per key |
| `result` | The stored result for `key`, or `null`: `signals` (name, `max_cll`, `max_fall`), `baseline` per signal (`brightest_block_luma`, `noise_floor`, `still`), `noise_floor_zero`, and `candidates[]` each with `pipeline`, `label`, `selected` and per-signal `started`, `reason`, `distance` (`max` and `p95`, each `[Y, U, V]` in 8-bit levels of 16 × 9 block means), `brightest_block_luma`, `still` |

`GET …/stills/{name}` serves `image/png` for a `still` the current result
names, and `404` for any other name.

### 5.4 `GET /api/v1/system/logs`

`?level=` (default `trace`), `?limit=` (default 500, capped at 2000),
`?scope=cluster` to read the isolated membership and Raft ring instead of the
general one — two rings, so replication chatter cannot evict playback
diagnostics. `?scope=sharing` reads a copy of every shared-library event
(host setup, connection checks, Tailscale shares, pairing), kept so playback
chatter cannot evict a connection failure; those events also stay in the
general ring. Entries are `{ts_ms, level, target, message}`, oldest first.

### 5.5 `POST /api/v1/client-log`

Any signed-in user. It exists because when a browser refuses a stream — Safari
rejecting a codec, a file it will not progressive-play — nothing runs
server-side to fail, so the admin log stays empty and the failure is invisible
unless someone opens dev tools.

**It always returns 204**, including when the report is dropped: the client is
reporting, not asking, and an error response would only give it something new
to report about. Two-tier token buckets bound the pressure — 240 per user per
minute, 1000 node-wide, at most 4096 per-user buckets. The global bucket is
what stops a browser erroring in a loop from erasing the 2000-line log ring in
seconds, destroying exactly the history an operator opened the page to read.
Dropped reports are counted and the gap is reported on the next admitted line.
A poisoned limiter mutex fails *open*, because a lock bug must not silence
diagnostics.

`event` is one of `playback_failed`, `stream_rejected`, `hls_fatal`, `stall`,
`stall_end`, `stall_recovery`, or `frame_drop`. A `frame_drop` report may carry
the bounded, typed version 1 `frame_drop` object retained in playback-event
`extra.frame_drop`; see the [recorder contract](clients/FRAME-DROP-RECORDER.md)
for numeric columns, retention, admin retrieval and attribution limits.
`stall_end` closes a `stall` that was reported
while it was still going (the web's persistent wait): its `ms` is the time
after that report, and it adds to `plurx_stalled_seconds_total` without
counting a second stall. `decode_hw` is an optional hardware observation for
clients that can identify their active decoder. The web player leaves it
`null`: MediaCapabilities predicts efficiency, not the decoder currently
running. Its separate nullable `decode_supported`, `decode_smooth`, and
`decode_power_efficient` fields describe the browser's prediction for the
evidenced delivered stream. A false efficiency prediction does not prove
software decoding, and missing output facts leave the prediction unknown.

### 5.6 Activity

`GET /api/v1/activity` returns a flat array; empty means idle. Each element is
`{kind, label, detail, percent}`, where `kind` is one of `scan`, `enrich`,
`stream`, `live_tv`, `produce`, `offline_prepare`, `offline_send`, `trakt`,
`cluster_degraded`. On a clustered node the local read and the bounded peer
round run concurrently, so a healthy peer adds no sequential wait; when peers
do not answer, a `cluster_degraded` entry is inserted first, naming up to
three missing nodes and counting the rest.

`GET /api/v1/activity/detail` is readable by any user — it is their household
server — but three parts of the payload are admin-gated and the four stop
actions are admin-only. `clustered` identifies whether this response covers
cluster activity; a standalone server reports `false`. A single responding
node does not make a configured cluster standalone. `node_hostnames` is present
for a clustered admin
**even when empty**, deliberately: the field's presence answers "may this
reader see machine names", and making an empty roster look identical to a
refused one would leave the gate untestable from the wire. `analysis` is
likewise admin-only, and degrades to `{"available": false, "enabled": <bool>}`
rather than failing the request. `processes` is admin-only too: every child
process this node is running, each with its priority class (`realtime` when a
viewer or a recording waits on it, `background` otherwise), its purpose, the
program, the requested and kernel-reported `nice` / I/O / `oom_score_adj`,
whether the class was applied, and whether it can be stopped. It lists this
node's children only, not its peers'.

Each process also carries `resources`: tagged identity-bound cumulative leader
CPU nanoseconds/resident bytes, CPU ns per wall second, sample age and explicit
incomplete-tree Unknown. A readable leader counter is not a graph-total,
playable-output or spare-capacity claim. Samples share a one-second per-child
cache; unavailable counters, pid reuse and stale windows never become zero.
Optional `resource_graph` associates actual managed helper/encoder registrations
within this daemon. It is diagnostic-only, not a serialized permit, graph-total
measurement, descendant-closure proof or release receipt. An absent grouping is
unknown; task-local association does not implicitly propagate to spawned tasks.

Analysis progress may include paired `durable_job_id` and `durable_fence`
fields for an explicitly correlated execution attempt. Job summaries include
`fence`, the monotonic attempt number, and `library_id` for library work,
without claim or boot tokens. Activity uses the library identity to show a
queued job's local path-readiness error from its scan status. A stage
belongs to the job only while ID, fence and owner match, the lease is still
live, and the observation is fresh. Old peers omit the correlation fields.
Media probes report stage and elapsed time; they do not measure byte progress
or ETA.

The admin-only `workers` map is keyed by node id. Each observation contains
`observed_at_ms`, `heavy_limit`, `heavy_in_use`, `heavy_available`,
optional `probe_batch_limit` (one or two probes within one heavy admission),
`accepting_work`, `hardware_used`, `hardware_limit`, `software_used`,
`software_limit`, `child_count` and up to 32 bounded child-purpose strings in
`children`. Software counts are reserved threads. Availability is an
instantaneous admission observation, not a guarantee for a particular job.
Older or unavailable peers have no entry. The signed internal Activity
snapshot carries this optional projection within its existing byte bound;
ordinary household responses do not expose it.

Detailed Activity and its signed peer snapshot can include
`live_tv[].output_service`. The object carries `generation`, `phase`
(`input_paced`), `committed_segment_bytes` and `sample_age_ms`. The
original producer counts each complete, verified segment when it first
enters an accepted playlist. The sample age includes time in the peer
cache. Older peers and rows without a current sample can omit the object.
Output follows the live input, so encoder capacity remains unknown.

`GET /api/v1/cluster/jobs` additionally returns `active_jobs` independently of
the selected queue filter: up to 100 running and 100 cancelling assignments,
with the same labels and observation fields as `jobs`. `active_truncated`
indicates more assignments exist. Lease expiration must still be checked;
a durable running row does not prove a physical worker is alive.

The same response includes `processing: {window_ms: 300000, nodes:
[{node_id, succeeded, failed}]}` across all filters. Each row counts terminal
worker attempts with a finish time in the five minutes ending at
`observed_at_ms` (start exclusive, end inclusive). Sum the node counts for
the cluster total and divide by five for jobs per minute. Nodes with zero
qualifying attempts have no row. Yields, retries, cancellations and expired
leases are excluded. Counts come from retained attempt history and are lower
bounds if queue maintenance pruned records inside the window.

Each job-count group includes `overdue_manual`. For queued library scans and
metadata refreshes this counts jobs with a pending manual or targeted request
that is at least five minutes old and whose job has been due for dispatch
for at least five minutes. Joining an older scheduled job starts the clock at
the time of the manual request. Other groups report zero.

Admin Activity source-holder rows include the original reader's
`origin_node_id` and, for retained durable jobs, `origin_job_kind` and
`origin_job_state`. A succeeded job can still have a reader awaiting recovery.
`plurx_background_source_recovery_pending` counts distinct background readers
that still occupy shared capacity after authority expired; the metrics sampler
also logs a warning while recovery is pending.

`DELETE /api/v1/activity/processes/{pid}` kills one listed child through the
pidfd taken when it was started, so a pid the kernel has since reused for an
unrelated process cannot be signalled: `404` for a pid the list does not
hold, `409` where no pidfd exists (non-Linux, or a kernel without
`pidfd_open`). The child's owner sees an ordinary exit and handles it as it
handles a crashed encoder or a failed probe.

`DELETE /api/v1/activity/producer` stops the producer **after the current
title**, not mid-encode, because the producer resumes from published segment
boundaries: a clean stop keeps the part already made and a kill throws it
away.
A copy or encoded output preparation is different: Stop **cancels** the job
running on the node that answers the request. It does not reach a preparation
running on a peer, and the next play of that title may queue it again.
`POST /api/v1/activity/producer/stop` with `{node_id}` does the same on the
named node, so a peer's pass is stopped where it runs.
`POST /api/v1/activity/producer/skip` abandons only the current title (an
encode ends at once and its job is cancelled) and the pass continues.

The admin view of `/api/v1/activity/detail` carries `retained_output`: one row
per rolling output this node is collecting, holding or releasing (`nonce`,
`file_id`, `title`, `bytes`, `state` — `collecting`, `retained`,
`releasing` — and `attached`), plus `retained_output_node`. The list
is this node's only; each peer's own list is under `nodes` (see "Activity
controls").
`DELETE /api/v1/activity/retained/{nonce}` abandons a collecting artifact or
releases a retained one: `200 {"ok": true}` on success (the collector deletes
it on its next tick), `400` for a nonce that is not a UUID, `404` for one this
node does not hold, `409` while a session is reading the published artifact.

### Activity controls

Every control names the node that runs the work; the page takes the node
from the row. A control for another node is carried there over the signed
`/_internal/v1/activity-control` exchange and runs that node's own local
stop, so the answer (status, `code`, `message`) is that node's. Errors are
always `{code, message}`: `node_not_found` (404) for a node that is not a
member, `node_unavailable` (503) when it cannot be reached or did not answer,
`not_found` (404) when the work has already ended, `bad_request` (400) for a
stop id of the wrong kind.

Stream stop ids come from the detail response. Every `deliveries[]` row
carries `stop_kind` and `stop_id`: `session` rows stop by their one-way
`session_id`; `direct` rows (direct play and progressive remux) by a one-way
`direct-<sha256>` or `remux-<sha256>` handle. A direct stop ends the bytes in
flight (the body ends short of its length) and, when the client sent a
playback id, answers the same player's further requests with
`410 playback_stopped` for ten minutes (a play without one is keyed by its
file, which a later play shares, so it is not refused); a remux stop
kills its ffmpeg and ends the response. `live_tv[]` rows carry `stop_id`
(`live-<sha256>` of the session capability, never the capability), stopped
with `kind: "live"` on the row's `owner_node_id`. `kind: "shared"` takes a
`source-s-…` or `receiver-s-…` stop id from `source_processed[]` /
`receiver_processed[]`, or the `source-s-…` id of a `shared` row below.

A stream this server serves over a share is one `deliveries[]` row, whether it
is an HLS session, a growing copy or a direct play. Its `user` and `title` are
the fixed words `Shared viewer` and `Shared playback`. For an admin the row
adds `shared`: `title`, `recipient_name` (the receiving server, as the share
names it), `viewer` (a short one-way code that is the same for every stream one
person opens through that share; the receiving server sends no name),
`library` when known, `open` (`false` once a direct play or growing copy has
been quiet for a minute; `idle_seconds` says how long), `upgrade` (the reason,
when it is a processed upgrade) and `stop_id`, with `stop_kind: "shared"`. A
household member's shared rows carry no `shared` and no stop handle, and their
`file_id` and `item_id` are `0`, in `sessions[]` too. Growing copies and direct
plays carry no byte count, position or device.

For an admin the detail response also carries `local_node_id`,
`leader_node_id` (the roster's current leader, for display; null when
unclustered or unknown) and `nodes`: one object per node keyed by node id,
the answering node and every peer whose snapshot carried it, each
`{processes, retained_output, producing, offline, scans}` in the same row
shapes as the top-level lists. A household member's response omits all
three. `producing` (top level and per node) gains `node_id`. A node's object
also has `output_room_bytes`, the most one queued output preparation may
reserve there now, unless the node cannot say or is building one. Peers bound
these lists to 64 rows each and 64 KiB together.

`GET /api/v1/activity` adds `{kind: "background_jobs", label: "N background
jobs running"}` when the durable queue has running jobs anywhere in the
cluster.

`deliveries[]` rows carry `client` (the player's device from its User-Agent,
one of `Apple TV`, `iPhone`, `iPad`, `Mac`, `Android TV`, `Android`, `Web`;
absent when unknown). Direct and remux rows take it from each media request;
HLS rows (VOD copy and transcode, and rolling sessions) take it from the
session create's request, on the node that holds the session — a session
another node runs for a peer's create, and one opened without a viewer
request, have none. A peer's value outside the list is dropped. Live TV rows do
not carry it. Direct and remux rows also carry `position_ms` with
`position_age_ms` (the last progress beat's absolute position and how old it
is; absent before a beat and once the beat is over 60 s old). HLS rows report
position through their session instead.

---

## 6. Libraries, scanning and browsing

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/libraries` | bearer | Every library |
| POST | `/api/v1/libraries` | admin | Creates a library, then scans it |
| PUT | `/api/v1/libraries/{id}` | admin | Replaces name/kind/paths/anime, then scans |
| DELETE | `/api/v1/libraries/{id}` | admin | Deletes the library |
| PUT | `/api/v1/libraries/{id}/schedule` | admin | Sets automatic intervals without scanning |
| POST | `/api/v1/libraries/{id}/scan` | admin | Starts a background scan |
| POST | `/api/v1/libraries/{id}/files` | admin | Index one existing server-side file under this library |
| GET | `/api/v1/libraries/{id}/files/requests/{request_id}` | admin | Read the result of an Add File request |
| GET | `/api/v1/libraries/{id}/identity-repairs/duplicates` | admin | Lists shows that look like one series, and whether each group can be combined (§6.6) |
| POST | `/api/v1/libraries/{id}/identity-repairs/preview` | admin | Builds one bounded, catalogue-only duplicate-show repair preview |
| GET | `/api/v1/libraries/{id}/identity-repairs/{plan_id}` | admin who created the preview | Reads the node-local preview/apply status |
| POST | `/api/v1/libraries/{id}/identity-repairs/{plan_id}/apply` | admin who created the preview | Applies the exact fingerprinted plan under the library scan lease |
| POST | `/api/v1/libraries/{id}/refresh` | admin | Scans **and** forces metadata re-fetch |
| POST | `/api/v1/libraries/{id}/root-identity/reset` | admin | Forgets the root fingerprint so replaced storage can re-establish |
| GET | `/api/v1/libraries/{id}/items` | bearer | Paged, sorted, optionally genre-filtered grid |
| POST | `/api/v1/scan` | scoped key: `scan:trigger` | "Index exactly this path", for another application; also the `probe_paths` connection test |
| GET | `/api/v1/scan/requests/{id}` | scoped key: `status:read`, or the creating `scan:trigger` key | Polls one targeted-scan request |
| GET | `/api/v1/items/{id}` | bearer | Item detail: item, ancestors, children, files, editions, reading. Each video file carries its Dolby Vision record (`dv_profile`, `dv_level`, `dv_bl_compat_id`, `dv_el_present`, and `dv_el_kind` `fel`/`mel` once the complete-title scan found it), `dv_facts` (those facts as the one line every client shows as sent, e.g. "Profile 7 · FEL · full enhancement layer · level 6 · HDR10 base"), and `dv_levels` once the levels pass has read the title: `{levels, unknown, cm_version}` — every extension-metadata level number seen in an RPU, the subset Cinema keeps verbatim because it has no reading for it (an unknown number such as 15 or 18, or an extended L11), and `"2.9"`/`"4.0"`; numbers only, never named. How a version plays on the caller's own device is `POST /files/{id}/picture`; the item route no longer lists every signed-in device |
| PATCH | `/api/v1/items/{id}` | admin | Hand-edits metadata — **home libraries only** |
| GET | `/api/v1/items/{id}/fix-match` | admin | Look up TMDB candidates for a movie or series |
| POST | `/api/v1/items/{id}/fix-match` | admin | Apply a verified TMDB match to a movie or series |
| POST | `/api/v1/items/{id}/reanalyze` | admin | Re-runs ffprobe over every file on the item |
| POST | `/api/v1/items/{id}/m7/reevaluate` | admin | Clears eligible settled M7 outcomes for the idle sweep. Returns 409 without M7 configuration. |
| POST | `/api/v1/items/{id}/refresh-artwork` | admin | Forces an artwork re-fetch for the item and its ancestors |
| GET | `/api/v1/items/{id}/photo` | bearer | Original photo bytes with range support, or the thumbnail |
| GET | `/api/v1/hubs` | bearer | Home rows: continue watching, next up, recently added |
| GET | `/api/v1/home/previews` | bearer | Per-library recent preview in one bounded read |
| GET | `/api/v1/search` | bearer | Local full-text search across titles, overview, genres, tags and fresh classification labels |
| GET | `/api/v1/search/related` | bearer | Optional embedded-model suggestions for `q`; returns `results` and node-local `semantic` status |
| GET, PUT | `/api/v1/search/settings` | bearer for GET; admin for PUT | GET returns `semantic_enabled`, classification progress and semantic status. PUT accepts `{ "semantic_enabled": true }`; readiness remains advisory |
| GET, PUT | `/api/v1/items/{id}/classification` | bearer for GET; admin for PUT | GET returns the classification record and `pending`. PUT accepts `expected_revision`, `include` and `exclude` label arrays; returns the new revision or 409 on concurrent metadata/correction changes |
| GET | `/api/v1/images/{filename}` | bearer | Cached artwork, materialized from a peer on miss |
| GET | `/api/v1/files/{id}/chapters/{index}/thumb` | bearer | One 320 px JPEG for the chapter at `index` (zero-based, the item detail's `chapters` order), made by one bounded ffmpeg seek on first request and kept under the runtime cache; `ETag` + `If-None-Match`; 404 when the `chapter_thumbnails` setting is off or the frame could not be made, 503 + `Retry-After` when no extraction slot or CPU thread is free or a viewer needs the thread |
| GET | `/api/v1/files/{id}/scrub-previews` | bearer or file-scoped handoff | How a position maps to a preview tile, and how many tiles exist (below). Always 200 for a known file; `ready_tiles: 0` when there are none or the setting is off |
| GET | `/api/v1/files/{id}/scrub-previews/{generation}/{sheet}` | bearer or file-scoped handoff | One JPEG sheet of tiles. 404 for another generation or a sheet that has not been made |

### 6.1 Listing a library

`GET /api/v1/libraries/{id}/items` takes:

| Param | Default | Bounds |
|---|---|---|
| `sort` | `title` | `title` · `added` · `year` · `resolution` · `recorded`; an unrecognized value silently falls back to `title` |
| `offset` | `0` | negatives clamp to 0; no upper bound |
| `limit` | `60` | clamped to `1..=200` |
| `facts` | absent | only the literal `1` turns on the per-item `media` block |
| `genre` | absent | trimmed; matched `COLLATE NOCASE` against the stored genres array. An unknown genre is an empty page, not an error |
| `presence` | `disk` | `disk` (what plays now) · `offloaded` · `everything`; anything else is `400`. Offload (INTEGRATION §1.11) keeps a title whose files Curator deleted, flagged `offloaded: true` on its item (a show or season is flagged only when every leaf is) with `rollup.offloaded` counting a partial offload. A show with some offloaded episodes is listed under both `disk` and `offloaded`. Search ignores `presence` and always includes offloaded titles, flagged; Continue Watching and the Plex/Jellyfin surfaces never list them; Next Up stops at an offloaded next episode and returns it flagged |

The response is `{items, total, offset, limit}`, where `offset` and `limit`
echo the *clamped* values and `total` is computed with the same genre clause
as the page, so paging never drifts into empty screens. Every per-row
decoration — watch state, resolution, `media` facts, child counts, and the
`{leaves, watched}` rollup on shows, seasons and folders — is a page-wide
batched query, never an N+1.

**Ordering is total: every sort ends in `id`** — `id DESC` for `added`, which
already had it, and `id ASC` for the other four. The visible key is not
unique: three items can all reduce to the sort title `harbor lights`, two can
share a year, and a whole library can share "no capture date". Without a
unique final key SQLite may return tied rows in a different order for each
request, and a client paging by `offset` then reads two adjacent pages of two
different orderings — showing one item twice and never showing its neighbour.

Each row carries `sort_title`, the server's own key: the title lowercased with
a leading `the `, `a ` or `an ` removed when something remains (folders keep
their raw name, because a directory called "The Lake House 2021" is a place,
not a work). It is there so a native client merging several libraries into one
grid can merge on the key the server sorted by instead of re-deriving it in
its own language. **Compare it as UTF-8 bytes** — that is SQLite's BINARY
collation — and not with a locale-aware or case-insensitive compare, which
disagrees with the server on accented and non-Latin titles.

`resolution` is a size class, not a pixel count: the greatest standard height
(2160, 1440, 1080, 720, 480, or the short edge below that) among the item's
files. Both edges decide it, so a 3840×1600 film is `2160`. `media.height` is
the same number. A client labels it and never needs the width; the exact raster
is `width` and `height` on each file.

`resolution` is carried by movies and home videos only, and the `resolution`
sort ranks every other kind at -1 — the value a merging client reads from an
absent `resolution`. That includes a root-level photo in a Home library, which
is probed and has a real file height: it sorts with the rows that have no
resolution, not by its pixel count, so the key each row carries is the key the
server sorted it by.
`tests/contracts/library-sort-cases.json` pins this order for the server and
for every client that merges.

`GET /api/v1/search` takes `q` and the same `limit` clamp, and returns
`{results}` alone — no `total`, no paging. The query is split on every
non-alphanumeric character, lowercased, quoted per token, and the **last**
token gets a `*` prefix operator so typing is incremental. A query with no
alphanumeric characters returns an empty array with 200.

### 6.2 The item detail — the client contract

`GET /api/v1/items/{id}` returns `{item, ancestors, children, files,
editions, reading}`. `ancestors` is the parent chain outermost first, capped
at 16 hops as an anti-cycle backstop. `editions` lists other text and audio
editions sharing a *proven* `book_work_id` — title and author never populate
it. `reading` is non-null only for a book whose saved locator still matches
the current file revision.

Three per-file fields are the shared contract every first-party client renders
its detail screen from:

```jsonc
"audio_streams": [
  { "index": 1,          // index among AUDIO streams (ffmpeg a:{n}), not global
    "codec": "truehd", "channels": 8,
    "language": "eng", "title": "Atmos", "default": true,
    "sample_entry": "mlpa",            // ISO-BMFF files only; absent otherwise
    "object_audio": "truehd_atmos" }   // absent when the probe did not say
],
"subtitle_streams": [
  { "index": 2, "codec": "subrip", "language": "eng", "title": "English",
    "default": true, "forced": false,
    "hearing_impaired": false }        // absent in older probe rows
],
"playback_defaults": {
  "audio":    { "selected_index": 1, "preferred_language": "eng",
                "preferred_language_status": "selected" },
  "subtitle": { "selected_index": 2, "preferred_language": "eng",
                "preferred_language_status": "selected" }
}
```

`audio_streams[].sample_entry` is the four-character sample-entry label an
MP4/MOV track is stored under, exactly as the container spells it (`mp4a`,
`ac-3`, `ec-3`, `fLaC`). It is the container's claim; `codec` is what the
probe found in the samples. The key is absent for every other container and
for rows whose label was never recorded, and absent means unknown, never
"matches". The two can disagree: `"codec": "eac3"` with `"sample_entry":
"ac-3"` is a Dolby Digital Plus track labelled by its AC-3 core, and the server
never direct plays a file that holds one ([PLAYBACK.md](PLAYBACK.md)). A client may show the
label beside the codec; it must not derive a codec from it.

`audio_streams[].object_audio` says what object audio the probe found in the
stream: `truehd_atmos`, `eac3_joc` (Dolby Atmos in E-AC-3), `dts_x` or `none`.
Absent means unknown. A client marks Atmos or DTS:X from this field and never
from `title`, which is whatever the file's author typed. The decision's
`audio[]` tracks carry the same field, except from a shared server.

`preferred_language_status` is `selected` · `available` · `missing` ·
`unknown` · `no_tracks`. `available` is deliberately distinct from `selected`,
because the configured subtitle language can be present with subtitles off.
`unknown` means an untagged track
prevents the "missing" claim; `no_tracks` lets a detail screen say "no
subtitles" instead of guessing. `playback_defaults` is computed from the
stored stream rows plus one settings snapshot — never from a playback decision
and never from a live probe — so an unmounted file still reports its tracks.

Also per file: `availability` is `available` · `unavailable` · `unknown`,
with `availability_observed_at_ms` giving the Unix-millisecond time of the
observation, or `null` if no usable observation exists. A cached answer is
returned immediately for 15 seconds; up to 120 seconds it is returned while
a refresh starts. Older observations answer `unknown`. New probes share one
250 ms page budget, so a blocked mount cannot hold the item response.
The legacy `available` boolean is false only for `unavailable`; `unknown`
allows the client to attempt playback, where the source open makes the final
decision. `missing_path` is added **only for admins**, and only for an
observed `unavailable` file.
`part_offset_ms` is the running offset within a multi-file audiobook, whose
files are sorted in natural numeric order so `Part 2` precedes `Part 10`.
`vod_index_status` is `indexed` · `partial` · `pending` · `refused` ·
`unsupported`, with `vod_index_refusal` carrying the builder's reason —
absent when nothing has been attempted, which is what `pending` honestly
means.

`tests/contracts/native-api.json` is the shared wire fixture compiled into
both native clients and gating the Rust lane. It omits every field whose
serializer drops it and includes a `future_server_field` in `server`, so
clients must tolerate both absent-optional and unknown-extra keys.

### 6.3 The targeted-scan seam

Cinema's **Settings → Libraries → Add File** uses the admin route
`POST /api/v1/libraries/{id}/files` with `{"path":"/media/movies/Film.mkv"}`.
Supply an absolute path to an existing regular file in the selected library.
Cinema indexes that file in place and uses the library's normal naming rules.
The response is `202` with `status: "queued"` and `request_id`, or `200` with
`status: "scanned"` and a one-file report in `files`. A `placed` result
includes a top-level `item_id_text` for opening the resulting item. A
`skipped` or `missing` result means Cinema did not index the file. Poll
`GET /api/v1/libraries/{id}/files/requests/{request_id}` for the same result.
The optional `wait_ms` query parameter limits how long to wait for completion.

`POST /api/v1/scan` is how Curator says "index exactly this path". It is
deliberately **not** under `/libraries/{id}`: the caller knows a filesystem
path, not a Cinema library id, and Cinema resolving it is one less thing for two
applications to keep in sync. The seam's contract is
[PIPELINE-CONTRACT.md](features/PIPELINE-CONTRACT.md) §4–§5; this section is
the wire as built.

```jsonc
{ "path": "/media/tv/Show/Season 01",   // must be ABSOLUTE; absent only with probe_paths
  "ids":  { "tmdb": 1234, "imdb": "tt0001234" },
  "hint": "movie" | "episode" | "season" | "book",
  "series": { "tmdb": 5678 },           // the SHOW's id, for episodes
  "book": { "title", "author", "medium", "work_id", "edition_id",
            "cover_url" },              // Books libraries only
  "correlation_id": "…", "source": "…",
  "request_key": "t-42-a3f9/1/9c2e/1",  // idempotency key, attempt suffix last
  "wait_ms": 10000,                     // hold the answer up to this long; cap 15000
  "expected_files": [{ "path": "…/Show.S01E01.mkv", "bytes": 8123456789,
                       "mtime_ns": 1794076138123456789 }],   // at most 64
  "removed_paths": ["…/Old Folder/Show.S01E01.mkv"],         // at most 64; probe-only
  "probe_only": false,                  // true: record expected_files, walk nothing
  "probe_paths": ["/media/tv", "/media/movies"] }           // connection test, no path
```

`path` must be absolute, because the caller and plurx may not share a working
directory. `hint` is advisory — the library's own kind decides how a file is
parsed, and the hint only picks which item an id applies to. `series` exists
because an episode's own tmdb id does not identify its series. `series.tmdb`
must be positive and is applied only after the episode has been placed and its
show root resolved. An unset show accepts the first hint; the same value is
idempotent; a different known value is kept and the successful scan's
`report.problems` names the show and both IDs. Item-level `ids.tmdb` is never
used as a fallback show ID for an episode or season request.
`correlation_id` is echoed and logged, so one grep reconstructs a transfer
across every application it passed through.

**Idempotency.** A `request_key` the same API key already used returns *that*
request — the same `request_id`, and its result once it has one — so a lost
response never becomes a second scan. A key with a new attempt suffix is a new
request. Keys belong to the API key that created them: another key's identical
`request_key` is its own request. A concurrent identical POST loses inside the
admission transaction and is answered with the winner.

**Expected files.** Each `expected_files` path is probed whatever its size and
whole-second mtime say — the catalogue's cache cannot tell a same-path
replacement with equal size from the file it replaced — and reported once the
scan finishes, in `files`, as `placed {item_id, file_id, bytes, mtime_ns}`
(from a fresh `stat`, mtime in nanoseconds), `skipped {reason}` or `missing`.
Expected paths outside the requested directory or library, and paths containing
a symlink below the configured root, are skipped without probing their targets.
Existing and missing out-of-scope paths receive the same skip reason.
Other files under `path` are scanned as before — unless the request names
removed paths.

**Removed paths.** `removed_paths` lists files, or emptied-and-removed folders,
under `path` that no longer exist (a Curator Re-match moved them). Such a
request is **probe-only**, as is any request sending `"probe_only": true`:
plurx looks at exactly its `expected_files` and `removed_paths`, walks nothing
else under `path` (which may be a library root, as the common parent of old and
new folders), reconciles nothing else and admits no full scan. A probe-only
request is its own job and never shares a pass with one that did not send the
flag. When `path` itself no longer exists the request is scoped to its nearest
existing ancestor under the root. After the expected files are placed, each
removed path is reported in `files` as `gone {item_id, item_ids, item_removed}`
(absent; its file records — for a folder, every file catalogued below it —
removed, and the items too when that left them with no files), `unknown`
(absent, never catalogued), `present {reason}` (nothing removed; `reason` is
`exists`, `symlink_in_chain`, `case_variant` or `reappeared_before_removal`),
`retained {item_id, code, retryable, reason}` (absent, but the record was
kept) or `skipped` (outside the request path or library). `retained.code` is
one of `root_identity_unset` (retryable), `root_identity_mismatch`,
`root_identity_unavailable` (retryable), `prune_bound`, `record_kept`
(retryable), `expected_not_placed` (retryable) or `chain_unreadable`
(retryable); `retryable` is true when sending the same removal again later can
succeed without anyone changing anything. Nothing is removed while an expected
file of the same request is not `placed`. Removal is the full scan's reconcile
step bounded to those files, under the library's mutation fence and root
identity check. A missing removed path is not `path_unreadable`: plurx `lstat`s
from the root down and treats `ENOENT`/`ENOTDIR` as absence; any other error on
that chain, a root that cannot be listed or lists nothing and is not a mount
point of its own, or a deepest existing folder on a different filesystem than
the root, fails the whole request as `503 path_unreadable` before anything is
placed or removed. [INTEGRATION.md](INTEGRATION.md) §1.10 has the wire, how
Curator reads each state, and the mixed-cluster deploy order (every cinema node
before Curator sends `removed_paths`).

**Offloaded paths.** `offloaded_paths` is `removed_paths` for Offload: Curator
deleted the files to free disk and wants the title kept. The request is
probe-only and each path is reported like a removed path, except that a path
whose files were removed is `offloaded {item_id, item_ids, offloaded_items}` and
its items stay, flagged `offloaded` once they have no files left. `retained.code`
adds `root_empty` (not retryable): the folder was emptied by the offload and
sits on its parent's filesystem. The connection test's `features` lists
`offload`. [INTEGRATION.md](INTEGRATION.md) §1.11 has the deploy order.

**Containment is lexical first.** The request path, with `.` and `..` resolved
and no symlink followed, is matched component-wise against every configured
root, **longest root wins** — so `/media` and `/media/kids` resolve to the more
specific library, and `/data` never matches `/database`. Under no root (or a
symlink that resolves out of its root) is a permanent 422 that names every
root; under a root that cannot be read right now — an unmounted share, an empty
mount point, `ENOTCONN`, `EIO`, or the path missing beneath it — is a transient
503 with `Retry-After: 60`:

```json
{ "code": "path_outside_roots", "error": "path is not under any library root",
  "path": "/downloads/x", "roots": ["/media/movies", "/media/tv"] }
{ "code": "path_unreadable", "error": "library root could not be read: …",
  "path": "/media/tv/Show", "root": "/media/tv", "retry_after_s": 60 }
```

| Status | Meaning |
|---|---|
| 200 `{"status":"scanned", "request_id", "report", "items", "files", …}` | The request finished — within `wait_ms`, or before the handler re-read it, or it is a replay of a finished `request_key` |
| 202 `{"status":"queued", "request_id", …}` | Durably accepted for an eligible cluster worker. Requests survive process restart; same-path requests share a scan while retaining each caller’s hints and result |
| 200 `{"features", "roots", "visible", "missing", "outside_roots"}` | `probe_paths` with no `path`: which roots plurx can see, and in `features` the optional contract features this build implements (`["removed_paths", "probe_only", "offload"]`, plus `"binge"` while every node in the cluster advertises binge plans and the Curator webhook is set). Only a configured root or a path under one is looked at; a symlink beneath the root is found with `lstat` and listed as `outside_roots` without being followed; anything else is `outside_roots`. Nothing is scanned or queued |
| 400 | Relative path, a `removed_paths` entry that is relative, not under `path`, or over the limits, nonpositive `series.tmdb`, invalid `book` fields, a malformed `request_key` or `expected_files`, `{"code":"path_required"}` (neither `path` nor `probe_paths`), or `{"code":"probe_paths_with_path"}` (both) |
| 500 `{"code":"scan_failed", "status":"failed", "request_id", "error"}` | The request (or the finished request a replayed `request_key` names) failed for a reason other than an unreadable root; the same `request_id` the record carries |
| 500 `{"code":"cancelled", "status":"failed", "request_id", "error"}` | The same failed shape for a request whose job was cancelled (Activity's Cancel); send a new attempt |
| 422 `path_outside_roots` | Path under no library root — permanent |
| 503 `path_unreadable` | Path under a root that cannot be read now — retry after 60 s. Also the answer when a waited-for or replayed request failed because its root dropped mid-scan; then it also carries `request_id` and `status: failed` |
| 503 (`error` only) | The durable queue refused the request (full, or the same request is cancelling) |

**The targeted job.** Targeted requests run as their own job, dedupe key
`library:targeted:{library_id}`, separate from the library's full scan. It is
claimed first among library work and with a probe admission — no heavy-lane
permit, so a busy GPU or a running title scan never delays it, and playback
does not preempt it. It takes the same per-library mutation fence
(`scan:library:{id}`) as a full scan, so the two never run at once: beside a
running full scan (or metadata refresh) the request waits with `waiting_on:
full_scan:<library>`; its retry is due a quarter second after the refusal, and
the holder's release wakes the releasing node's library loop, which claims it
at once — any other node within its next idle poll (no preemption). Fragment
index, Dolby Vision title scan and cache work for what it places still queue on
the heavy lane. The job keeps the `library_scan` kind with its own payload
generation (`library-targeted-v1`; whole-library work is `library-work-v1`),
so older nodes in a rolling upgrade decode it and leave it alone — and any
logic keyed on the `library_scan` kind must check the generation too. One
consequence of its priority: on a node that keeps receiving imports, a
scheduled full scan of the same library can stay queued behind them; the
contract allows it.

The id hints ride *on* the queued request so the drained job applies them
later; an endpoint that applied them itself would drop them for every request
that arrived while a scan was running. Repeated files in one request apply a
series hint once per resolved show. A series-ID conflict does not fail or roll
back playable placement; it is a bounded diagnostic and never overwrites the
known provider ID. Every call increments the integration
notification counter *before* path resolution, so a request rejected for a
path-mapping mistake still proves the caller reached Cinema with a working key;
a `probe_paths` test counts there too and never as a scan.

`GET /api/v1/scan/requests/{id}` returns the record. A `status:read` key reads
any request; a `scan:trigger` key reads the requests it created and gets 403
for any other id — including one that does not exist, so a scan key cannot
probe which requests exist. `status` is `queued` · `running` · `done` · `failed`; `report` and
`items` appear at `done`, `error` on failure, with `code: "path_unreadable"`
when the root dropped mid-scan or `code: "cancelled"` when the request's job
was cancelled (a cancelled request is `failed`, never a status of its own). A request made through this route also carries
`waiting_on` — `full_scan:<library>` while a full scan or a metadata refresh of
the request's own library holds that library's fence, `root_unreadable:<path>`
while the claiming node cannot read a root, `queue_position:<n>` when it joined
a targeted pass already running with `n` requests ahead of it, empty once its
turn starts — and `files`, the per-file report above; their absence means a
request from before contract v2. A targeted request takes no background source
reader, so a scan of another library on the same storage does not hold it, and
the contract's `heavy_lane:<holder>` is never produced for it.
Request receipts and results persist for seven days. The recent list is bounded
to 256 records; an older record can still be read by ID until its receipt
expires. A library admits at most 256 pending requests; overload is an explicit
rejection before acceptance.

### 6.4 Root identity, and why a scan refuses to prune

Each library records a fingerprint: the SHA-256 of its sorted, canonicalized
root paths. Before a scan deletes rows for files it did not see, it checks
that fingerprint. On a mismatch — or on an existing library with no recorded
identity whose scan saw no media — vanished-file cleanup is **skipped** and
the scan reports a note instead. That is what stops an unmounted NAS or a
container path mix-up from wiping a library.

Removing a path from a library is not that case: it is configuration, not an
observation of the disk, so neither the identity check nor the prune bound
applies. The library's files that no remaining path covers — a path as
configured, normalised, or canonicalised on the scanning node — leave the
catalog with the items that leaves empty (a file a Dolby Vision conversion is
rewriting stays until the conversion ends). The scan `PUT /libraries/{id}`
queues does this once it has walked every path without an error: the walk
re-attaches media moved to a newly added path to its items first, so they
keep their identity and watch state, and a path it could not read keeps the
old entries until it can. Every complete scan makes the same removal, and a
scan that started before an edit removes nothing and records no identity —
the scan the edit queued covers the new paths.

`POST /api/v1/libraries/{id}/root-identity/reset` deletes that row so the next
scan can establish a new identity, for the case where an operator genuinely
replaced the storage. It returns `{"ok": true, "cleared": <bool>}`. It
authorizes no unbounded prune: establishment still requires a verified,
non-empty observation, and the independent prune bound still applies. The
fingerprint deliberately omits inode and device identity, because neither is
stable across voters for the same network export.

### 6.5 Side effects worth knowing

`POST /libraries` and `PUT /libraries/{id}` both trigger a background scan on
success. That is why the schedule has its own route: a settings page that
rescanned on every save would be a way to hammer a NAS by fiddling with a
dropdown. `PUT /libraries/{id}/schedule` takes
`{scan_interval_mins, refresh_interval_mins}`, where 0 turns a job off and any
positive value under **15** is a 400 — the loop ticks once a minute, and
scanning a real library every minute is a NAS denial-of-service with a
schedule attached.

`scan` and `refresh` both return `{"started": <bool>}`; `false` means the scan
lease was already held and this request did nothing. `refresh` is the
sledgehammer: it rescans *and* forces metadata re-enrichment for items already
matched, which is how season artwork gets backfilled onto older shows. Its
cost scales with library size and it re-hits the metadata providers.

### 6.6 Bounded show-identity repair

The identity-repair API is an administrator maintenance surface, not a feature
flag and not an automatic merge. Preview accepts 2–32 positive show IDs as
decimal strings, verifies that they form one complete exact-directory owner
set in one Shows library, and returns a deterministic mapping. Every new
catalogue, user and file ID in this response is a decimal string so IDs above
JavaScript's exact-integer range round-trip safely.

`GET …/identity-repairs/duplicates?limit=10&after=…` finds the groups to
preview. It reads the catalogue, not the disk, and changes nothing. A group
is either shows whose files share one series folder (`reason: "folder"`), or
shows with the same TMDB or IMDb ID that are not already such a group
(`"provider"`). A library root, or a folder of loose files that no show's name
matches, is not a series folder. Each group has `show_ids`, `shows` (title,
year, IDs, `folders`, `episodes`, `files`), a `status` of `ready` or
`blocked`, and `blockers` (`code`, first `detail`, `count`) from the same
planner a preview uses. Two are added by the list: `loose_in_library_root`,
and `changed_while_checking` when the shows kept changing during the check.
`limit` is clamped to `1..=25`, and a slow store may end a page sooner; `next`
is the `after` value of the following page, or null. The web app shows this under
**Settings › Libraries › Find duplicates**.

Preview is catalogue-only and reports `file_availability: "not_checked"`.
It keeps the show, season and episode rows carrying the complete known
provider IDs, preferring the existing parent and oldest row among equally
identified candidates. Disjoint episodes retain their IDs. Files retain
their versions. For each viewer, the repair copies progress when the surviving episode has none.
Different watch states for the same viewer on overlapping episodes block
the repair, even with `accept_watch_conflicts`: both entries keep their own
progress, and no merge is offered while they differ. Conflicting provider IDs, incompatible series years, episode
number mismatches, unsupported references and unrelated releases block
retirement. Flat aliases without a matching folder title require a common
verified provider ID on every selected show. A filename or folder alone
cannot authorize a repair across different directories.

Plans live on the originating node, belong to the requesting administrator,
expire after 15 minutes and occupy one of eight bounded cache slots.
Apply requires the returned 64-character fingerprint. It acquires
`scan:library:{id}`, compares the complete relevant preimage inside the fenced
transaction, performs all moves/copies/deletions atomically, and recognizes an
already-completed mapping after an uncertain response without repeating watch
merges. A restart or expiry loses the plan and requires a new preview.

Typed failures are `repair_too_large` (413), `repair_plan_expired` (410), and
409 responses for `repair_busy`, `repair_stale`, `repair_blocked`,
`watch_conflicts_unaccepted`, or `repair_wrong_node`. An ambiguous store result
is `repair_outcome_unknown` (503); read status on the origin node rather than
assuming the transaction did not commit. No endpoint in this API authorizes a
production catalogue repair by itself.

`PATCH /items/{id}` refuses with 400 unless the library kind is `home`: movie
and show items are owned by their metadata agent, and a hand edit would be
overwritten by the next refresh. Its fields are doubly optional — absent means
"leave alone", `null` means "clear".

**Fix Match** is an admin action for TMDB-backed movie and series entries.
`GET /api/v1/items/{id}/fix-match?query=Film&year=2021` returns up to eight
candidates with `tmdb_id`, `title`, and `year`. The year is optional.
`?tmdb_id=1234` looks up one candidate by ID. Apply the selection with
`POST /api/v1/items/{id}/fix-match` and a body such as
`{"tmdb_id":1234,"expected_tmdb_id":null}`. Set `expected_tmdb_id` to the ID
the item currently displays, or `null` for an unmatched item. A stale ID
returns 409. The item retains its file associations and watch history, and
the response includes the selected match and `metadata_needs_refresh`.

`POST /items/{id}/reanalyze` re-runs ffprobe over **every** file on the item,
not only the failed ones, synchronously, and returns
`{attempted, repaired, still_failing, gone, problems}`. One node at a time
holds the cluster's probe-repair lease, and only a node that may take
cluster-wide leases can run the pass. Each refusal is a typed 503 with a
`{code, message}` body:

| `code` | `Retry-After` | Meaning |
|---|---|---|
| `probe_repair_busy` | 30 | A probe repair is running, on another node named in `message` or on this one. |
| `probe_repair_interrupted` | 5 | This node lost the lease mid-pass. Files already re-probed stay published, so re-read the item before retrying. |
| `probe_repair_not_eligible` | 5 | This node cannot take cluster-wide leases right now: it is entering maintenance, cannot read committed membership, or has just been demoted. Retry, or send the request to another voter. A learner is refused earlier with `learner_route_ineligible`. |

`POST /items/{id}/m7/reevaluate` clears eligible settled M7 outcomes for the
item and returns the number cleared in `cleared`. Active evaluations and
legacy rate stops retain the evidence the idle title sweep needs. The sweep
reopens eligible titles under the running M7 identity while no other title work
waits. A server without an M7 experiment directory answers 409 with "M7 is not
configured on this server".

### 6.7 Images

`GET /api/v1/images/{filename}` takes a bare filename — no directories, no
traversal — and serves it `private, max-age=604800, immutable`. Seven days and
immutable means the URL itself must change when the bytes do, so every artwork
URL is built as `…?v={item.updated_at}`: the replicated item revision advances
on every artwork patch and makes an otherwise mutable filename a new cache
identity. The `?v=` value is a cache key only; the handler ignores it. There
supports `?size=original|w300|w500|w780`. Original requests preserve the stored
hero/backdrop bytes. A cold smaller variant returns the original with
`Cache-Control: private, max-age=0, must-revalidate` and
`X-Plurx-Artwork: original-fallback`, while recording one durable preparation
interest for this node. Published variants use strong digest ETags. Their
identity includes the source digest, width, format and renderer pipeline;
preparation uses spare capacity, and another node can hydrate verified bytes
instead of encoding them again.

On a local miss the node fetches from a reachable peer voter and atomically
materializes the file: 8 concurrent materializations process-wide, 3 peers
raced, a 3-second total budget. Exhausting that budget is
503 `artwork_response_capacity`; a filename absent everywhere is 404.

A movie or show in `GET /api/v1/items/{id}`, and in the `continue_watching` and
`recently_added` rows of `GET /api/v1/hubs`, may carry `logo`, a URL of the
same form for the title's own artwork logo: a PNG with transparency, which every
`size` keeps. The key is absent when there is none, on every other kind, and in
every other listing.

An episode has no backdrop of its own. In the rows of `GET /api/v1/hubs` and in
`GET /api/v1/search` it may carry `show_backdrop`, a URL of the same form for
its show's backdrop, for a page that features the episode full-width. The key
is absent when the show has none, on every other kind, and in every other
listing, including a search that names a tag (`tag:`); `backdrop` stays the
item's own.

`GET /api/v1/items/{id}/photo` serves the thumbnail for `?size=thumb` and the
original bytes with range support otherwise. When enrichment has not produced
a thumbnail yet it falls through to the original, because a real image beats a
broken one in a grid. Photos never touch the playback pipeline, and there is
no rotation or resize step: browsers honour EXIF orientation on `<img>`
natively.

---

**Scrub previews.** `GET /api/v1/files/{id}/scrub-previews` answers

```json
{"generation": "3f0c…16 hex", "interval_ms": 10000, "tile_width": 320,
 "tile_height": 180, "columns": 5, "rows": 5, "tile_count": 720,
 "ready_tiles": 720}
```

The tile of a position is `min(position_ms / interval_ms, tile_count - 1)`,
rounded down. It is on sheet `tile / (columns * rows)`, at column
`tile % columns` and row `(tile % (columns * rows)) / columns`. A tile at or
past `ready_tiles` has not been made: show the time alone. `generation` names
the file revision and the recipe, so a sheet's address never changes meaning;
sheets are `private, max-age=604800, immutable` with an `ETag`, the manifest is
`no-store`. Every sheet is a full
grid; places in the last one past `tile_count` are black. Neither route decodes video
or waits for it. The manifest may take up to 1.5 s when this node has no
complete set and asks the others, a sheet up to 4 s, so load both apart from
the seek. Design, colour and cluster behaviour:
[SCRUB-PREVIEWS.md](server/SCRUB-PREVIEWS.md).

**Chapter thumbnails.** `GET /api/v1/files/{id}/chapters/{index}/thumb` is the
watch view's chapter rail. `index` is the zero-based position in the item
detail's `chapters` array for that file. The first request for a chapter
runs one ffmpeg — an input-side seek to the chapter start plus two seconds
(never past the chapter midpoint), one decoded frame, scaled to 320 px wide,
JPEG — and keeps the result under the node's runtime cache at
`chapter-thumbs/<file id>-<size>-<mtime>-<recipe>/<index>-<seek ms>.jpg`, where
`<recipe>` is a short digest of the extraction arguments; later requests are a
file read. Two extractions run at once per node, each bounded to 15 s, 2 MiB
and one CPU thread admitted as companion work beside playback. A request
that cannot get an extraction slot within 10 s, or a CPU thread within a
further second (background maintenance or playback fills the node, or a
viewer is waiting for capacity), is answered 503 with `Retry-After: 5` and
`no-store`; so is an extraction stopped to give its thread to a waiting
viewer. None of these leaves a failure marker. A failed extraction leaves a marker and the route answers 404
for that chapter for an hour without running ffmpeg again. The response
carries `ETag` (file id, size, mtime, recipe, index, effective seek) and `private, max-age=604800`.
When Settings → Playback → Chapter thumbnails is off the route answers 404
and runs nothing. See [clients/WATCH-VIEW-LAYOUT.md](clients/WATCH-VIEW-LAYOUT.md).

## 7. Playback — the decision

Everything in §7–§11 is under `/api/v1`.

```
┌───────────────────────────────────────────────────────────────────────┐
│ CLIENT probes its own decoders, display and container support         │
└───────────────────────────────┬───────────────────────────────────────┘
                                │
     caps as query keys ────────┴──────── caps as a JSON document
     GET  /files/{id}/decision            POST /files/{id}/decision
     (vcodec, acodec, container, …)       {"caps":{"v":2,…}}  ≤ 64 KiB
                                │
                                ▼
┌───────────────────────────────────────────────────────────────────────┐
│ DecisionResponse                                                      │
│   method: direct_play | remux | transcode      reasons: [...]         │
│   delivery: {mode: direct|remux|transcode, ...}   ← execute THIS      │
│   play_url (legacy)  source  audio[]  subtitles[]  markers[]          │
│   ladder[]  prefer_segmented?  selection?  vod_indexed                │
└──────┬─────────────────────┬──────────────────────────┬───────────────┘
       │ direct              │ remux                    │ transcode
       ▼                     ▼                          ▼
┌─────────────┐   ┌──────────────────────┐   (no progressive form:
│ GET /files/ │   │ progressive:         │    always an HLS session)
│  {id}/direct│   │ GET /files/{id}/     │              │
│             │   │     stream.mp4       │              │
│ HTTP range: │   │ 200 only, ?start=    │              │
│ 200/206/416 │   │ seeks; no byte range │              │
└─────────────┘   └───────┬──────────────┘              │
       │                  │                             │
       │      GET /stream/{sid}/status ◀── ?stream=sid   │
       │                  │                             │
       │                  └── or, if the player needs   │
       │                      HLS transport (AVPlayer): │
       │                      POST sessions_url with    │
       │                      copy:true, aac:<bool> ────┤
       ▼                                                ▼
   plays as-is                          POST /files/{id}/hls/sessions  →  §9
```

`source.frame_rate`, when present, is the first playable video stream's exact
ffprobe rational (`avg_frame_rate` preferred, `r_frame_rate` fallback), such
as `24000/1001`. Keeping the rational lets native clients select a display
mode before decoder preparation without rounding 23.976 and 24 into the same
cadence.

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/files/{id}/decision` | bearer | Verdict and execution plan, from flat capability query keys |
| POST | `/files/{id}/decision` | bearer | The same, from a v2 capabilities document; body ≤ 64 KiB |
| PUT | `/files/{id}/audio-offset` | bearer | Deprecated. Validates and echoes `offset_ms` clamped to ±15 000; persists nothing |

Both decision handlers answer the same question and return the same body.
A direct-play decision also carries `sent_stream` (§9.7) saying the original
file is sent unchanged.
`POST` validates the document, marks the caps as v2, and uses the same
decision logic.
`force`, `audio` and `subtitle` stay on the query string in both forms,
because they are request-local choices rather than capabilities.

The **64 KiB body limit** is the same bound the reading-state route uses. A
capabilities document is a short list of codecs and a handful of learned
limits; axum's 2 MiB default is four orders of magnitude of headroom for an
authenticated caller to spend on a body the server has to walk.

### 7.1 Capabilities

Flat query keys, all optional; absent caps fall back to the named `profile`
(default `web-h264`), and CSV values are lowercase short names.

| Key | Meaning |
|---|---|
| `client`, `device` | Diagnostic labels only; never influence the decision |
| `profile` | Named fallback profile when no real caps are reported |
| `vcodec`, `acodec`, `container` | Decodable codecs and playable containers |
| `maxheight` | Global direct-play height ceiling |
| `vmaxheight` | Per-codec ceilings, e.g. `h264:1080,hevc:2160,av1:1080` |
| `hdr` | `1` when HDR may be shown directly — a *display* fact |
| `dv`, `dvprofile`, `dvhls` | Dolby Vision decode, probed profiles (authoritative over `dv`), and whether preserved DV needs the copy-video HLS envelope |
| `hdr10t` | `1` **only** when the client proved HEVC Main10 → PQ presentation |
| `capver`, `hdrtypes`, `dvdecoders`, `dvraw`, `dvlevels`, `dvstatus` | Android probe evidence; logged only. `dvlevels` is per decoder in `dvdecoders` order, `;`-separated: `profile:level` pairs (the highest level listed for each profile, platform constants), then `\|t` when that decoder can tunnel. Read from the query string of both forms: the `POST` keeps these in its query beside the capabilities document in its body |
| `force` | `auto` (default) · `original` · `transcode` |
| `audio`, `subtitle` | Request-local track indices; `subtitle=-1` is Off |

`hdr10t=0` and an absent `hdr10t` mean the same thing — *not proven* — and
both take the tone-mapped path. The server never reads a missing capability as
a capability the client lacks by choice.

The `POST` body is `{"caps": {…}}`, a `DeviceCaps` document with `v` **equal
to 2**; any other version is a 400 naming both versions rather than a
best-effort read. A client sending `v: 3` knows something the server does not,
and reading its fields as if they meant what v2's mean is how a device is
handed a stream it never claimed. Inside: `video[]` (per codec: `profiles`,
`max_height`, `max_bitrate_bps`, `present[]` of `sdr`/`pq`/`hlg`,
`dv_profiles`, and optionally `packaging[]`), `audio[]`, `containers[]`,
`transports[]`, `dv_transport`,
`progressive_hevc_sample_entries`, `hls_hevc_sample_entries`,
`display: {hdr, dolby_vision, max_nits}`,
`learned_limits[]`, `max_height`.
An unrecognized `present` value deserializes to `Unknown` and matches nothing
rather than failing the whole document. Empty `containers` defaults to
`mp4,webm,mov`; empty `audio` to `aac,mp3`.

`video[].packaging` names the files a client reads that codec from, for a
client whose decoder is not the limit (added 2026-12-20). A server that reads
it lists `video_packaging_v1` in `capability_features` of `GET
/api/v1/server`; a client claims such a codec only to a server that does,
because an older server ignores the field and would read the codec as claimed
for every container. Each entry is
`{container, track}`: `container` is the file's extension as the catalogue
stores it (`mkv`, `mp4`, `mov`), compared without case; `track` is `native`
(the container's own mapping, the default) or `vfw` (a Matroska
`V_MS/VFW/FOURCC` track, which is how a remux from AVI is written). Any other
`track` value matches no file. The rules:

- A file of that codec packaged any other way is transcoded. So is one whose
  Matroska row has no stored codec tag while the catalogue's tag backfill is
  still running, or whose row has no stored probe (the backfill reads the
  probe, so it never looked at that row), because the row cannot say which
  mapping it is.
- The claim covers whole files. Such a codec is delivered as the file itself
  or re-encoded, never copied: not into a remux and not into a copy
  rendition of an HLS session, whose fragmented MP4 no `packaging` entry
  names. A file that direct-plays therefore lists no copy candidate in its
  quality catalogue. `force=original` is the exception: it never re-encodes
  video, and the client's own error path answers a copy it cannot show.
- The list is exhaustive only when every `video[]` entry for the codec
  carries one. One entry without it leaves the codec to `containers[]`, as
  for any codec. At most 16 entries per `video[]` entry are read.
- It bounds on-demand files only. Live TV admission reads the codec list.

The body may also carry `"overrides": {"compatible_hdr_base": true}`, the same
named override HLS create accepts ([PLAYBACK.md](PLAYBACK.md)). It is a
per-title choice to play the HDR10-compatible base instead of Dolby Vision; for
example, a hybrid's authored HDR10+ (`source.hdr10plus_authored`). It only
lowers the plan. A copy or direct play that would keep Dolby Vision answers
`preserve_dolby_vision: false`, `delivered_dynamic_range: "hdr10"` (or `"hlg"`)
and the base's `delivered_hdr10plus`, and the server still picks the method. A
plan that was not Dolby Vision, a transcode, a title without an
HDR10-compatible base, or a remux on a node that cannot strip Dolby Vision is
unchanged apart from a `reasons` note. `caps` stays the device's own report. The shared-title decision
ignores the override.

`progressive_hevc_sample_entries` is an additive, bounded progressive
packaging constraint. Missing or `null` preserves legacy behavior; `[]`
explicitly admits no progressive HEVC sample entry. A present list contains at
most four unique exact lowercase values from `hvc1`, `hev1`, `dvh1`, `dvhe`.
Semantic violations return typed **400 `invalid_capabilities`**. The field does
not grant HEVC decode, a profile, HDR presentation, or Dolby Vision support.

`hls_hevc_sample_entries` separately describes the selected HLS fragmented-MP4
playback path. Missing, `null` or `[]` preserves H.264 for new optional HEVC
encoding offers. A present list contains at most two unique exact lowercase
values, `hvc1` and `hev1`; invalid values return `invalid_capabilities`. The
initial native HEVC encoder requires `hvc1` plus the existing codec profile,
transfer, container, transport, geometry, rate and bitrate claims. Generic
HEVC decoding or original-progressive MP4 support does not imply this claim.
The new preference applies to immutable VOD/fMP4; rolling MPEG-TS and Live TV
retain their existing codec policy. A chosen HEVC recipe keeps its promised
codec and output grade through recovery.

For a muxed fMP4 HLS copy session, `hls_audio_sample_entries` can admit the
selected TrueHD or DTS source track. Send unique exact values from this table.

| Claim value | Source audio | HLS `CODECS` value |
|---|---|---|
| `mlpa` | Dolby TrueHD | `mlpa` |
| `mp4a.A9` | DTS family, including DTS core and DTS-HD Master Audio | `mp4a.A9` |

The catalog records the DTS family as `dts`. This entry requires a
DTS-family decoder claim through `dts` in `audio`. Clients whose decoder
supports only some DTS profiles omit the `mp4a.A9` claim.
For TrueHD, declare a `truehd` decoder in `audio` or an
encoded receiver route through `hls_audio_sinks`. Each receiver entry uses
the `AudioSink` shape with `passthrough: true`, `max_channels`, and nonempty
`sample_rates_hz` in source sample rates. Receiver codec names are `truehd`,
`dts`, and `dts-hd-ma`. The selected TrueHD track must fit the declared
receiver channel count and sample rate.

Omit these fields or send empty lists to use the existing audio conversion
policy. Audio timing offsets and MLP use that policy as well. The fields
apply to a muxed copy session, for example a create body with `copy: true`
and `split_audio: false`. Dolby Vision conversion also uses the muxed audio
contract when the session cannot start as native FEL split output. Native FEL
needs all of: `transport: "native"`, an automatic quality start, an `hev1`
HLS sample entry, and either a split request (`split_audio` true or omitted)
or a client without the `hls-split-av-v1` token. A split-capable client's
`split_audio: false` retry is therefore muxed. Send the same `transport` in
the decision query and the create body; the decision previews the automatic
default start and reads an omitted `transport` as `native`. When native FEL is possible, conversion keeps its established
audio policy. Split HLS, direct
play, progressive remux, and encoded VOD use their existing audio contracts.
Read the session's `delivered_audio` for the selected track's actual copy or encode decision.

Both wire shapes translate into one `DeviceCaps` and then one `DeviceProfile`,
so a client upgrading from the query form to the document must get the same
verdict for the same hardware.

### 7.2 The response

| Field | Meaning |
|---|---|
| `method` | **The verdict**: `direct_play` · `remux` · `transcode` |
| `reasons` | Every dimension that failed. Empty ⇒ directly playable |
| `delivery` | **The execution plan — execute this, not `play_url`** |
| `enhancement` | Optional original-file Dolby Vision enhancement, in the HLS §9 shape. Present only for direct delivery preserving the source profile with a probed RPU. Describes metadata delivered to the device, not server processing; HLS sessions publish their own report. |
| `play_url` | Legacy. For a transcode verdict it points at `stream.mp4`, the only progressive URL there is |
| `transcode_audio` | Re-encode audio to AAC because the source codec is outside the profile |
| `preserve_dolby_vision` / `convert_dolby_vision` | Keep DV signalling on a copy; rewrite Profile 7 RPUs to 8.1 in transit. The second is only ever true beside the first |
| `delivered_dynamic_range` | What the plan actually delivers: `dolby_vision` · `hdr10` · `hlg` · `sdr` |
| `delivered_dolby_vision_profile` | Omitted when the delivery carries no DV at all — which is not the same as unknown |
| `delivered_hdr10plus` | What the delivery does with HDR10+ (ST 2094-40) dynamic metadata: `copied` · `carried` · `generated` · `not_carried`. An attribute of an `hdr10` delivery, as the profile is of `dolby_vision`: the grade stays `hdr10`, and a label composes HDR10+ from the two. Omitted when no HDR10+ is involved or a transcode's carriage is known only once its session starts — no answer, never `not_carried`. Shared decisions omit it |
| `source` | Container, codec, profile, dimensions, bit depth, HDR format, DV profile, bitrate, duration. `hdr10plus_authored`: for a Dolby Vision title, whether its HDR10 base carries HDR10+ of its own (an `hdr10` delivery keeps it, reported as `delivered_hdr10plus: copied`); omitted until the server has checked the file's current version, and for non-Dolby-Vision titles, whose `hdr_format` already says HDR10+. Shared decisions omit it |
| `audio[]`, `subtitles[]` | The selectable tracks |
| `selection` | Present only when `audio=` or `subtitle=` was sent |
| `markers[]` | Skippable regions |
| `ladder[]` | `{height, total_kbps, peak_kbps}`, top rung first, filtered to what the source can feed |
| `prior_kbps` | Node-local sustained-throughput prior for this client/network tuple; absent while the opt-in feature is off or the tuple is cold |
| `prefer_segmented` | A hint, not an instruction |
| `subtitle_burn_keeps_hdr10` | Present and `true` when a subtitle burned into an HDR10 **encode** on this node keeps HDR10. It says nothing about direct play or a copied picture: a burn there is still refused. Absent means a burn costs HDR |
| `vod_indexed` | This node has a fragment index matching the file and the copy-video identity this decision selected |
| `audio_offset_ms` | **Always zero.** Retained for older clients |

`delivery` is tagged by `mode`:

- `{"mode":"direct","url":"/api/v1/files/{id}/direct"}`
- `{"mode":"remux", "url":"…/stream.mp4[?audio=N]",
  "sessions_url":"…/hls/sessions", "aac":<bool>,
  "preserve_dolby_vision":<bool>, "requires_hls":true?}` — the same bytes in
  two envelopes except when the plan requests Profile 7 → 8.1 conversion,
  which the existing HLS copy producer performs and the progressive producer
  cannot. A
  player needing HLS transport POSTs `sessions_url` with `copy: true` and
  this `aac` instead of fetching `url`. `requires_hls` is omitted when false;
  when true the progressive URL is not an executable alternative for this
  caps snapshot, including on cold-index fallback. An explicit v2 document
  that omits HLS cannot receive a conversion plan; the server chooses the
  compatible HDR base or another honest fallback instead. A legacy query has
  no exhaustive transport claim, so it retains conversion eligibility and
  receives `requires_hls: true` when conversion is selected.
- `{"mode":"transcode","sessions_url":"…"}` — POST it *omitting* `height`:
  Auto is the server's choice, because the rung depends on which encoder wins
  and only the create response knows that.

Only an explicit `subtitle=` may change the delivery verdict; an audio-only
request still echoes the effective policy subtitle but does not burn it.
`selection.subtitle_requires_burn_in` marks a bitmap track with no enabled
overlay route, and `selection.subtitle_burn_in_blocked_by_hdr` marks the case
where the HDR guard refused the burn rather than silently replacing HDR or DV
with SDR. The guard compares against what the plan delivers *without* the burn,
so a transcode verdict is not an exemption.

`selection.subtitle_route` is additive and names how the selected track's cues
are produced: `"overlay"` when the PGS overlay is serving it, `"native"` when
the codec can be an HLS WebVTT rendition, `"sidecar"` for text that cannot be a
rendition (ASS/SSA, `mov_text` — a manual pick only), `"burn"` for an image
format with no overlay route (VobSub, XSUB, DVB, PGS without the overlay), and
`"unavailable"` for a codec no decoder on this server can read (teletext,
ARIB, TTML, or any unclassified name). Such a track is left out of
`subtitles`, whose `index` values may therefore skip it, because every client
reads `text: false` as a burn and a burn of it can only be refused. Asked for
by index anyway, `GET /files/{id}/subs/{i}.vtt` answers 400 and a session that
selects it is refused with `vod_subtitle_undeliverable` (422). An explicit
text request to `POST /files/{id}/ai-subtitles` answers `subtitle_not_text`
when the available subtitles are all images or undecodable. The Jellyfin facade still lists it
(its stream indexes are global) as a non-text track, and no transcode output
offers to deliver it. Every
route reads one classification, `plurx_core::tracks::SubtitleKind`. It is
absent when no subtitle is selected, and it says nothing about which
transport carries the result. Older clients ignore it.

The server's own default is filtered by deliverability, and it surfaces in the
top-level `subtitles[]` array — `default: true` marks the track the server
chose, and the web client applies it automatically 400 ms after open. A
non-forced bitmap track is never marked that way on an HDR delivery, and never
at all while the PGS overlay is off, because the only way to show it would be
a burn the HDR guard then refuses. It stays perfectly selectable by hand, and
`selection` (present only when `audio=` or `subtitle=` was sent) reports the
honest verdict for that manual pick.

On a subtitle track, `text` and `native` are different claims: `text` means a
WebVTT sidecar can be extracted, and is true for every non-bitmap codec;
`native` means the track can become an HLS WebVTT rendition, and is true only
for `subrip`, `srt`, `webvtt`, `vtt`. An ASS/SSA or `mov_text` track is
`text: true, native: false` — the sidecar works, the rendition does not, and
creating a session against it is refused with *"the selected subtitle requires
burn-in"*.

`prefer_segmented` appears only on a remux verdict for a file with a probed
bitrate, and its value is a sentence, e.g. *"38 Mb/s remux — progressive fMP4
buffers about 2.2 s; HLS allows deeper read-ahead"*. It is a hint because the
server knows the bitrate and the storage read rate, but only the browser knows
whether its MSE implementation will accept the codec — so the client verifies
before acting and falls back to the progressive path.

Errors: 404 for a missing row; **409** when the row exists but the path is not
on disk (*"this media file is missing on the server — its library path may be
unmounted, moved, or renamed"*); 400 for an unknown track index or an
unrecognized capabilities-document version. Typed **409
`unsupported_hevc_delivery`** means the actual progressive copy output was not
admitted and the document did not claim HLS; session create performs the same
check before durable session admission. A concrete `stream.mp4` request
re-decides with conversion unavailable. It therefore serves a compatible
HDR10 base for a stale Profile 7 conversion URL instead of emitting
unconverted dual-layer DV or rejecting only because HLS was required. It
returns typed **409 `unsupported_progressive_delivery`** only when that
concrete progressive producer genuinely cannot make compatible media.

### 7.3 How to read the decision

`method: "direct_play"` with an empty `reasons` and `delivery.mode: "direct"`
is the goal state: nothing is spent. `method: "remux"` whose `reasons` name
only the container and the audio codec is the second-best answer — the video
is copied untouched, so `delivered_dynamic_range` will equal the source's
grade unless a Dolby Vision strip is in play. In both cases
`delivered_dynamic_range` should match `source.hdr`, with `null` reading as
`sdr`.

`method: "transcode"` is expensive by definition, so read `reasons` first: it
names every dimension that failed, and the entry mentioning HDR usually means
the client sent `hdr10t=0` or omitted it. A `delivered_dynamic_range` of
`sdr` against a `source.hdr` of `dolby_vision` or `hdr10` is the downgrade a
viewer will see as washed-out colour. An absent
`delivered_dolby_vision_profile` on a DV source is *no answer*, not *not
Dolby Vision*; `delivered_dynamic_range` beside it is the field that answers
that.

If the verdict looks wrong, the capabilities are the first suspect: re-run the
same request as the `POST` form with an explicit document and compare, since
both shapes route through one translation and must agree.
`vod_indexed: false` means this node lacks the matching local copy index.
Session creation can hydrate an exact shared artifact; otherwise it retains
the rolling first-play fallback while enabled shared preparation queues the
missing source/recipe work. It does not wait for a full-file index pass.

### 7.4 Display-aware Auto (`route-v1`)

Behind two Developer switches that both default off:
`playback.display_aware_auto` (*Fit Auto to display*) and `playback.auto_abr`
(*Adaptive Auto quality*). The protocol came with #669; the typed recovery
consumers and link acknowledgements came with the architecture effort (#793,
2026-10-04). This section lists what the server accepts and returns and the
file that owns each field. Native recovery on this protocol has no device
qualification; the design is
[DISPLAY-AWARE-AUTO-QUALITY-PLAN.md](streaming/DISPLAY-AWARE-AUTO-QUALITY-PLAN.md).

- **Advertisement.** `GET /api/v1/server` (§4.1) carries
  `display_aware_auto_protocol: "route-v1"` and `playback_display_aware_auto`
  and `playback_auto_abr`, both always `true`
  (`crates/plurxd-http/src/http/system.rs`). The native clients enter their
  recovery paths only when both are true and the protocol is `route-v1`.
- **Capabilities.** The v2 capabilities document (§7.1) may carry the
  display's `presentation_target` (`DisplayCaps`) and `audio_sinks`
  (`DeviceCaps`; at most 16 entries), in
  `crates/plurx-core/src/playback/caps.rs`. A presentation target describes
  the display; it grants no codec capability. Under `audio_sink_version: 2`
  each sink's `evidence` may state `decode_max_channels` (1–16, only with
  `decode` or `offload`): the most channels the client's own decoder takes
  for that codec. `max_channels` stays the output route's channel count. The
  server encodes for a decoding client up to its decode ceiling and leaves
  the fold to the client; without the field an encode stops at `max_channels`
  and a copy has no ceiling.
- **Decision and session responses.** `DecisionResponse`
  (`crates/plurxd-http/src/http/stream.rs`) and the session-create `StartResponse`
  (`crates/plurxd-http/src/http/hls/session_guard.rs`) may carry
  `display_aware_auto_protocol`, `quality_candidate_id` and
  `quality_candidates` (`QualityCandidate`,
  `crates/plurx-core/src/playback/candidate.rs`); all three are omitted when
  absent. `quality_candidates` lists each candidate ID once, however many
  workers offer that recipe. Create sets the protocol only when a quality owner was negotiated
  (`crates/plurxd-http/src/http/hls/create.rs`). An optional candidate
  `planned_codec` describes its actual immutable output contract, such as
  `h264`, `h264-constrained-baseline` or `hevc`; it is not selection authority. Absent values preserve
  legacy handling. Candidate lookup still requires full recipe equality,
  source binding and current capability validation before starting a producer.
- **Session create (§9).** An Auto ask for one candidate is
  `intent.selection.quality = {"mode":"auto","candidate_id":…}`. A typed
  recovery names its
  predecessor with `previous_session_id` and `reopen_reason`, one of `stall`,
  `link`, `encode`, `decode`, `hold`, `authority` or `route` (`ReopenReason`,
  `crates/plurxd-media-core/src/transcode/session_request.rs`; an unknown value is
  refused). `stall` is the legacy untyped reopen. `route` replaces the session
  because the client's audio output route changed: its `caps` carry the new
  audio claim, it keeps position and track, it is not a failure cause, and
  like every activation it takes the playback pointer only from the exact
  predecessor it names, so a stale route reopen is refused. For the other five the
  server tries to authenticate the cause against the incumbent candidate
  (`authenticate_cause`, `crates/plurxd-http/src/http/hls/candidate_recovery.rs`):
  `link` needs a fresh negative link proof for that incumbent, `encode` live
  producer pressure, `decode` accepted decoder evidence, and `hold` and
  `authority` must not change the candidate. A cause that cannot be
  authenticated is logged and the create proceeds as an ordinary reopen — a
  typed cause never refuses a reopen. Only `decode` changes later candidate
  admission (durable decoder-rejection memory); the other recorded causes are
  logged at debug level and change nothing.
- **Link receipts.** A complete `200` media-segment response
  (`seg*.m4s` / `seg*.ts`) for a bound session may carry
  `X-Plurx-Link-Receipt` (a UUID nonce, valid 30 s) and
  `X-Plurx-Link-Media-Duration-Ms`
  (`crates/plurxd-http/src/http/hls/segment.rs`). The client may echo one nonce
  back as the request header `X-Plurx-Link-Receipt` on a create; a missing,
  duplicated or malformed header is treated as no receipt
  (`requested_receipt`, `crates/plurxd-http/src/http/hls/link_receipts.rs`).
- **Samples on `POST /api/v1/client-log` (§5.5).** Two optional objects,
  each refusing unknown fields:
  - `link_sample` (`ClientLinkSample`, `link_receipts.rs`): `receipt`,
    `object_name`, `etag`, `body_bytes`, `body_duration_ms`, `age_ms`,
    `network_load`, `from_cache`, `producer_paced`, `cause` (`link`,
    `encode`, `decode`, `hold` or `authority`), `negative`,
    `media_duration_ms`, `presenting`, `stalled`, `runway_ms`. A positive
    sample claims the owner's live receipt whatever the setting, and is also
    folded into network priors while `playback.network_priors` is on. A
    negative sample is acknowledged with the response header
    `X-Plurx-Link-Accepted: <nonce>` only when it names a session and the
    server accepts it for the receipt the owner issued. With priors on the
    negative is folded durably and acknowledged after an exact readback of
    that fold; with priors off nothing durable is written and the owner's
    live receipt backs the acknowledgement. A session placed on a peer and an
    IPv6 client still get no receipts, so they are never acknowledged.
    Anything else gets the ordinary `204` with no header.
  - `candidate_recovery` (`ClientRecoverySample`,
    `crates/plurxd-http/src/http/hls/candidate_recovery.rs`): `cause`, `event_id`
    (a UUID), `candidate_id`, `recipe_digest`, `age_ms` (at most 15 s),
    `decoder_failed`, `rendered_elapsed_ms`, `position_progress_ms`,
    `dropped_frames`, `runway_ms`. Only `cause: "decode"` is accepted, and
    only with `decoder_failed` or sustained dropped frames (at least 6 over
    4 s of rendering with 2 s of progress and 10 s of runway) on the
    incumbent candidate. An accepted sample is acknowledged with
    `X-Plurx-Recovery-Accepted: <event_id>`.
- **Control exchange (§10).** `selection.quality` may be
  `{"mode":"auto","candidate_id":…}` (`QualitySelection`,
  `crates/plurxd-playback/src/playback_control.rs`), and `capabilities` may carry
  `presentation_target` and `decoder_caps: {revision, video[]}`
  (`DynamicCapabilities`); a missing value keeps the previous exchange's.

---

## 8. Playback — direct play and progressive remux

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/files/{id}/direct` | bearer | Original file bytes with HTTP range support. The optional `speaker_source` query pins the original to a speaker-render source generation. |
| GET | `/files/{id}/speaker-atmos/{track}` | bearer or file-scoped handoff | Return the version of a prepared speaker render for the current source and zero-based audio track. Return 404 when unavailable. |
| GET, HEAD | `/files/{id}/speaker-atmos/{track}/{version}` | bearer or file-scoped handoff | Seekable stereo WAVE for that source version, with HTTP range support. A stale version returns 404. |
| GET | `/hls/{session}/speaker-atmos/{track}` | session capability | Return the version of the speaker render for this HLS session: the source generation its create pinned, rebased to the session's achieved origin. `{track}` must be the session's selected zero-based source soundtrack. Return 404 for another track, a split soundtrack, a replaced source, an origin not measured exactly or a missing render. Served only by the node that owns the session: a session owned by another node gets 404 (never relayed), and the player keeps ordinary audio until renders are placed with their sessions. |
| GET, HEAD | `/hls/{session}/speaker-atmos/{track}/{version}` | session capability | Seekable 48 kHz stereo float WAVE (a synthesized 44-byte header, then the render from the session's first sample), with HTTP range support. The version is re-derived on every request; a stale one returns 404. Owner-only, like discovery. |
| GET | `/files/{id}/download` | bearer or query token | Original file attachment, full HTTP range support; does not register playback |
| GET | `/files/{id}/audio-window` | bearer or query token | One soundtrack window as 16 kHz mono 16-bit PCM WAV, for [captions recognized on the viewer's device](features/DEVICE-CAPTIONS.md). Query: `audio` (track ordinal, required), `from_ms` (required, inside the file), `duration_ms` (default 30000, at most 60000; clamped to the file's end). Sample 0 is film time `from_ms`. Touches no playback session; `Cache-Control: private, no-store`. `400` for a bad parameter, `404` for an unknown file or missing source, `422 audio_window_undecodable`, `503 audio_window_busy` with `Retry-After` when no CPU thread is free. |
| GET | `/files/{id}/stream.mp4` | bearer | Progressive fragmented-MP4 remux from a live ffmpeg pipe |
| GET | `/stream/{id}/status` | bearer, owner-checked | Progress of one progressive remux |

These two differ in a way that is not a byte-serving detail — it is why
seeking works differently on each.

### 8.1 `GET /files/{id}/direct` — full range support

| Condition | Status |
|---|---|
| No `Range` (or a `HEAD`) | **200** with `Accept-Ranges: bytes` and the full length |
| `Range` present **and** `If-Range` present | **200**, range ignored — these raw-file routes publish no strong validator, so an `If-Range` precondition cannot authorize a partial response |
| Unknown range unit (`items=0-1`) | **200** — an origin must ignore an unknown unit |
| Suffix `bytes=-N`, `N>0`, on a zero-length file | **200** — a nonzero suffix is satisfiable even for an empty file, and the alternative is inventing `-1` |
| Satisfiable range | **206** with `Content-Range` |
| Malformed spec, non-UTF-8 header, two `Range` lines, more than 16 members, or first-position > last | **416** with `Content-Range: bytes */{len}` |
| File missing on disk | **404**, and the availability cache is invalidated |

A multi-member list is fully validated before its first usable member is
chosen, so a list containing one bad member fails rather than silently serving
the good one. Positions are parsed with saturation, and the original decimal
digit strings are compared before saturation — two huge numbers can both
saturate to the same value while still being ordered.

`?stream=<id>` is optional and groups the *range storm*: a seeking browser
makes dozens of 206 requests for one film, and without an id they are grouped
by file instead, which merges two simultaneous plays of one title by one
person into one activity row. Merging is the safe error; the other direction
puts phantom viewers on the activity page. Repetition is also what keeps a
direct play listed at all — it has no session to end, and a closed tab
announces nothing.

### 8.2 `GET /files/{id}/stream.mp4` — no range support at all

The response is always **200**, `Content-Type: video/mp4`, with a live ffmpeg
pipe as the body. It reads no `Range`, sets no `Accept-Ranges`, sets no
`Content-Length`, and can never return 206 or 416. **Seeking is done by
re-requesting with a different `?start=`**, which becomes an input-side (fast)
seek; copied video starts at the preceding keyframe so the matching audio
preroll is retained.

Query: `start` (seconds), `audio`, `stream`, `audio_offset_ms` (clamped to
±15 000, forced to 0 for a file with no audio), plus the same flat capability
keys as `/decision` — so the remux copies the audio when the browser can play
it rather than re-encoding to AAC needlessly. It does **not** accept the v2
document.

One response header carries what a JSON envelope would have:
**`x-plurx-media-origin-ms`**, the source-timeline timestamp represented by
local zero. It is a header because the body is the MP4 byte stream. It is
probed in parallel with the ffmpeg start under a 1-second budget; on timeout
the requested `start` is used and a warning is logged.

The remux is `-c:v copy` with
`-movflags frag_keyframe+empty_moov+default_base_moof+delay_moov` and
`-avoid_negative_ts disabled` from the start of the film, which keeps film time,
or `make_zero` after a seek. No packet is from before the film, and from the
start a late first picture is held from zero. Ordinary HEVC copies are tagged `hvc1`,
because an `hev1`-tagged MKV copy plays audio-only or black in Safari. A
preserved native-DV copy instead derives `dvh1`/`dvhe` from the structured
source facts used by admission and passes `-strict unofficial`, retaining the
Dolby Vision configuration record rather than relabelling those bytes as
ordinary HEVC. Profile 7 conversion never runs here: the concrete request is
narrowed to a truthful compatible base as described in §7.2.

### 8.3 `GET /stream/{id}/status`

A progressive stream is not a session, so it answers from its own registry —
same question as the HLS `status` route, different bookkeeping. `{id}` is the
`?stream=` value the client sent. Registration is unconditional (a stream with
no client id is registered under a server-minted `srv-<uuid>` so the activity
page can see it), but only a client-known id can be looked up here. **This is
not a capability**: the lookup filters on `user_id`, so the check is that the
asker owns the stream, and 404 covers unknown, finished and someone else's
alike.

| Field | Meaning |
|---|---|
| `speed` | Cumulative encode rate as a multiple of realtime |
| `recent_speed` | The rate over the last few seconds — **the one that says whether the server is keeping up now.** The cumulative figure hides a slowdown behind a fast start |
| `out_time_ms` | Content produced, in ms from this stream's start offset |
| `delivered_bytes` | Total bytes handed to this client |
| `delivered_bps` | Recent delivery rate in **bits** per second, or `null` before a window closes. Bits, because that is the unit a viewer's link is sold in |
| `delivered_idle_ms` | Age of that rate. A client with a full buffer stops fetching, which is health, not a slow link — the rate keeps its last real value and this says how old it is, so a reader can tell a measurement from a memory |
| `readrate` | Configured input pace as a multiple of realtime, so a client can say "at its limit" rather than implying the machine is the constraint. Default 4.0, admin-settable, `0` disables pacing; the first 30 s is delivered flat out so seeks stay instant |

`sent_stream` describes what the remux sends; see §9.7.

Entries disappear when the response body is dropped, which is the same moment
the ffmpeg is taken down.

---

## 9. Playback — HLS sessions

```
  POST /files/{id}/hls/sessions      (GET /files/{id}/hls/start is the
    body ≤ 64 KiB, keyed by           deprecated query-string bridge
    playback_id → reaps THIS          onto the same handler)
    playback_id's predecessor,
    spawns an encoder
                 │ StartResponse: session_id, playlist_url,
                 │ media_origin_ms, height, encoder, vod,
                 ▼ ladder[], control?, plan_notes[]
┌────────────────────────────────────────────────────────────────────┐
│ SESSION — from here the session id IS the credential.              │
│                                                                    │
│  GET /hls/{session}/master.m3u8      (native-subtitle multivariant)│
│        ├─▶ GET /hls/{session}/video.m3u8        (video rendition)  │
│        └─▶ GET /hls/{session}/subs/{index}/index.m3u8              │
│                  └─▶ GET /hls/{session}/subs/{index}/segNNN.vtt    │
│  GET /hls/{session}/index.m3u8       (plain media playlist)        │
│        └─▶ GET /hls/{session}/{segment}                            │
│              init.mp4 | segNNNNN.ts | segNNNNN.m4s                 │
│              ETag + Range/If-Range → 200 or 206                    │
│                                                                    │
│  GET  /hls/{session}/status    ── how production is doing          │
│  POST /hls/{session}/control   ── the control exchange, ≤ 16 KiB,  │
│            every ~5000 ms; renews the lease, returns an action     │
│            none | hold | terminal | retry_resource | prepare       │
│                                       │                            │
│                          prepare ─────┘ stages a SUCCESSOR session;│
│                          the client opens its playlist_url, then   │
│                          acknowledges Committed → old one released │
└───────────────────────────────┬────────────────────────────────────┘
                                │ tab closes / player done
                                ▼
                  DELETE /hls/{session}   → 204 No Content
```

A full login can preview the ordinary local playback decision using stored
evidence at `POST /files/{id}/hls/startup-decision`. The preview uses the
same capabilities document and selection query as `POST /files/{id}/decision`.
A full login can then pass the same fresh VOD request to
`POST /files/{id}/hls/prepare-startup` before Play. The server resolves
the ordinary create recipe and returns `202` for the advisory request.
An eligible indexed copy can then prepare media at `start` under the
existing cache and source budgets. The hint creates no viewer session.

| Method | Path | Auth | What it does |
|---|---|---|---|
| POST | `/files/{id}/hls/sessions` | bearer | Creates a session; body ≤ 64 KiB |
| POST | `/files/{id}/hls/startup-decision` | full bearer | Previews local playback using stored evidence; body ≤ 64 KiB |
| POST | `/files/{id}/picture` | full bearer | The item window's Picture row for the device whose capabilities are in the body (the decision body; ≤ 64 KiB), planned from stored evidence like `startup-decision`, so opening an item never launches a probe: `{file_id, picture}`, `picture` null for a file without video. `picture` is `now` (what plays: "Dolby Vision 8.1", "HDR10", "SDR, tone-mapped"), `next` (what an enhancement would add, the setting that keeps it off, or why this title stays on the Dolby Vision 8.1 conversion), `state` (`enhanced` · `upgrades_in_play` · `can_prepare` · `preparing` · `off_in_settings` · `none`; `none` carries the reason in `next` when Play would decline Full FEL: the answering node's stored FEL verdict refused the recipe this device's play asks for (no `ready` stage), or, with no stages and no `prepare`, the title scan found no full enhancement layer, the node's current encoder cannot rebuild that layer (unless the media pool may place the play on a peer that advertises it), or the device's capabilities admit no such recipe, e.g. a display that lists Dolby Vision without HDR10; a play served by a peer with another encoder class follows that peer's own verdict), `action` (`prepare` when the complete-title scan the enhancement needs is not queued), `setting` (the key, for `off_in_settings`) and `stages[{id (title_scan · qualify_fel · ready), label, state (done · current · todo), detail, job_id}]`. Reads only and starts nothing; the decision route itself carries no Picture row |
| POST | `/files/{id}/hls/prepare-startup` | full bearer | Accepts fresh VOD create inputs for bounded copy preparation; body ≤ 64 KiB |
| POST | `/files/{id}/hls/continuous-candidates` | bearer | Read-only continuous-quality pair negotiation; body ≤ 64 KiB (§9.6) |
| POST | `/files/{id}/hls/continuous-sessions` | bearer | Creates a continuous-quality family session; body ≤ 64 KiB (§9.6) |
| GET | `/files/{id}/hls/start` | bearer | Deprecated bridge over the same handler |
| GET | `/hls/{session}/master.m3u8` | **capability** | Multivariant playlist with subtitle renditions |
| GET | `/hls/{session}/index.m3u8` | **capability** | Media playlist or the prepared master named by the session action (§9.2) |
| GET | `/hls/{session}/video.m3u8` | **capability** | The video rendition the master references |
| GET | `/hls/{session}/prepared-video.m3u8` | **capability** | Scalar video child of a prepared subtitle master. Its required `acquisition_start_ms` follows the successor’s film timeline through local and relayed requests. |
| GET | `/hls/{session}/subs/{index}/index.m3u8` | **capability** | One native WebVTT rendition's playlist |
| GET | `/hls/{session}/subs/{index}/{segment}` | **capability** | One `segNNN.vtt` slice. Prepared subtitle masters use the immutable catalog slot in this path and issue `prepared.m3u8` and `prepared-segNNN.vtt`. Both objects resolve the original track against the current attachment and return 404 if it is missing. |
| GET | `/hls/{session}/{segment}` | **capability** | One media segment, or `init.mp4` |
| GET | `/hls/{session}/status` | **capability** | Production and delivery telemetry |
| POST | `/hls/{session}/control` | **capability** | One bounded control exchange; body ≤ 16 KiB |
| POST | `/hls/{session}/quality-control` | **capability** | Quality-cancellation discovery and cancel; body ≤ 4 KiB (§10) |
| GET | `/hls/{session}/quality-family` | **capability** | Versioned continuous-family description (§9.6) |
| POST | `/hls/{session}/quality-schedule` | **capability** | One versioned quality-ledger mutation or read; body ≤ 160 KiB (§9.6) |
| POST | `/hls/{session}/retain-output` | **capability** | `{"retain_output": false}` only: stop retaining this playback's output; 204, body ≤ 1 KiB (§9.6) |
| GET | `/hls/{session}/{role}/{rendition}/index.m3u8` | **capability** | One family rendition's media playlist (§9.6) |
| GET | `/hls/{session}/{role}/{rendition}/{kind}/{object}` | **capability** | One family rendition's init object or media segment (§9.6) |
| DELETE | `/hls/{session}` | **capability** | Releases the session |

### 9.1 Create — and why it is a POST

A body rather than a query string, and a POST rather than a GET, because this
call spawns a process and kills its predecessor. A GET that does that is a
trap: GET is idempotent by definition, so anything entitled to replay one — a
retry, a prefetch, an intermediary — could spawn a second encoder and orphan
the first.

**Supersession is keyed on `(user, playback_id)`**, not on the account and not
on the file. One player instance seeking, changing track or changing quality
replaces its own stream; two devices on one account no longer kill each
other's. Cluster replacements skip the break-before-make sweep entirely and
keep the predecessor serving until the durable activation succeeds.

`playback_id` is the only required field (1–128 bytes, no CR, LF or NUL). The
rest, in the groups that matter:

- **Idempotency and recovery** — `request_id` (one attempt),
  `control_sequence` (the exchange this restart was decided from, so a restart
  the viewer has already scrolled past can be skipped), `previous_session_id`
  and `reopen_reason` (both required for a stall reopen, which also requires
  `request_id`).
- **Output** — `height` (ignored when `copy`; **omitted means Auto, and Auto
  is the server's decision**), `quality_auto` (whether the *viewer* chose
  Auto — not the same question as whether this body carried a height, since a
  subtitle burn and Quality=Original both send one), `copy`, `aac`,
  `preserve_dolby_vision`, `hdr10`.
- **Tracks** — `audio`, `subtitle` (an initially selected native rendition,
  HLS metadata only), `native_subtitles`, `subtitle_burn`,
  `subtitle_burn_sdr` (**accepted and logged, never consulted** — the server
  decides the burn from the plan's own delivered range, so an old client's
  claim about the grade cannot authorize anything),
  `audio_offset_ms` (±15 000, never written back to the file).
- **Position** — `start` in seconds, negatives clamped to 0.
- **Consumer transport** — optional `transport` identifies the selected HLS consumer.
  `"mpv"` covers its producer/reload runway and replenishes low reserve; `"hlsjs"`
  uses its reload window. Native, omitted and unknown consumers retain the
  native presentation window. MPV retirement remains conservative.
- **Source service** — optional `source_telemetry: "film-v1"` declares film-demand
  reporting separately from `transport`. A capable client receives startup/refill
  priority before its first control exchange. Omission uses finite transfer
  service until actual accepted film telemetry permanently establishes rolling
  service. When ordinary control is off, the server clears the declaration; quality-ledger
  receipts alone do not supply source-demand freshness. Successors the server
  stages under control (a selection change, a processed Dolby Vision / HDR10-E
  upgrade) declare it themselves, since the viewer's control stream commits
  them. This field
  does not change media identity or enable a feature; unknown labels retain
  legacy transfer service.
- **Evidence** — `caps` (the same v2 document), `overrides`, `presentation`
  (only `"vod"`), `block_budget_secs`, `intent` (the viewer's ask as an
  *orderable* value, recorded durably before anything is built).

`convert_dolby_vision` is deliberately **not** a wire field: a client has no
way to be right about it, so it is derived from caps and the node's own
probes. More generally, when `caps` is present the server re-derives the plan
and `preserve_dolby_vision` and `hdr10` become *assertions*: a disagreement is
logged, counted, and the server's plan wins — it is never a refusal. When
`caps` is absent the client's echo is trusted, as it always was. Five
process-lifetime counters track which path each create took
(`legacy_trusted`, `unusable_caps`, `rederived`, `mismatched`, `overridden`),
and they are reported by `GET /api/v1/system`.

The response carries `session_id`, `playlist_url`, `duration_ms`,
`start_seconds`, `media_origin_ms`, `height`, `encoder`, `vod`, `ladder`,
`prior_kbps`, `delivered_dynamic_range`, `delivered_dolby_vision_profile`,
`delivered_hdr10plus`, `control`, `plan_notes`, `enhancement`.

- `delivered_hdr10plus` is the session's answer to the decision field of the
  same name, derived with the `hdr10plus` Playback info row so the two agree.
  Shared Start omits it, as it omits that row.

- `media_origin_ms` is the source-timeline timestamp of the first picture,
  which AVPlayer and Media3 call player-local zero. A copy session can start
  on the keyframe *before* `start_seconds`; an accurate transcode starts at
  the request.
- hls.js instead calls the earliest packet zero. That is usually sound kept
  from just before the first picture. The media playlist then carries the
  difference as a comment, `#PLURX-PICTURE-LEAD-MS:<ms>`, and a client built
  on hls.js subtracts it from `media_origin_ms`. The comment is absent when
  there is no difference. Other players ignore the line. Every copy playlist
  can carry it: growing, whole-film (`vod: true`) and retained.
- A copy session from 0:00 puts film time zero some whole seconds into its
  media timestamps, so decode times do not start at 0. Players rebase on the
  first segment, and WebVTT segments carry the same offset in
  `X-TIMESTAMP-MAP`. A film whose first picture comes up to six seconds after
  its first sound shows that picture from zero. Sound that `audio_offset_ms` moves ahead of the
  film is not sent.
- `vod` means the whole stream already exists on disk (a pre-transcode cache
  hit), so the player treats it like direct play and does not arm the stall
  watchdog's restart.
- `delivered_dynamic_range` here **overrides** the decision's answer the moment
  the session attaches — the decision described a plan, this describes bytes.
- `playlist_url` is the master when `native_subtitles` was set. The master
  gets its own path rather than a query flag because AVPlayer caches by URL
  and would otherwise conflate `index.m3u8?native=1` with the child
  `index.m3u8`.
- `control` is `{protocol: "plurx-playback-control-v1", url, generation,
  control_epoch, next_exchange_ms: 5000, lease_timeout_ms}` where the timeout
  is 60 000 (rolling) or 300 000 (VOD).
- `plan_notes` says why this session's plan is not the one the client asked
  for — a named override, or a `plan_mismatch:` line naming the field, the
  client's value and the server's. Empty and omitted on every agreeing create.
- `enhancement` is the server-computed Dolby Vision enhancement the
  delivered picture carries (`crates/plurx-core/src/playback/enhancement.rs`):
  `{active: ["FEL","RPU","DYN"], details: [{badge, active, text}],
  requires_effective_processing?: true}`. `active` lists the badges of the
  active enhancements only, in display order. A badge is active only for
  Cinema's own work: the server applied the enhancement itself, or it reaches
  the display because the server converted or rebuilt the stream. The source's
  own Dolby Vision delivered unchanged (direct play or a copy) has `details`
  that say it is delivered unchanged for the display to apply, and an empty `active`. `details` has one plain sentence
  per enhancement that applies to the source — what it is when active, why it
  is unused when not. Clients render it rather than reconstructing the route:
  one pill per `active` badge after the dynamic-range badge, and an
  `Enhancement` info row listing each `details[].text` (neutral styling).
  `requires_effective_processing` (omitted when false) marks a processed-HDR10
  delivery whose pills and row are shown only while the client holds a
  current, generation-matching `effective_processing` report; they clear with
  it on seek, fallback or replacement. Omitted for non-Dolby-Vision sources. A
  tone-mapped SDR play has no `active` badges, but its `details` still say what
  the source carries and that none of it reaches an SDR picture; when processed
  SDR was declined for the play, those rows also name the decline reason.
  `dv_metadata` (omitted for a non-DV source, and for a processed HDR10 or
  SDR delivery, whose rows ride `effective_processing`) is the Playback info
  `Dolby Vision metadata` row: `{in_file: {levels, cm_version, text},
  applied: {levels: [{level, partial?}], text}, left_for_display: {levels,
  delivered?, text}}`. Clients render each sub-row's `text` in that order
  (`tests/playback/playback-info-fields.json`). `in_file.levels` is `null`
  and its text `Unavailable` until the title's levels are recorded
  (`plurx_dv_levels_v1`); `left_for_display.delivered` is `hdr10` or `sdr`
  when the delivery carries no Dolby Vision metadata. A replacement session never inherits its predecessor's; it
  carries its own, in its create response and in the `prepare` control action
  that announces it. The route comes from the selected processing plan, so a
  processed-HDR10 play is described as one before its first window report.
- `hdr10plus` (omitted for a title the scan did not find HDR10+, unless its
  re-encode carries generated HDR10+) is the Playback info `HDR10+ metadata`
  row: `{delivered: {carried, text}, for_display: {carried, text}}`.
  `delivered` says whether the stream carries ST 2094-40 metadata: copied from
  the file, carried into a re-encode (VOD encodings of the HDR10 grade),
  generated by Cinema from a Dolby Vision title's base-layer pictures (one set
  per shot, for a display that reported no peak), or not carried with the
  reason.
  `for_display` follows the client's `display.hdr10plus`, and never claims the
  metadata reaches a display that was not sent it. Omitted for a re-encode
  whose owner is another node, which cannot say whether it carries it.
  Clients render each sub-row's `text` in that order.

| Status | Code | When |
|---|---|---|
| 400 | — | `playback_id` outside 1–128 safe characters |
| 400 | — | `unknown native subtitle track` / `the selected subtitle requires burn-in` |
| 409 | — | `request_id` was already used for a different session intent |
| 410 | `live_presentation_removed` | `presentation` is anything but `"vod"` |
| 410 | `media_session_ended` | the idempotent session was already released |
| 422 | `hdr_subtitle_burn_refused` | the resolved plan delivers HDR without the burn, so burning would discard that grade. Judged after `resolve_plan`, against the no-burn delivered range — not against the source `hdr` column, and not exempted by a transcode verdict. The M6 preparation candidate is refused the same way |
| 503 | `startup_timeout` + `Retry-After` | the create's owner is still working, or an identical request (same `request_id`) is: re-post the same body; the retry joins that owner |
| 503 | `transcode_capacity_pending` + `Retry-After` | a hardware slot, CPU share or queue position is taken; a retry of the same request can succeed |
| 503 | `transcode_height_unavailable` | this worker cannot encode the requested height now; ask for a smaller one rather than re-posting (no shipped client re-asks yet: each ends the start on the `create_capacity_terminal` surface row) |
| 503 | `transcode_scratch_exhausted` | this start's scratch grant is larger than the configured ceiling; no retry can succeed |
| 503 | `replacement_expired` | the replacement start spent its own deadline before provisional work finished |
| 503 | `media_session_handoff_pending` | the predecessor owner has not finished handoff; on a continuous start, `pending_session_id` names the session this request already owns: repeat the same request to receive it, or `DELETE /api/v1/hls/{session}` when giving up |
| 503 | `media_session_superseded` / `playback_target_superseded` | the client has since settled on a later destination |
| 503 | `media_session_overloaded` + `Retry-After` | too many session starts already active for this user; the caps free as this user's other starts activate or end |
| 503 | `media_owner_transition` + `Retry-After` | the ingress or the chosen worker lost serving authority, a worker did not answer, or the session's durable owner could not be committed in time; re-post the same body. Every create 503 carries a code; one with no more specific cause carries this one |

**Start budget.** A client sends `X-Plurx-Startup-Remaining-Ms`: what its
own start sequence has left, in milliseconds, on every attempt. The server
answers within that or within **10 s, whichever is less** — it never holds one
create longer than 10 s, whatever the header says — and a create without the
header gets the 10 s. `0` is answered `startup_timeout` at once. When the
allowance ends first, the answer is `startup_timeout` with `Retry-After`, but
the start itself is not abandoned: once the create holds its durable
`request_id` claim it runs on to activation for as long as the viewer can
still take the answer — the header's whole remaining time (unclamped) plus one
re-post, inside the claim's 60 s window — and a re-post of the same body with the same `request_id` — on any
node — waits for that owner's activation (bounded by the new attempt's own
allowance) and answers with it, rather than starting a second encoder. A
client with more time left than 10 s therefore re-posts on `startup_timeout`;
one with none left stops.

**The deprecated bridge.** `GET /files/{id}/hls/start` accepts `height`,
`start`, `audio`, `copy=1`, `aac=1`, builds a create body and calls the same
handler. It supplies `playback_id` as `legacy:{username}:{file_id}` — so every
legacy start by one user on one file supersedes the last — and hard-codes no
capabilities document, no burn, and `preserve_dolby_vision: false`. With no
capabilities it lands on the trust path with every other pre-caps client. New
clients should not use it.

### 9.2 Playlists and segments

All playlists are `application/vnd.apple.mpegurl` with `Cache-Control:
no-store`, and relay to the owning cluster node when this node is not the
owner.

An Android prepared scalar VOD successor can use
`index.m3u8?native=2`. Its durable route selects a single-variant wrapper
whose child remains the immutable `index.m3u8` without the query. The wrapper
has no subtitle group or codec declaration. Its optional `FRAME-RATE` is a
conservative bound from the exact attachment's verified fitted-index sample
cadence, rounded upward through the client's Float representation; source
average FPS is not a substitute. Missing cadence leaves the rate absent.
Older handlers may return a bare media playlist or reject this value. The
single-variant timing contract requires an owner that serves the wrapper.

A prepared successor carrying its predecessor’s native subtitle catalog uses
`index.m3u8?native=2&acquisition_start_ms=…`. The durable session selects
this master shape. Its subtitle names and order come from the predecessor,
and each rendition URL resolves the same embedded stream or stored track on
the current file revision. For scalar VOD, the video child carries the
acquisition point. The owner refuses the request if a relay loses that
point. Split presentations keep their existing video and audio child URLs.

`master.m3u8` takes `?subtitle=` (initially selected rendition) and
`?diagnostic=` (`video-only`, `video-only-codecs`, `video-only-range`,
`video-only-hdr`). The diagnostic modes only *remove* declarations and never
expose another resource. Ordinary masters declare HLS version 7; version 10 is
used only when `SUPPLEMENTAL-CODECS` is declared, because advertising that
from a version-7 master makes AVPlayer reject an otherwise valid Profile
8.1/8.4 rendition.

Before a master is published, Cinema reads the exact initialization object for
that session and validates its fMP4/HEVC codec description. The inspection is
part of the existing five-second response-publication budget and is fenced to
the same owner as the playlist response. It never falls back to scanner-guessed
codec metadata when the published init cannot support that claim.

`GET /hls/{session}/{segment}` serves `init.mp4`, `segNNNNN.ts` or
`segNNNNN.m4s` and nothing else. Content types follow Apple's HLS authoring
profile — `.ts` → `video/mp2t`, `.m4s` → `video/iso.segment` — because
labelling an `.m4s` as `video/mp4` still decodes but can make AVPlayer's
multivariant validator reject the rendition before opening the decoder.

Segments carry `ETag`, `Accept-Ranges: bytes` and `Cache-Control: private,
max-age=3600, immutable`, and honour `Range`. `If-Range` is stricter than
`If-None-Match`: only an exact **strong** entity-tag authorizes a partial
representation, and weak tags, dates and malformed values all fall back to a
complete 200. `init.mp4` inspection is bounded at 1 MiB. A larger, short, or
malformed init is an invalid publication rather than a truncated response or a
best-effort success.

| Status | Code | Meaning |
|---|---|---|
| 404 | — | `segment not found` |
| 502 | `hls_init_invalid` | Published init bytes are malformed, incomplete, oversized, or missing a required codec record; terminal for this session |
| 502 | `hls_init_unsupported` | The init is valid fMP4 but its codec/sample-entry layout is unsupported; terminal for this session |
| 503 | `startup_timeout` | The session's initialization media is still pending inside the bounded playlist publication window |
| 503 | `init_inspection_unavailable` | Storage or inspection capacity could not provide a trustworthy init reading; a bounded retry is reasonable |
| 503 | `segment_pending` | still being produced; retry shortly |
| 503 | `response_snapshot_capacity` / `response_publication_timeout` | node-side capacity |
| 503 | `media_owner_transition` | a successor may still arrive |
| 410 | `media_owner_lost` | no successor is coming |
| 410 | `media_session_ended` | gone; waiting will not help |

The two owner errors carry `{film_position_ms, film_frontier_ms,
reopen_required, continuous}` so a client that stops waiting knows where to
reopen. `continuous` is always `false` — a recovered session is renumbered
across an `#EXT-X-DISCONTINUITY` — and `media_owner_lost` is a 410 rather than
another 503 so that a client understanding no code at all still reads "gone"
and stops waiting.

A rolling session whose producer fails for good while its owner is alive and
serving (before its first publication, or later for want of capacity) is not
an owner loss, and the owner never takes over its own route. The owner ends the
durable route once the worker has retired, within a lease tick or two, so
requests read `media_session_ended` instead of waiting on
`vod_resurrection_unavailable` for a takeover; the client's fresh create is
placed again, possibly on another node. A rolling session whose worker is gone
for any other reason (a restart, a lost lease, lost serving authority, a
process that is shutting down, a cancelled start) keeps a retryable 503 until a
survivor claims it or maintenance retires the expired route; it is never
rebuilt as VOD, because that is not the presentation it was serving.

### 9.3 `GET /hls/{session}/status`

Registered outside the `{segment}` catch-all: a static path segment wins over
a parameter regardless of registration order, and `status` is not a valid
segment name anyway.

The body is an **untagged** two-arm enum, so existing live clients see the
object they already consume, with only additive optional keys such as
`sent_stream`. VOD is the primary
presentation, and its arm carries `producer_state`, `producer_hold`,
`producer_decision`, `published_end_ms`, `ready_ahead_end_ms`,
`fetched_end_ms`, `ahead_seconds`, `materialized_segments`/`_bytes`,
`planned_segments`/`_bytes`, `working_set_bytes` and its budget, `admitted`,
`delivered_bytes`, `delivered_bps`, `suspended`, `final`, and `sent_stream`
(§9.7), the session's description of what it sends. The rolling
(`presentation: live-recovery`) arm carries the same `sent_stream` once the
session has recorded its plan.

Selected finite software producers also expose optional `resource_service`:
`generation`, `phase`, `unit`, `completed`, `units_per_second`, `interval_ms`,
`advancing_samples`, `deadline_slack_ms` and `queued_bytes`. Metrics are tagged
`{"state":"known","value":...}` or `{"state":"unknown","value":"reason"}`.
Only fresh durable output advances this observation. Startup, pacing and
retained-cache reads do not establish encoder capacity; unknown speed is never
zero. Media-millisecond rates divided by 1000 give realtime multiples. The web
player's Producer row displays this diagnostic when present; older responses
retain their existing display. It conveys no reservation or compatibility proof.
Continuous VOD may also report `audio_resource_service` with the same shape.
It comes from the attached shared AAC producer and uses that soundtrack's
media clock and generation.

`published_end_ms` and `ready_ahead_end_ms` answer different questions.
`published_end_ms` is how much of the title exists, measured from segment 0;
`ready_ahead_end_ms` is the end of the contiguous run measured from the
segment *this client* was last served. A far seek materializes segments past a
hole, so `published_end_ms` can sit behind the playhead while real media is
available ahead of the client.

`delivered_idle_ms` is computed on the VOD arm and deliberately **not
serialized** there: Apple's starvation detector refuses to fire unless the key
is present and at least 16 s, so publishing it would arm an automatic session
reopen for every VOD viewer as a side effect of adding a measurement.

The rolling arm adds the encoder-side detail — `speed`, `recent_speed`,
`out_time_ms`, `progress_idle_ms`, `producer_exit_*`, `hold_reason`,
`resume_below_*`, `readrate`, `suspend_count`, the lease and control fields,
and the client's own reported position and runway.

### 9.4 Teardown

`DELETE /hls/{session}` returns **204** on success and 503 when the release
could not be settled. It is idempotent — deleting a session that has already
gone is a success, because the caller's intent ("this must not be running") is
satisfied either way. There is no 404 arm.

It is capability-authenticated for a specific reason: a browser sends it from
a closing tab with `fetch(…, {keepalive: true})`, and a keepalive request
cannot set headers. Requiring a bearer would make the DELETE undeliverable at
exactly the moment it matters, and the stream would then hold its encoder —
and its hardware slot — for the idle timeout plus a reaper tick with nobody
watching.

### 9.5 How to read the status

**Healthy**: `producer_state: "running"` (or `vod`/`complete` for an
already-materialized title), no `producer_hold`, `admitted: true`,
`ahead_seconds` comfortably positive and growing, `ready_ahead_end_ms` ahead
of `fetched_end_ms`, and on the rolling arm a non-null `delivered_bps` with a
small `delivered_idle_ms`. **`recent_speed` at or above 1.0 is the one to
trust** — the cumulative `speed` can look fine while the recent rate has
collapsed.

**Trouble**: `producer_state: "failed"` flattens every failure to one word, so
`producer_decision` is the only part a client can act on, because it says
whether retrying could ever work. A `hold_reason` is **not** a failure:
`demand`, `time`, `bytes`, `ahead` and `working_set` all lift as the client
consumes what it has; `global` waits on total scratch across every session;
`no_room` is the one nothing the client does will clear. A rising
`suspend_count` with a currently-clear state is a flapping session that
happened to look healthy at poll time. `progress_idle_ms` growing while
`recent_speed` is stale is the decisive signal that the producer has stopped
emitting samples entirely — `-1` there is explicit unknown, not zero. And
`published_end_ms` behind the playhead is not by itself a fault; check
`ready_ahead_end_ms`.

### 9.6 Continuous quality families

A continuous-quality session is one public session whose master carries a
*family* of verified video rungs and one shared AAC rendition, so a quality
change switches renditions inside the session instead of opening a successor.
Every route below is separate and versioned: ordinary start, control and
Library-channel JSON are unchanged, and an older server answers the new paths
with 404 rather than silently dropping the family request.

**`POST /files/{id}/hls/continuous-candidates`** — read-only; no encoder
starts. The body is `{version: 1, start}`, where `start` is the ordinary create
body (§9.1). `start.caps` must be a current, non-empty capabilities document
(else 400 `continuous_catalog_requires_caps`), and `copy`, `hdr10`, a
`subtitle_burn` or a non-`vod` presentation are refused with 400
`continuous_catalog_incompatible`. The answer is `{version: 1, candidates[],
pairs[]}`: at most 32 worker-catalog candidates that are dispatchable, complete,
normalized SDR encodes, each paired (`primary_candidate_id`,
`companion_candidate_id`) with the nearest rung of a different height and raster
on the same node. A missing file is 404; 32 concurrent reads per node bound the
route and the 33rd is 503 `continuous_catalog_busy`.

**`POST /files/{id}/hls/continuous-sessions`** — the body is `{version: 1,
controlled?, family_generation, primary_candidate_id, companion_candidate_id,
start}`. `family_generation` is a UUID, the two candidate ids differ, `start`
carries caps and is neither copy, HDR10 nor burned-subtitle; anything else is
400 `continuous_family_start_incompatible`. The nested start walks the ordinary
create path, including its errors and startup budget. Success is
`{version: 1, playback, quality}`: `playback` is the ordinary `StartResponse`,
whose playlist is the family's multivariant master, and `quality` is
`{generation, control_epoch, schedule_url, family_url}` naming this session's
`quality-schedule` and `quality-family` paths. Reading the new owner back can
answer 503 `continuous_family_owner_timeout`, or 409
`continuous_family_owner_missing` / `continuous_family_owner_changed`.

Version 2 creation requires `controlled: true`. It keeps the same candidate pair
and response envelope, but prepares only primary video and shared audio for
startup. The companion begins after the owned primary reports a durable
`presented` transition. A version 2 family has `family_revision: 1` and one
video row initially; once the companion init is verified it adds the second
row at revision 2. Family identity, primary and audio rows remain stable.
Clients refresh `quality-family` on owned media requests or quality intents,
accept only additive revisions, and update the existing player levels without
reloading the source. Version 1 retains its full-pair startup contract.
A 503 `segment_pending` retains the same family, URL and original preparation
deadline; it is not permission to delete and recreate the producer.

**`GET /hls/{session}/quality-family`** — `application/json`, `Cache-Control:
no-store`, at most 32 KiB, relayed to the owner like a playlist: `{version: 1,
family_id, mode, master, video[], audio}`. `mode` is `autonomous_reserved` or
`controlled`. Each video row names its `candidate_id`, `rendition_id`,
`init_id`, actual `width`/`height`/`codec`, `timescale`, `frame_ticks`,
`segment_ticks`, `peak_bps`, `sustained_bps` and relative `playlist`; `audio`
names the shared rendition the same way. `peak_bps` is the per-object
publication ceiling (an object over it is refused); `sustained_bps` is the rate
the rendition needs from a link (the encoder's VBV cap, or the soundtrack's
configured rate), which clients cost Auto by. `sustained_bps` is in the served
bytes only, never in the durable family descriptor, and a client treats it as
optional. Every value comes from the init-verified family, never
from scanner metadata. An ordinary session answers 404; an ended or lost owner
answers the §9.2 410s.

**`GET /hls/{session}/{role}/{rendition}/index.m3u8`** and
**`GET /hls/{session}/{role}/{rendition}/{kind}/{object}`** — the family's
child media, under the parent's capability and response fences. `role` is
`video` or `audio` and `rendition` a 64-hex rendition id; `kind` is `init` with
a 64-hex `object` + `.mp4`, or `segment` with a canonical decimal index +
`.m4s`. Any other spelling is 404 before the session is touched. Segments
carry the §9.2 entity-tag, range and status contract.

**`POST /hls/{session}/retain-output`** — the player's mid-playback "keep a
reusable copy: off" switch. The body is exactly `{"retain_output": false}`
(unknown fields, `true` or a malformed session id are `400`; there is no
re-enable). The session's owner abandons its rolling retained collection,
drops a complete-output hand-off it has not yet published, and cancels a
complete-output row this session's own start created; a row another start
queued first is not this session's and stays. `204` on success (repeat-safe),
`404` for an unknown session, `410` for one that has ended, `503` with
`Retry-After` when the route or owner cannot be read. A non-owner relays it
over `/internal/cluster/media/sessions/retain-output`. At create, the same
choice is `overrides.retain_output: false`; it is parsed whether or not the
body carries caps, is never persisted, and so a takeover or resurrected
session follows the server setting.

**`POST /hls/{session}/quality-schedule`** — one strict versioned ledger
exchange: `{version: 1, generation, control_epoch, attachment, transition?,
frontier?, window?}`. `attachment` is `{client_instance_id, lifetime_id,
attachment_id, family_id}`. `transition` is a ledger command (`prepare`,
`scheduled`, `appended`, `presented`, `cancel_unappended`, `recovery_owned`,
`disposed`) whose generation, epoch and attachment repeat the envelope's; a
`prepare` requires `frontier` `{timescale, through_tick}`, and `window`
`{transaction_id, frontier}` stands alone. With neither it is a ledger read.
Success is 200, `Cache-Control: no-store`, `{version: 1, generation,
control_epoch, attachment, revision, terminal?, receipt, ledger}`: a replayed
command returns its original `receipt`, separate from the current `ledger`.
The exchange is bounded to 12 s, relays to the owner node when this node is not
it, and on an ended session reconciles non-media commands against the durable
ledger on whichever node receives it.

| Status | Meaning |
|---|---|
| 400 | Malformed or invalid envelope, or a session id that is not a UUID |
| 404 | No such session |
| 409 | Generation, epoch or owner mismatch, or the ledger refused the command; retrying the same request cannot succeed — settle with one ledger read |
| 410 | The session ended or its lease lapsed, or a media-advancing command reached an ended session |
| 425 `owner_transition` | The route's publication handoff is unsettled; a control-error body `{code, message, generation, control_epoch, retry_after_ms: 500}` |
| 429 + `Retry-After: 1` | The node's 64 in-flight schedule owners, this session's 32 admissions per second, or the node's 512 per second are exhausted |
| 503 + `Retry-After: 1` | Store, deadline, relay or owner transition: the same request may succeed shortly |

A Library-channel session additionally answers the control plane's own
refusals (503 `control_unavailable`, 410 `channel_unavailable`) before any
ledger work.
Nothing that may succeed on a retry answers a 4xx other than 429, because
clients settle any other 4xx as a final refusal and would silently cancel the
viewer's change.

### 9.7 `sent_stream` — what the server sends, on every playback response

One optional object, the same type everywhere, describes what the server is
sending for one playback session. Players draw the "Sent" (or "Planned")
column of Playback info from it and from nothing else. It is carried by:

| Response | When present | `session.kind` / `session.id` |
|---|---|---|
| `GET /hls/{session}/status`, VOD arm (§9.3) | Every VOD session, encode or copy | `hls` / the session id |
| `GET /hls/{session}/status`, rolling live-recovery arm | Once the session has recorded its plan (every session a start builds) | `hls` / the session id |
| `GET /stream/{id}/status` (§8.3) | Once the remux's plan is recorded | `progressive` / the `?stream=` id (see below) |
| `GET /live-tv/sessions/{capability}/status` (§17.4) | Once the delivery plan exists | `live_tv` / the session id |
| `GET`/`POST /files/{id}/decision` (§7) | Only for `delivery.mode = direct` | `direct_file` / the body's `file_id` as a decimal string |

A remux or transcode decision carries none: its session does not exist yet,
and the session's status describes it. On the HLS status the rolling arm and
the VOD arm carry the same object; the activity listing does not.

```json
"sent_stream": {
  "session":   {"kind": "hls", "id": "…"},
  "rendition": "…",
  "packaging": {"value": "hls", "basis": "planned"},
  "container": {"value": "fmp4", "basis": "planned"},
  "video": {
    "action":        {"value": "encode", "basis": "planned"},
    "codec":         {"value": "hevc", "basis": "planned"},
    "profile":       {"value": "main10", "basis": "planned"},
    "width":         {"value": 1920, "basis": "planned"},
    "height":        {"value": 1080, "basis": "planned"},
    "dynamic_range": {"value": "hdr10", "basis": "planned"},
    "dolby_vision_profile": {"value": 8, "basis": "planned"},
    "bitrate_bps":   {"value": 8000000, "basis": "planned"},
    "frame_rate":    {"value": {"numerator": 24000, "denominator": 1001}, "basis": "planned"}
  },
  "audio": {
    "action":       {"value": "encode", "basis": "planned"},
    "source_index": {"value": 1, "basis": "planned"},
    "codec":        {"value": "aac", "basis": "planned"},
    "channels":     {"value": 2, "basis": "planned"},
    "bitrate_bps":  {"value": 192000, "basis": "planned"},
    "language":     {"value": "eng", "basis": "planned"}
  }
}
```

Rules a reader can rely on:

- **HDR10+ is an attribute of `dynamic_range`.** `video.hdr10plus` (`copied` ·
  `carried` · `generated` · `not_carried`) says whether an `hdr10` picture
  carries HDR10+ dynamic metadata, in the vocabulary of the decision's
  `delivered_hdr10plus`. Absent is no answer: no HDR10+ involved, or a
  re-encode whose writer has not reported yet — the start response's answer
  then stands.

- **Keyed.** `session` is always present, and `session.id` is always a JSON
  string: a direct-play key is `"42"` while the decision's `file_id` is the
  number `42`. A client discards a description whose `session` (or, within an
  HLS session, `rendition`) is not the one it is playing, so a late answer
  from a previous session is never drawn.
- **The audio is the default soundtrack.** A split HLS presentation offers one
  soundtrack per source track; `audio` describes the one the master marks
  `DEFAULT=YES` (the requested track, otherwise the first). A player may
  switch, so a client compares `audio.source_index` with the track it has
  selected and drops `audio` when they differ.
- **Progressive key.** A progressive remux is keyed by the client's
  `?stream=` id, and a seek re-opens the remux under the same id, replacing
  the description with the new remux's. A client that changes the audio track
  or anything else about the remux opens it under a new id, or the status may
  briefly describe the previous remux under the same key.
- **Every value is optional and attributed.** Each value is
  `{value, basis}`; `basis` is `planned` (what the server decided to produce)
  or `sampled` (what it observed in its own output). **No producer sends a
  sampled value today**, so every basis is `planned` and clients draw
  "Planned"; `sampled` is reserved for output the server measures, and a
  client draws "Sent" only when one appears.
- **Unknown is absent.** A producer that does not know a value sends no key
  for it, and never sends the source's value in its place.
- **A copy is a fact, not a copy of values.** `action: copy` means the track
  is sent as the file has it: draw the source track ("Original track") for
  every value the copy leaves unchanged, and expect no codec, size, rate or
  channel values for it. A video copy can still change its signalling — strip
  Dolby Vision to its HDR10 base, convert Profile 7 to 8.1, refit it — so VOD,
  rolling and progressive copies carry the planned `dynamic_range` and, when
  Dolby Vision survives, `dolby_vision_profile`. Draw those instead of the source's.
  `packaging: file` (direct play) means the whole file is sent unchanged;
  there are no `video` or `audio` objects.
- `source_index` and `language` identify the selected audio track, so they
  appear for either action.
- **A copy may carry another track of the same program**, such as a film's own
  Atmos E-AC-3 in place of its TrueHD. `source_index` still names the selected
  track; the copy then has `codec` and `channels`, and they describe what is
  sent.
- `audio.object_audio` (`truehd_atmos` · `eac3_joc` · `dts_x`) says the sent
  track carries object audio. Absent means it carries none, as an encode never
  does, or that the server does not know.

Vocabularies: `packaging` `file | progressive | hls`; `container`
`fmp4 | mpegts`; `action` `copy | encode`; codecs are ffmpeg names (`h264`,
`hevc`, `aac`, `eac3`); `profile` is the server's encoder profile name (`main10`,
`high`, `constrainedbaseline`); `dynamic_range` `sdr | hdr10 | hlg | dolby_vision`
(HDR10+ reads `hdr10`, as in the decision); `dolby_vision_profile` is the
profile number the sent bytes carry; `bitrate_bps` is a target average in bits
per second, the encoder's target rather than a measurement (under QVBR or CRF
too).

What each producer fills today:

| Producer | Values | Basis |
|---|---|---|
| VOD encode | video codec, profile, width, height, dynamic range (the delivered grade: a Dolby Vision plan to SDR reads `sdr`, one to Profile 8.1 reads `dolby_vision` / 8), bitrate, frame rate; audio from the typed delivery | planned |
| VOD copy | video `copy` with dynamic range and Dolby Vision profile; audio from the typed delivery, else `copy` or `encode` with codec `aac` | planned |
| VOD split soundtrack | the default soundtrack's own recipe: `encode` AAC with channels and bitrate, or `copy` for a prepared source or TrueHD copy | planned |
| Rolling HLS encode | video codec (the sample-entry family the master's CODECS name), width and height (the master's planned output size), dynamic range (the delivered grade, as Start reports it); audio from the typed delivery, else `encode` AAC when the producer runs the legacy AAC arguments | planned |
| Rolling HLS copy | container `fmp4`; video `copy` with dynamic range and Dolby Vision profile (the served copy flags, as Start's badge); audio from the typed delivery, else `copy` or `encode` AAC | planned |
| Progressive remux | video `copy` with the decision's dynamic range and Dolby Vision profile; audio from the typed delivery, the AAC 2.0 256 kb/s fallback, or `copy`; no `audio` when the requested track does not exist | planned |
| Live TV | container; encoded video codec, plus the profile when the encoder command pins it (`high` on the software encoder, `constrainedbaseline` for a decoder that needs it), and width and height when the plan scales; encoded audio codec | planned |
| Direct play | `packaging: file` | planned |

A rolling encode omits the video bitrate and profile (the session does not
record them), the frame rate (the session freezes the source's rate, and a
contract that normalizes geometry may change the output's) and the container
(a retry may change the muxer). Its audio
is absent when the session records neither a typed delivery nor the legacy
AAC encode. Live TV omits an encoded track's channel count (the plan holds a ceiling the
encoder may lower), a hardware encode's profile (the encoder's own default),
an encode's dynamic range, the frame rate (no filter fixes it) and an unscaled
encode's frame size (the tuner's, only probed). The older
`stream_format` object on the VOD status stays unchanged for existing
clients.

---

## 10. Playback — the control protocol

`POST /api/v1/hls/{session}/control` is one bounded exchange. The session UUID
is the capability; `generation`, `control_epoch`, `client_instance_id` and
`sequence` are mutation fences. Body ≤ **16 KiB**, the whole exchange wrapped
in a **4-second** deadline, minimum interval 250 ms, advertised cadence
5000 ms.

An accepted public control response may include `effective_processing`, using
the same completed-processing report as Start. Its `generation` is the current
playback incarnation, and the report applies only to the delivered HDR10
selection. Clients clear a previous report when an accepted response omits it;
saved Developer preferences alone do not establish applied processing.
A processed HDR10 or SDR report also carries the Playback info rows that
describe it, built by the session owner and cleared with the report:
`dv_metadata` (as in `enhancement`, with `applied` naming L1 for a display
mapping and the grade's trim level, L8 (with L10 when the title has it) on CM v4.0
or L2 on CM v2.9, marked
`partial` when only some shots were trimmed) and `display_target`:
`{reported_peak: {nits, source}|null, reported_peak_text, state:
{state: "targeted", mapped_nits} | {state: "already_fits", bucket_nits} |
{state: "not_targeted", reason}, mapped_for_text, title_peak_nits,
title_peak_text}`. The owner relays them in a second bounded private header
(4096 bytes, ASCII with JSON escapes) beside the report, so an older
ingress still parses the report; during a mixed-version upgrade such an
ingress passes the extra header through to the client unread, and clients
ignore it. A current ingress removes it and attaches the rows only to a
report it accepted for the current generation.
`gpu_decoded: true` says the window's source pictures were decoded on the GPU
(VA-API); it is omitted for a software decode, including the helper's own
fallback when the node's device cannot decode HEVC Main10 or the renderer
cannot import its surfaces.
The owner relays this optional report in a bounded private response header
(4096 bytes), keeping the internal control JSON body compatible with older
peers. The ingress validates the incarnation and HDR10 selection before public
projection; a missing or stale header omits the report.

An accepted public response may also include
`processing_skip: {generation, reason}` when the optional processed-DV upgrade
kept the ordinary stream. `reason` is at most 512 Unicode characters and
contains no control characters. It distinguishes unsupported hardware,
waiting title/recipe qualification, quality refusal and preparation/admission
failure. It does not establish that any processing was applied. The owner
relays it through a private header bounded to 4096 bytes; ingress validates
the generation before projection. Clients clear an omitted or stale report,
retain the original enhancement facts and active badges, and explain only
inactive enhancements for their current generation.

While an optional upgrade is pending the response may also include
`enhancement_status: {generation, stage, reason_code?, reason?, blocking?}`,
the player's stage timeline (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md).
`stage` is `first_frame` (waiting for the first frame), `qualifying` (waiting
for the title's quality measurement), `preparing` (the processed trial) or
`declined`; staged is the `prepare` action and active is
`effective_processing`, so neither repeats here. A staged successor the server
takes back before the switch (its capacity was needed, or it expired) is
reported as `declined` with its reason. The reason code `capacity_busy`, sent
only with `preparing`, means the upgrade is waiting: neither this server nor a
peer has room for it now. It is retried while the session plays, `reason` says
what is busy, and there is no `processing_skip` meanwhile, because nothing has
been refused for this play. A client that keeps the last stage when a response
omits it must drop this one. The reason code `dv_no_full_layer`
means a complete scan ruled out full-layer reconstruction. The web player
shows the explanation in Playback info without a decline badge. The layer
may be minimal or inconsistent. Only `el_kind: "mel"` confirms MEL.
`blocking` is
`{type: "job", kind, file_id, job_id?}` (the title scan, named for View job),
`{type: "slot_trial"}` or `{type: "awaiting_first_frame"}`. It rides its own
private header, so an older ingress drops it and the response is what it was.
`processing_skip` is otherwise unchanged and still carries the reason text.

The request reports what the client is doing — `demand` (`active` · `hold` ·
`end`), `position_ms`, `buffered_from_ms` (absent means *no contiguity
evidence*, not a hole), `buffered_through_ms`, `playback_rate`,
`render_state`, `seek_target_ms`, `observed_download_bps` — plus its
`selection`, optional `capabilities` and `observation`, an optional
`acknowledgement`, and `supported_actions`.

Buffer observations and seek intent are independent. A forward or backward
seek may report the old buffer alongside a new `seek_target_ms`, or the new
buffer before `position_ms` catches up; both are accepted, not `invalid_control`.
Both the delivery view and producer pacing count only buffer covering the
destination as runway. When `buffered_from_ms` is absent, coverage is inferred
from the observed position forward, never across a backward seek gap. Numeric
bounds, ordered buffer endpoints, seek-state pairing, and identity fences
remain enforced. A malformed request still returns `400 invalid_control`
with `invalid_field`; the web client retains that field in its error log.

`selection` is `{quality, audio_track?, subtitle, audio_offset_ms, codec,
dynamic_range}`. `quality` is tagged: `{"mode":"auto"}`,
`{"mode":"original"}`, or `{"mode":"manual","height":N}`. `subtitle` is
`{mode, track?}` with `mode` in `off` · `native` · `overlay` · `burn`, where
`off` must carry no track and every other mode must carry one.

`acknowledgement` is `{action_id, state, …}` with `state` in `metadata_ready`
· `buffer_ready` · `committed` · `failed` · `aborted`. `committed` requires
**both** `first_frame_unix_ms` and `committed_media_origin_ms`: between
`prepare` and `committed` the server's intent can move, and an acknowledgement
carrying only an id cannot distinguish a client that committed to the current
offer from one that committed to a stale one. The origin is what makes a
commit evidence.

`supported_actions` is how a client declares what it will apply. **Absent or
empty means passive, and the server may then return only `none`** — it never
sends an action the client did not name. Unknown names are ignored rather than
refused.

The response carries `accepted_sequence`, `server_time_unix_ms`, a `lease`
(`state`, `renew_after_ms: 5000`, `expires_at_unix_ms`), a `delivery` view —
the same vocabulary as the status route, in a shape a client polls anyway —
an `effective_selection`, and one `action`:

| Action | Meaning |
|---|---|
| `none` | The only action a passive client is always safe to receive |
| `hold` | Production is deliberately not advancing, and this is **not** a failure. `revisit_after_ms` is 5000 for every reason except `no_room`, which is 20 000, because nothing the client does clears node capacity. It is a revisit contract, not an expiry: a hold never escalates to a terminal |
| `terminal` | Production stopped for a reason retrying cannot change. Ends the failed production attempt; a 404 or a 410 alone does not authorize discarding a usable buffered player |
| `retry_resource` | Stopped for a reason that may not recur; retry on the server's cadence |
| `prepare` | A successor session is staged, addressed exactly as its own create response would address it, including its `enhancement` (omitted when the staged successor has none) so a switch keeps the FEL / RPU / DYN indicator. The only action that is a transaction rather than a report, so it is recorded and replayed exactly rather than recomputed |

Production holds do not veto bounded client presentation repair. An active
client explicitly reporting `render_state: stalled` with substantial loaded
runway or published-but-unfetched media receives `none` instead of an advisory
hold, even when decoder state is `ready`, `unknown`, or omitted. This does not
classify the decoder as failed or authorize lowering quality. Intentional
pause and typed permanent producer decisions retain their precedence. The
producer hold remains visible in delivery diagnostics; `none` acknowledges no
server action, not successful presentation recovery.

| Status | Code | When |
|---|---|---|
| 404 | `session_gone` | not a UUID, no durable route holds this capability, or control was never advertised |
| 400 | `invalid_control` | not valid protocol v1, or a field outside the bounded contract (`invalid_field` names it) |
| 409 | `stale_control` | `generation` is no longer current |
| 409 | `owner_changed` | `control_epoch` does not match the route's owner epoch |
| 503 | `control_unavailable` | the route is unreadable, or the 4-second deadline expired (`retry_after_ms: 500`) |

An accepted terminal (`demand: end`) response is retained for 60 seconds and
replayed idempotently.

When the control plane is available it is the better surface than polling
`status`: `hold` versus `terminal` versus `retry_resource` is the server
telling the client directly which of the three it is looking at, rather than
the client inferring it from `producer_state`.

---

### Independent quality cancellation negotiation

`POST /api/v1/hls/{session}/quality-control` uses the same session capability
with a separate strict JSON envelope (maximum 4096 bytes, four-second total
deadline). It leaves existing control bootstrap/request/response shapes
unchanged. Discover first with
`{version:1,generation,control_epoch,operation:"discover"}`. The response
repeats the generation and epoch and advertises `features:["quality_cancel_v1"]`
only if both ingress and the active owner implement this endpoint. An old
ingress returns 404; an old owner's missing endpoint produces
`features:[],outcome:"unsupported"`. Owner/generation changes require rediscovery.
Continuous rendition support is not advertised by this cancellation extension.

After an accepted control exchange carrying a media intent, cancel with
`operation:"cancel_unappended"` and `identity` containing `generation`,
`control_epoch`, `client_instance_id`, `lifetime_id`, `recipe_revision`, and
`accepted_sequence`. All must match the exact planning owner; the accepted
sequence prevents a delayed cancel from reaching a later same-selection retry.
Cancellation reaches planning and registered uncommitted successors and never
retires the incumbent. Repetition does not allocate or cancel a newer owner.

`outcome:"cancel_requested"` acknowledges initiation, not completed worker or
Store cleanup. `observation_unknown` means this owner no longer has matching
cancellable work; it may already have moved to commit ownership. Neither
outcome is a `retained_current` settlement or permission to discard committed
media. `cancelled` is an exact replayable cleanup receipt: planning has exited
without a worker, or the registered successor's durable reservation and worker
have both been retired. It is still not presentation evidence or permission to
discard appended media. SQLite and replicated storage preserve the first
receipt and settlement timestamps. The cancellation marker atomically fences
late preparation admission and commit. A preparation's receipt binding cannot
change on replay or rejoin.

Receipts are bounded to 128 per active generation; exhaustion refuses new
cancellation rather than evicting an active marker. Maintenance removes receipts
only after the parent is inactive and the receipt is at least 60 seconds old,
in batches of 256. A lost cleanup observation or owner change remains unknown
until exact cleanup is acknowledged; it never fabricates retention. Client
retention settlement remains implementation work in the continuous-quality
build.

The cluster hop uses `POST /internal/cluster/media/sessions/quality-control`,
exact-write Ed25519 request authentication, an inherited deadline, and the
expected owner node. A generation/epoch/owner mismatch refuses the operation.
No user credentials are forwarded and all discovery responses are uncacheable.


## 11. Subtitles and overlays

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/files/{id}/subs/{subtitle}` | bearer | Use a numeric track index with optional `.vtt` for WebVTT. Optional `revision` reads the ready representation named by playback control. Use `stored.vtt?track_id={downloaded_subtitle_id}` for a complete saved track by stable ID. This form returns 404 for a missing ID or a track absent from the current source revision, and 400 if combined with `revision`. A track that must be extracted first and finds no CPU thread free within a few seconds answers 503 `subtitle_pending` with `Retry-After`; ask again. |
| GET | `/api/v1/subtitle-provider` | admin bearer | Configured flags, account username, automatic mode and language codes; never the API key or password |
| PUT | `/api/v1/subtitle-provider` | admin bearer | Update optional `api_key`, `username`, `password`, `automatic` and `languages`; omitted fields are retained, empty secrets clear them |
| GET | `/api/v1/subtitle-transcription/jobs/{id}` | admin bearer | Safe exact-job stage, attempt, reason and successful result identity; no paths, raw payload or child stderr |
| GET | `/api/v1/files/{id}/subtitles/search` | bearer | Required `language` query (for example `en`); movie/episode candidates with provider file ID, release, language, file match, translation and accessibility flags, plus downloaded IDs |
| POST | `/api/v1/files/{id}/subtitles/download` | bearer | Accept `{language, provider_file_id}`, revalidate against search results, acquire and return `{subtitle_index, already_downloaded}` |
| GET | `/api/v1/files/{id}/subs/{index}/overlay.json` | bearer | The `pgs-v1` overlay manifest |
| GET | `/api/v1/files/{id}/subs/{index}/overlay/{generation}/objects/{object}` | bearer | One immutable overlay PNG, addressed by content hash |
| GET | `/api/v1/files/{id}/dv/active-area.json` | bearer | The `dv-active-area-v1` Dolby Vision Level 5 active-area timeline, a caption placement hint ([design](clients/DV-LEVEL5-CAPTION-HINT.md)). `200` with `ETag`, `304` for a matching `If-None-Match`, `202 {"state":"preparing"}` while the levels job reads the title, `404` with a typed code otherwise |

The optional `revision` query is the opaque `delivery.subtitle_revision`
from the current playback-control response. It reads cached bytes only and
never starts extraction. A missing, stale or unavailable representation
answers 204 without caption bytes. A successful response carries
`x-plurx-subtitle-complete: true` for a complete track or `false` for a bounded
window. Both use absolute source cue times. A window is not permission to
stop requesting later HLS subtitle ranges; only complete-track takeover can
retire that rendition. The Shared VTT route preserves the same query and
completion semantics after its normal viewer/source authorization.

Provider routes use typed errors: `subtitle_provider_disabled`,
`subtitle_provider_credentials`, `subtitle_provider_quota`,
`subtitle_provider_unavailable` and `subtitle_invalid`. Quota responses use
429 and carry `Retry-After`; other provider refusals use 503. A stale source,
full track list or competing per-file download returns 409. Automatic mode
defaults to false; `languages` accepts one to three language codes, default
`["en"]`. A successful acquisition appends an ordinary `webvtt` subtitle
ordinal. Caption bodies are not included in file metadata responses.

AI subtitle generation and translation use the unified routes below. Older
whole-file jobs are superseded at upgrade. Their status remains readable
through the job endpoint and existing completed captions remain ordinary tracks.

`{subtitle}` accepts **both** spellings: the handler strips a trailing `.vtt`
if present and parses the remainder as an integer, so `/subs/0` (legacy) and
`/subs/0.vtt` (the documented sidecar URL) reach the same track. Authenticated
with a bearer, which in practice means `?token=`, because a `<track>` element
cannot set headers.

It validates in order: the segment parses; the file exists; the index
addresses a real subtitle stream — a **positional** lookup, so a negative
index or one past the end is a 404; and the codec is not bitmap.
`hdmv_pgs_subtitle`, `pgssub`, `dvd_subtitle`, `dvdsub` and `xsub` return
**400** with *"this is a bitmap subtitle (PGS/VobSub) and can't be shown as
text; it can only be burned in during transcode"*.

Extraction is cached on disk keyed by (file id, stream index, size, mtime), so
a replaced or re-muxed file misses. A miss writes to a temp name renamed into
place once whole, so two racing misses write identical bytes and the loser's
rename is a no-op. Without the cache, ffmpeg would read the whole source — a
full read of a 60 GB remux across the NAS — every time a player fetched the
track, which is every playback of the same film.

The overlay routes serve PGS subtitles as an application-drawn overlay rather
than a burn: `overlay.json` answers `202 {"state":"preparing"}` while the
build runs, and objects are immutable and addressed by content hash, so they
cache indefinitely.

A preparation that fails is remembered for 120 s, and asking inside that
window replays the failure rather than starting another. The answers a client
must tell apart are typed, so the status alone never decides whether to keep
polling:

| Code | Status | Retry-After | Means |
|---|---|---|---|
| `pgs_overlay_prepare_failed` | 500 | — | The preparation ran and failed: demux, I/O, a timeout, a source without a duration, or the cache could not be created or synced. Terminal; stop polling. Every failed preparation carries this code; a codeless 500 is a store or serving error around it |
| `pgs_overlay_prepare_failed` | 422 | — | The PGS stream is malformed or exceeds a safety limit. Terminal. The body keeps the older `error` and `detail` fields beside `code` and `message` |
| `pgs_overlay_capacity` | 503 | 5 | Both preparation slots are busy. The one overlay refusal worth waiting out |

A 409 means the source changed while it was being prepared, a 404 that the
overlay is switched off or the file, track or generation does not exist, and a
415 that the track is not PGS. A codeless 503 on the object route means the
generation vanished and is being rebuilt. Before these codes, a remembered
failure was a plain 503, which both native clients read as "still preparing"
and polled for ten minutes while showing nothing. Clients keep treating a
codeless 503 on `overlay.json` as a wait, for older servers.

The active-area route answers from the durable outcome the Dolby Vision
levels pass records per source generation (`dv_active_area`), never from
work done per request. A `200` body is:

```json
{"format":"dv-active-area-v1","generation":"<64 hex>",
 "frame":{"width":3840,"height":2160},"time_base":{"num":1,"den":24000},
 "runs":[{"start":0,"end":1950000,"step":1001,
          "area":{"top":0.1204,"bottom":0.1204,"left":0,"right":0}},
         {"start":1950000,"end":2316000,"step":1001,"area":null}],
 "malformed":0}
```

Run `start` and `end` are ticks of `time_base` on the source timeline of
`pgs-v1` cue times: raw source PTS minus the container's format start, so a
session's `media_origin_ms` is that timeline's value at player-local zero.
`step` is the shortest frame duration in the run, `area` the active area as
fractions of `frame` (`null` when unknown, all zero for a run without a bar),
and `malformed` the pictures whose Level 5 could not be trusted. `ETag` is
the quoted `generation`, and an `If-None-Match` naming it (weakly, in a list
or as `*`) answers `304` with no body. A miss (no outcome for the file's
current size and mtime) asks for the levels job under its usual dedupe key
and answers `202`; the source is read in the background, so a client asks
again on its next bind rather than polling. A file whose probe has not run
yet is also `202`.

| Code | Status | Means |
|---|---|---|
| `no_active_area` | 404 | Not a Dolby Vision HEVC profile 5, 7 or 8 source with an RPU, or Level 5 is zero or unknown in every picture |
| `unreadable` | 404 | The levels record is unreadable: no RPU, nothing parsable, or the read degraded after its attempt limit |
| `too_variable` | 404 | The timeline's JSON is over 256 KiB |
| `refused` | 404 | The levels were read, but the packet listing, timing, frame size or container origin cannot yield a trustworthy timeline |

Each code holds for the source generation that recorded it; a changed source
is read again. A codeless 404 means the file does not exist.

---

### Progressive English translation

Progressive speech operations transcribe English audio or translate other
speech into English. Existing operations and cached assets keep their read
and lifecycle routes. The unified API below starts new operations.

| Method | Path | Credential | Meaning |
|---|---|---|---|
| GET | `/api/v1/files/{id}/subtitle-translation/assets` | bearer | Explicit cursor page of cached assets. |
| GET | `/api/v1/subtitle-translation/operations/{id}` | bearer | Closed live operation, source-check and current-job observation. |
| PUT, DELETE | `/api/v1/subtitle-translation/operations/{id}/demands/{demand}` | bearer; `who` (see AI subtitles) | Renew or release one viewer's versioned interest. |
| POST | `/api/v1/subtitle-translation/operations/{id}/stop` | bearer | Release this account’s playback demands. Other viewers retain their demands and the track can finish in the background. |
| POST | `/api/v1/subtitle-translation/operations/{id}/retry` | bearer; `who` (see AI subtitles) | Explicit observed-state/epoch or failed-range revision CAS; heartbeats cannot undo Stop. |
| GET | `/api/v1/subtitle-translation/operations/{id}/failed-ranges` | bearer | Bounded current-view failures under a read lease and scoped cursor. |
| GET | `/api/v1/subtitle-translation/assets/{id}/manifest` | bearer | Windowed coverage/segment descriptors and a 30-second read lease. |
| GET | `/api/v1/subtitle-translation/assets/{id}/segments` | bearer | Scoped cursor page inside the requested playback window. |
| GET | `/api/v1/subtitle-translation/assets/{id}/coverage` | bearer | Scoped cursor page of accepted overlapping core intervals. |
| GET | `/api/v1/subtitle-translation/assets/{id}/segments/{segment}` | bearer | Exact bounded canonical UTF-8 JSON bytes; verify the manifest digest before decoding. |

Create, demand renewal and both Retry variants accept an optional UUID
`continuity_id`, echoed on their demand receipt. Clients retain it during
ordinary clock advancement, pause/rate changes and continuous attachment
handoffs; an actual seek/discontinuous traversal replaces it. Range claims
capture at most16 currently authorizing demand identities. A running range
may finish while one captured live traversal continues, even after its core
leaves the scheduling window. A seek or a released or expired playback demand
revokes that traversal. A separate finish demand lets the operation complete
at maintenance priority once no viewer needs the range. Source or producer
replacement and lost claim or resource authority still fence publication.
Exact replay
includes the original UUID; a client resolves an uncertain renewal before
sending the next generation with its new traversal identity.

Model self-tests count toward readiness only for the current boot and exact
engine and model files. Multilingual models translate the German fixture
into English. English-only models use the English fixture. Work mutations require AI subtitles authority (an admin, or any user while
`who` is `everyone`) and an unexpired
first-use intent; retained exact receipts replay without starting fresh work.
Responses carry a fresh `X-Translation-Server-Now-Ms` even when receipt bodies
retain their original clock.

### AI subtitles settings

One document, `subtitles.ai.v1`, controls AI subtitles. The queue's admission
reads it whenever it admits AI subtitle work: `translate_text` admits text translation,
`from_audio` admits speech translation, and `who` decides whether a non-admin's
work is admitted (`everyone`) or only an admin's (`admins`). A non-admin holds
at most two active AI subtitle operations or jobs at once; a further new start
answers `429` with code `ai_subtitles_busy`, and a start refused by `who`
answers `403` with code `ai_subtitles_admins_only`. Needed models install and
verify automatically after an administrator enables the route.

| Method | Path | Credential | Meaning |
|---|---|---|---|
| GET, PUT | `/api/v1/files/{id}/subtitles/{index}/timing` | bearer with `who` checked for PUT | Read or shift a stored AI track by `offset_ms` within ±15 seconds. The `track_id` query binds the action to the stable track. For a downloaded provider track, GET with `track_id=provider:<id>`, `sync_audio_index` (audio ordinal) and `original_dialogue=true` previews timing against a saved speech transcript of that file revision. Returns `track_id`, `audio_index`, `vtt_sha256` of the original subtitle, `rate`, `offset_ms` and `confidence`. Apply `cue_ms * rate + offset_ms` before manual trim. Missing or inconclusive speech returns 400. A stale track returns 409. The preview never changes shared timing. |
| GET, PUT | `/api/v1/ai-subtitles/preferences` | bearer | Read or save the current account's subtitle `language` and `mode` (`auto`, `always`, or `off`). Accounts without a saved preference follow the server defaults. |
| GET | `/api/v1/ai-subtitles/settings` | bearer | The document, its `revision` and each node's `readiness` for it. A node's `label` is its hostname for an admin and its node id for anyone else. Before the first save the document is derived from the older text translation, speech translation and managed transcription switches. |
| PUT | `/api/v1/ai-subtitles/settings` | admin bearer | Replace the document; the body is every field plus `expected_revision`. A stale revision is `409 configuration_conflict`. |
| GET | `/api/v1/files/{id}/ai-subtitles` | bearer | Describe the existing English track or the available AI route for this file. The optional `target` defaults to `en`. Pass `audio_index` for the soundtrack in the player. |
| POST | `/api/v1/files/{id}/ai-subtitles` | bearer with `who` checked | Start or join work with a stable `request_id`. The `auto` route can return a completed hash-matched download before using text or audio. Specify `text` or `audio` to choose a route. Audio accepts `audio_index`, a `spoken_language` override, and `quality`. Best uses the background model for item requests. A text route whose source track must first be extracted answers at once with `state` `queued` and `reason` `preparing_source`, and extracts it afterwards; keep reading the operation. If that track proves unusable, an `auto` operation changes its `route` to `audio`. |
| GET | `/api/v1/ai-subtitles/operations/{id}` | bearer | Read the current account’s exact operation, including progress and stored-track identity. |
| GET | `/api/v1/ai-subtitles/operations/{id}/cues` | bearer | Read up to 90 seconds of accepted cues and report the contiguous coverage around the requested position. |
| PUT, DELETE | `/api/v1/ai-subtitles/operations/{id}/viewer` | bearer | Update or release this account's playback demand. PUT takes `position_ms`, `playback_rate`, and optional `playback_id`. DELETE takes optional `playback_id` as a query parameter. |
| POST | `/api/v1/ai-subtitles/operations/{id}/stop` | bearer | Release the viewer's playback demand. Other viewers and the saved-track finish demand are independent. |
| DELETE | `/api/v1/files/{id}/subtitles/{index}` | bearer; `who` | Delete the AI track at the displayed index when the required `track_id` query parameter matches its stable identity. Ahead-of-time processing skips that media revision after deletion. A new explicit request can recreate the track. |

The document is `{"version":1,"download_match":bool,"translate_text":bool,
"from_audio":bool,"ahead_of_time":bool,"who":"everyone"|"admins",
"quality":"fast"|"balanced"|"best"}`; unknown fields are refused. For one
release a save also rewrites `subtitles.translation.config.v1` (`enabled` from
`from_audio`) and `subtitles.text_translation.config.v1` (`enabled` from
`translate_text`, next revision) in the same transaction, so a node on the
previous release admits the same work during a rolling upgrade.

Every node installs, by itself, what the saved document needs: with
`from_audio` installs Small and Silero speech detection. Best also installs
Large v3 for background work. `translate_text` installs the pinned Marian
bundle. Installation uses the same fenced job as repair. A node verifies
the exact current model and engine before reporting ready. A failed attempt is retried after 15 minutes, then 1 hour, then
every 6 hours.

The GET response's `readiness` is `{"nodes":[{"node_id","label","cores",
"gpu","state","reason","tested_at_ms"}],"summary":{"nodes","ready",
"downloading","failed","unsupported","unknown"}}`. `state` is `ready`,
`downloading` (`reason` `installing`, `verifying`, `waiting_for_worker` or
`queue_busy`), `failed` (`reason` is the last attempt's error code),
`unsupported` (`reason` `engine_unavailable`, `insufficient_memory`,
`insufficient_disk`, `memory_unknown` or `disk_unknown`), or `unknown` when the
node's worker observation is unavailable (`worker_observation_unavailable`) or
does not report readiness (`readiness_unreported`). `tested_at_ms` is when the
node last passed a needed model's test in its current boot; `gpu` is `null`
for now. A node whose settings need nothing is `ready`. A learner is left out:
it runs no AI subtitle work.

### Text subtitle translation and shared captions

Text translation creates a durable job from an existing subtitle track and
returns its result as a cached subtitle asset. Shared playback exposes only
committed caption metadata and bounded manifest/segment reads through the
existing import grant; it does not start work on the Source.

| Method | Path | Credential | Meaning |
|---|---|---|---|
| GET | `/api/v1/subtitle-text-translation/jobs/{id}` | bearer | Observe a translation job. |
| POST | `/api/v1/subtitle-text-translation/jobs/{id}/retry` | bearer; `who` (see AI subtitles); admin for a model job | Retry a failed job. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/captions` | import grant | Cursor page of committed captions for shared playback. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/captions/{asset}/manifest` | import grant | Playback-window coverage and segment descriptors; requires `position_ms`. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/captions/{asset}/segments/{segment}` | import grant | Bounded caption segment; requires the manifest `lease` query value. |

Creating or retrying a translation whose source track must first be
extracted, and finds no CPU thread free within a few seconds, answers 503
`subtitle_pending` with `Retry-After`; ask again.

Shared caption reads are grant-bound and revalidate the Source asset authority.
Expired snapshots require refreshing the caption page and manifest; the reads
remain independent of playback session creation.

Page and segment requests use `X-Translation-Read-Lease`. A matching ETag/304
does not renew that lease. Expired leases or moved cursors require resynchronizing
the manifest; playback position and effective operation state participate in its
ETag. Idle caches retire only after demands and leases expire. Core bytes stay
immutable while retained; retirement is an explicit snapshot boundary, and a
fresh lease may observe recomputed bytes with a newly verified digest. Root
Stop and request identities are independent of cache eviction.


## 12. Offline packages

```
        bearer auth (owner-scoped)
 ┌───────────────────────────────────────────────────────────────┐
 │  GET /files/{id}/offline-options                              │
 │        │  qualities ≤1080p · audio[] · subtitles[]            │
 │        ▼                                                      │
 │  POST /files/{id}/offline-packages   {request_id,height,…}    │
 │        │  202 (or 200 if an identical request is ready)       │
 │        ▼                                                      │
 │  ┌──────────┐  claimed by      ┌────────────┐   published     │
 │  │  queued  │ ───────────────▶ │ preparing  │ ──────────────▶ │
 │  └──────────┘  the encoder     └────────────┘                 │
 │   phase:                        phases, in order:             │
 │   waiting_for_encoder            waiting_for_source           │
 │        │                         validating                   │
 │        │                         transcoding                  │
 │        │                         extracting_subtitles         │
 │        │                         publishing                   │
 │        │                              ▼                       │
 │        │                        ┌──────────┐                  │
 │        │  any phase can fail    │  ready   │ phase: ready     │
 │        ▼                        └────┬─────┘                  │
 │  ┌──────────┐  error_code +          │                        │
 │  │  failed  │  error_message         │                        │
 │  └──────────┘                        │                        │
 │  GET /offline/packages/{id}  ◀───────┤ poll; each poll slides │
 │       (also slides expiry +7 d)      │ the expiry             │
 │  PUT /offline/packages/{id}/lease  {token: 64 hex}            │
 │       201 Created / 200 Renewed ──▶ manifest_url              │
 └───────────────────────────────────────┬───────────────────────┘
                                         │
        package-scoped capability token in the path (no bearer)
 ┌───────────────────────────────────────▼───────────────────────┐
 │  GET /offline/media/{token}/master.m3u8                       │
 │        ├─▶ …/index.m3u8 ─▶ …/segNNNNN.ts                      │
 │        └─▶ …/subs/{i}/index.m3u8 ─▶ …/subs/{i}/seg00000.vtt   │
 │  every read touches last_access_at at most once per 60 s      │
 └───────────────────────────────────────┬───────────────────────┘
                                         │ download verified
                                         ▼
        POST /offline/packages/{id}/complete   ─┐ both delete the row,
        DELETE /offline/packages/{id}          ─┘ its lease and its pin;
                                                 both always return 204
```

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/files/{id}/offline-options` | bearer | Rungs ≤1080p, tracks, and recommended indices |
| POST | `/api/v1/files/{id}/offline-packages` | bearer | Idempotent create by `request_id` |
| GET | `/api/v1/offline/packages/{id}` | bearer, owner-scoped | Poll state; also renews the expiry |
| DELETE | `/api/v1/offline/packages/{id}` | bearer, owner-scoped | Cancel and delete. Always 204 |
| PUT | `/api/v1/offline/packages/{id}/lease` | bearer, owner-scoped | Register the client's token against a `ready` package |
| POST | `/api/v1/offline/packages/{id}/complete` | bearer, owner-scoped | Same release as DELETE, named for the lifecycle |
| GET | `/api/v1/offline/media/{token}/master.m3u8` | **capability** | Synthetic multivariant playlist |
| GET | `/api/v1/offline/media/{token}/index.m3u8` | **capability** | The published VOD media playlist |
| GET | `/api/v1/offline/media/{token}/{segment}` | **capability** | One `segNNNNN.ts` |
| GET | `/api/v1/offline/media/{token}/subs/{index}/{segment}` | **capability** | `index.m3u8` or `seg00000.vtt` |

**The auth split is the design.** JSON and package ownership use bearer auth,
and every store call carries the user id, so another user's package id returns
404 rather than 403 — an opaque id leaks nothing about whether it exists. Only
*immutable child media* uses the package capability, because AVFoundation and
Media3 fetch child HLS resources autonomously and cannot be made to attach a
header.

### 12.1 States, and the lease

`state` is exactly four values, constrained by the schema: `queued`,
`preparing`, `ready`, `failed`. Only `ready` can carry a lease or serve media.
`phase` is free text; the worker writes `waiting_for_encoder`,
`waiting_for_source`, `validating`, `transcoding`, `extracting_subtitles`,
`publishing`, `ready`. Failure codes are `source_unavailable`,
`invalid_track`, `encoder_failed`, `subtitle_failed`, `other`.

The client generates its own 256-bit secret and sends `{"token": "<64 hex>"}`;
anything else is 400 `invalid_lease`. The server stores only the SHA-256 of
the decoded bytes, so the raw token never reaches the database and never
reaches a trace. One lease per package: re-sending the same token renews in
place and returns 200, the first registration returns 201, and a *different*
token is 409 `lease_conflict`.

The TTL is **7 days**, and three things slide it: a lease PUT, a status poll,
and any media read — the last throttled to at most one write per 60 seconds,
so a downloader hammering segments touches the row once a minute. When it
lapses, the media routes answer 404 `package_expired`, the same answer as a
token that never existed, and a 60-second sweep deletes the row and its cache
pin. Nothing on the device is touched.

### 12.2 Quotas

Three settings, each floored at 0, each enforced *inside* the insert's `WHERE`
clause rather than by a preceding read:

| Setting | Default | Refusal |
|---|---|---|
| `offline.max_rows_per_user` | 50 rows | 429 `quota_exceeded` |
| `offline.max_gb_per_user` | 15 GiB | 507 `quota_exceeded` |
| `offline.max_gb` | 25 GiB (node-wide) | 507 `insufficient_storage` |

Reservation uses the rung's **peak** bitrate, not the estimate. Two more
create-time refusals are not quotas: 503 `offline_disabled` and 503
`node_removed`.

`offline-options` returns every ladder rung at or below 1080p — labelled
`Standard` at 720 and below, `High` above — with `estimated_bytes` (total
bitrate) and `reserved_bytes` (peak bitrate) per rung, neither of which is a
storage guarantee. Subtitles are marked `offline_mode: "native"` or
`"unavailable"`; there is no burn-in mode here. The recommended subtitle index
is emitted only when it is a native text codec, so it is never a track the
create route would refuse.

### 12.3 Media routes

All four responses carry `private, max-age=604800, immutable` — 7 days,
matching the lease. `master.m3u8` is synthesised from the row but still opens
the package directory first, so an evicted artifact fails at the root request
rather than one child later. `index.m3u8` is verified on read and a missing or
non-VOD playlist is 410 `package_corrupt`. Segment names must match
`segNNNNN.ts` exactly. The subtitle route accepts exactly two names,
`index.m3u8` and the literal `seg00000.vtt`, and re-extracts a pruned sidecar
only when the current file row still names the same path, size and mtime the
package snapshotted — otherwise 410 `source_changed`. When no CPU thread is
free for that re-extraction within a few seconds it answers 503
`subtitle_pending` with `Retry-After`; ask again.

### 12.4 How to read a package

A healthy download is a short trajectory: 202 on create;
`queued`/`waiting_for_encoder`; then `preparing` with `phase` advancing and
`progress` climbing monotonically; then `ready` with `actual_bytes` and
`duration_ms` populated. From there the lease returns 201 once and 200 on
every retry with the same token.

What is stuck: a row that stays `queued`/`waiting_for_encoder` across many
polls has no encoder claiming it — that is capacity or a paused node, not a
client problem. A row in `preparing` whose `progress` has not moved between
polls is a wedged transcode, and `phase` names the stage. `failed` is terminal
and nothing retries it; the client must create a new package with a fresh
`request_id`. On the media side: 404 `package_expired` means the lease aged
out or the sweep ran (recreate); 409 `package_not_ready` means the client
leased too early; 410 `package_corrupt` means the published artifact failed
integrity verification and must be prepared again; and 409 `lease_conflict`
means the client lost its stored secret — since the server never rotates a
valid URL, the only way forward is to release and start over.

---

## 13. Books — publications and reading state

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/files/{id}/content` | bearer | Original book bytes, with range support |
| POST | `/api/v1/files/{id}/grants` | bearer | Mint a fixed-lifetime `open_in` capability for one book; body `{purpose:"open_in",ttl_secs:900}`; returns 201 with `{url,expires_at,grant_id}` |
| GET, HEAD | `/api/v1/grants/{token}/content` | **capability** | Original book bytes with Range and repeat-open support until expiry; unknown 404, expired or revoked 410 `grant_gone` |
| DELETE | `/api/v1/grants/{id}` | bearer, owner-scoped | Revoke the `grant_id` returned by mint; 204 on success |
| POST | `/api/v1/files/{id}/publication` | bearer | Parses an EPUB, returns a manifest, mints a session |
| GET | `/api/v1/publication/{session}/{*resource}` | **capability** | One bounded EPUB archive entry |
| DELETE | `/api/v1/publication/{session}` | bearer, owner-scoped | Closes a session early |
| GET | `/api/v1/items/{id}/reading-state?file_id=` | bearer | `{state, stale}` |
| PUT | `/api/v1/items/{id}/reading-state` | bearer | Saves a revision-bound locator; body ≤ 64 KiB |
| DELETE | `/api/v1/items/{id}/reading-state?file_id=` | bearer | Clears it. 204 |
| POST | `/api/v1/items/{id}/get-it-back` | admin | Ask Curator to download an offloaded movie, episode, season or show again (synchronous `reacquire` webhook). 200 `{matched, state, message}`; 409 `not_offloaded` / `no_external_ids` / `curator_not_configured`; 502 `curator_unreachable` / `curator_too_old` / `curator_refused_key` |
| GET | `/api/v1/items/{id}/offload-status` | bearer | Curator's current state for an offloaded title, read through and never stored (`reacquire_status` webhook). Same answer and errors as `get-it-back`; `state` also `offloading`, `offloaded`, and an unknown state is relayed as text |
| GET | `/api/v1/binge` | bearer | The caller's binge plans as Curator reports them (`plans`, `plan_shows`), plus joinable `open_plans`. Each `plans` or `open_plans` entry includes `show` (the local show item id matched by TMDB/IMDb id, or `null`). The response also includes `me` (the caller's user id) and `local` (`starting`, `asked`, `joined`, `leaving`, `invitations`, `invited`, `skips`). Wire ids become local user ids (`null` if unknown), `issuer` is dropped, `requested_by` only for members and admins. Off: 200 `{supported:false, reason}` (`upgrading`, `no_curator`, `unsupported`); 502 `curator_unreachable` |
| GET | `/api/v1/binge/shows/{id}` | bearer | One show's plan, the same way, with `show`, `me` and `local` for that show. To the person whose request the owner declined in the last 7 days, `state` is `declined` with the owner's `declined_reason`; everyone else reads `none`. 404 `show`; 409 `no_external_ids` |
| GET | `/api/v1/binge/people` | bearer | Who the caller may invite: `{supported, people:[{id, username}]}`, every other user by username (the set `start` accepts; no wire ids). Off: 200 `{supported:false, reason}` |
| POST | `/api/v1/binge/shows/{id}/start` | bearer | Start a plan: body `{from?, invite?: [user ids]}` (deduplicated, self dropped, at most 20; an unknown user is 404). 200 `{started, invitations}`; 409 `plan_exists` / `already_starting` / `not_startable`. Every binge write: 409 `upgrading` / `no_curator` / `unsupported`, 502 `curator_unreachable`, except the consent withdrawals (leave, taking a skip back, decline, withdraw), which answer whatever Curator's state and are refused only 409 `upgrading` |
| POST | `/api/v1/binge/shows/{id}/join` | bearer | Ask to join (or resume in) the show's open plan with the lowest id; body `{from?}`. 200 `{asked, plan_id}`; 409 `no_open_plan`, or `already_starting` while a start the caller withdrew on the show is still being taken back |
| POST | `/api/v1/binge/shows/{id}/leave` | bearer | Leave the show's plan, or withdraw a start. 200 `{left}`; 403 `not_a_member` |
| POST | `/api/v1/binge/shows/{id}/end` | bearer | End the show's plan: its requester, or an admin (sent with `admin: true`). 200 `{ending, plan_id}`; 403 `not_requester`; 409 `no_open_plan` |
| POST, DELETE | `/api/v1/binge/episodes/{id}/skip` | bearer | *Skip this episode* for an active member (sent once; 200 `{skipped, new}`; 400 for a special; 403 `not_a_member`), or take it back (200 `{cleared}`; Curator is sent one `unwatched` with `skip_undone`, unless the caller has watched the episode since) |
| GET | `/api/v1/binge/invitations` | bearer | `{received, sent}`: invitations to the caller and the pending ones they sent (invitees shown to their inviter only) |
| POST | `/api/v1/binge/invitations/{id}/accept` | bearer | Join the invitation's plan; body `{from?}`. 200 `{done, plan_id}`; 404; 409 `no_open_plan` / `not_pending` |
| POST | `/api/v1/binge/invitations/{id}/decline` | bearer | Turn it down (nothing sent). 200; 404; 409 `not_pending` |
| DELETE | `/api/v1/binge/invitations/{id}` | bearer | The inviter takes back a pending invitation. 204; 404 |
| GET | `/api/v1/items/{id}/annotations` | bearer | `{ratings, watchlist, favorite}`. `ratings` holds `{source, value, scale, votes?}` per source with a score (`imdb` /10, `rotten_tomatoes`, `metacritic`, `tmdb` /100), in that order, movies and shows only. It is fetched from TMDB and OMDb on first read and kept 14 days. `watchlist` is false once a listed movie is watched (or every episode of a listed show is) |
| PUT / DELETE | `/api/v1/items/{id}/watchlist` | bearer | Put a movie or show on, or take it off, the reader's watchlist. 204; 400 for other kinds |
| PUT / DELETE | `/api/v1/items/{id}/favorite` | bearer | The same for the reader's favorites |
| GET | `/api/v1/lists/{list}` | bearer | `{items}` (optional `limit`): the reader's list, newest first, at most 500. Finished watchlist entries are left out |
| GET / POST | `/api/v1/tags` | bearer | Custom tags ([CUSTOM-TAGS-PLAN.md](features/CUSTOM-TAGS-PLAN.md)). GET: `{tags, can_manage_household, colors}`, household tags plus the reader's own. POST `{name, color?, scope:"household"\|"private"}` → 201 tag; household needs the `manage_tags` grant (admins hold it); 409 when the name exists in that scope |
| PATCH / DELETE | `/api/v1/tags/{id}` | bearer, editable | PATCH `{name?, color?, archived?, suggest_terms?}`. DELETE → 204; 409 `tag_in_use` naming the rows that use it unless `?force=1`, which drops it from those rules |
| POST | `/api/v1/tags/{id}/merge` | bearer, editable | `{into}`: memberships, rejections and rows move; same scope only |
| GET / POST | `/api/v1/tags/{id}/items` | bearer | GET a page of the tagged titles (`offset`, `limit`, `sort`); POST (editable) `{add, remove}` item ids (numbers or exact decimal text), ≤ 5000 |
| GET | `/api/v1/tags/{id}/item-ids` | bearer | `{item_ids}`: every title carrying the tag; `item_ids_text` repeats them as exact decimal text when one is too large for a JavaScript number |
| GET / POST | `/api/v1/tags/{id}/suggestions` | bearer, editable | The review queue: titles whose classifier terms match the tag's `suggest_terms`, not tagged, not rejected: `{suggestions:[{item, matched}], total}`. POST `{accept?, reject?, restore?, accept_all?}`. Nothing is tagged until accepted |
| GET | `/api/v1/tags/{id}/rejected` | bearer, editable | `{items}`: rejected suggestions, newest first |
| GET / PUT | `/api/v1/items/{id}/tags` | bearer | `{tags}` visible on the title. PUT `{tag_ids}` sets the caller-editable subset exactly; tags the caller cannot edit are untouched; 400 for seasons, episodes, and folders or photos inside a folder |
| GET / POST | `/api/v1/rows` | bearer | Saved rows: `{rows, can_manage_household}`; POST `{title, spec, scope}` → 201. `spec` is `{all_of, any_of, none_of: [{tag}\|{genre}], libraries, kinds, sort, unwatched, limit}` |
| POST | `/api/v1/rows/preview` | bearer | `{spec, limit?}` → a page and `total` before saving |
| PATCH / DELETE | `/api/v1/rows/{id}` | bearer, editable | Edit `{title?, spec?}` or delete |
| GET | `/api/v1/rows/{id}/items` | bearer | A row's result ("See all"): `{items, total, offset, limit}` |
| GET | `/api/v1/home/rows` | bearer | What Home draws ([HOME-LIBRARY-PLACEMENT.md](features/HOME-LIBRARY-PLACEMENT.md) §2): `{layout:[{key, kind, row_id, …}], shortcuts:[{key, kind, …}], rows:{id:{title, items, total}}}`, visible entries only, empty rows left out. `kind` is `builtin` (`continue_watching`, `next_up`, `binging` — the binge plans rail, drawn from `GET /binge` — `watchlist`, `favorites`, `recently_added`, `coming_soon`), `row` (`row_id`), `library` (`library_id`; drawn from `/home/previews`), `shared_library` (`import_id`, `library_id`, `source_name`; drawn from the shared catalogue) or `shortcuts` (the tiles in `shortcuts`, present only when there are any). A tile is a `library`, `shared_library`, `row` or `destination` (`dest:live_tv`, `dest:recordings`, `dest:channels`) and carries `title` and `library_kind` where this server knows them. One `{key:"libraries", kind:"builtin"}` entry precedes the first `library` row for app builds that predate per-library rows; a current client ignores it |
| GET / PUT / DELETE | `/api/v1/home/layout` | bearer | The reader's order with hidden entries: `{entries:[{key, hidden}], shortcuts:[key], libraries:[{key, scope:"local"\|"shared", library_id, name, kind, import_id, source_name, place:"off"\|"shortcut"\|"row"}], destinations:[key], source:"user"\|"household"\|"builtin", rows, can_manage_household, is_admin}`. `entries` holds every built-in, visible row and library (`library:<id>`, `shared:<import>:<library>`); a library's `place` is `shortcut` when its key is in `shortcuts`, `row` when its entry is not hidden, else `off`. A shared library carries no `name` or `kind`. Each of `rows` is a saved row plus `matching` (playable titles it matches now) and `empty_tags:[{id, name, editable}]` (when `matching` is 0, the tags its rule needs that no title carries), so Customize Home can say why a row is not on Home (`POST /rows` and `PATCH /rows/{id}` answer with the same shape); PUT `{entries, shortcuts}` (`shortcuts` omitted keeps the ones in force; 400 for an unknown key, a row or library the caller does not have, or a library that is both a visible entry and a shortcut); DELETE returns to the household default |
| PUT / DELETE | `/api/v1/home/default-layout` | admin | The household default Home order, library places and shortcuts (household rows only) |
| GET / PUT | `/api/v1/users/{id}/grants` | admin | `{grants:["manage_tags"]}` |

`POST …/publication` requires a `book` item and a `.epub` file, then parses
synchronously: verify the file's size and mtime still match the row, then walk
`META-INF/container.xml`, the OPF package, and the nav document or NCX into a
Readium-shaped manifest. It returns `{session_id, resource_base, expires_in,
file_id, revision, publication, limits}`.

`limits` publishes the parser's own bounds so a client can *explain* a
refusal rather than just showing one: 20 000 entries, 1 GiB total
uncompressed, 128 MiB per resource, 8 MiB of markup, a compression ratio of
1 000, 8 concurrent resource reads, 64 KiB chunks.

`{*resource}` takes **no** auth extractor — the session id is the whole
credential, so a sandboxed iframe never receives the user's API token. The
requested path is normalized and must be a key in the session's declared
resource map, so only entries the manifest actually declared are reachable.
Every read re-verifies the file's size and mtime, takes one of 8 permits, and
streams in 64 KiB chunks; if the streamed length disagrees with the ZIP
directory's declared size in *either* direction the stream errors rather than
truncating silently. Responses are locked down: `Cache-Control: no-store`,
`nosniff`, `no-referrer`, `same-origin`, and a CSP beginning
`default-src 'none'; script-src 'none'; connect-src 'none'`.

Sessions are in-memory only and die three ways: an explicit DELETE (which
matches on the owning user); a **sliding** 2-hour TTL, pushed forward by every
successful resource read, so a session dies two hours after its last read
rather than after opening; or eviction under pressure at 64 sessions, oldest
*touched* first.

### 13.1 Reading state

`PUT` takes `file_id` (a number **or** a decimal string, because JavaScript
cannot hold the full i64 range), `revision: {size, mtime}`, `locator`,
`progression`, `completed`, and an optional `recorded_at`.

Validation, in order: the item must be a book; the file must belong to it; the
revision must equal the current file row (409, *"the book file changed; reload
it before saving reading state"*); `progression` must be finite and within
`[0,1]`; and the locator must be a version-1 object whose `href` is a
normalized relative publication path — no leading slash, no backslash, no
control characters, no percent-encoded traversal, no empty or dotted
segments, at most 2 048 bytes.

Two limits, not one: the route carries a 64 KiB body limit, and the serialized
locator itself may not exceed 32 KiB (413 `locator_too_large`).

Conflicts resolve in two layers. A **revision** conflict is a 409 on `PUT` and
nothing is written; on `GET` it is not an error at all — the response is
`{"state": null, "stale": true}`, so a reader knows to reopen rather than
resume into a stale locator. A **recency** conflict between two devices is
resolved by the same policy watch progress uses: a live write (no
`recorded_at`) always wins, and a dated offline write older than the stored
row updates nothing and returns the existing winning row.

### 13.2 Playback handoffs — one title, handed to another app

| Method | Path | Auth | What it does |
|---|---|---|---|
| POST | `/api/v1/playback-handoffs` | bearer (native) | Mint a one-time code for one file. Body `{file_id, start_ms?, audio?, subtitle?}` (`audio` and `subtitle` are the stream indexes HLS create takes; `subtitle: -1` is Off, as the decision route reads it); 201 `{id, code, expires_in: 120}`. Unknown file 404; a negative `start_ms` or `audio`, or a `subtitle` below -1, 400 |
| POST | `/api/v1/playback-handoffs/redeem` | **none** — the code is the credential | Body `{code, device?}`; 200 `{token, handoff_id, file_id, item_id, start_ms, audio, subtitle, user, origin, expires_at}` (`item_id` is the file's item, for progress). A code never minted (or not code-shaped) 404; a code already redeemed, past its 120 s, or minted by a token since revoked 410 `handoff_gone` |
| GET | `/api/v1/playback-handoffs/{id}` | the minting bearer | `{redeemed: bool}`. Any other bearer, even the same user's, 404 |
| DELETE | `/api/v1/playback-handoffs/self` | playback handoff token only | Revoke the presented handoff token; 204. A native bearer 401 |
| GET | `/api/v1/playback-handoffs/self/context` | playback handoff token only | Restricted metadata for the token's current file plus its immediate next episode; 200 context below. No requested item/file id or library browsing; missing current item/file 404 |
| POST | `/api/v1/playback-handoffs/self/next` | playback handoff token only | Body `{expected_file_id}`. Resolve the immediate next episode on the server and atomically replace the token's file scope; 200 updated context. Stale predecessor 409 `handoff_stale`; no successor/file 404. Native, expired or revoked bearer 401. Unknown body fields are refused |

**Why.** A web session sometimes has to give another local app — the Linux
player ([LINUX-PLAYER-PLAN.md](clients/LINUX-PLAYER-PLAN.md) §3.1) — playback
of one title. A bearer in a `plurx-player://` URL would land in shell
history, `ps` and desktop logs, and any program can register that scheme. So
the URL carries only a code: 32 random bytes as unpadded base64url (43
characters), stored as its SHA-256, single use, and dead after 120 s. The code
is minted against the bearer that asked, and the status read answers only that
bearer, which is how the web app tells "the player opened" from "the player is
not installed".

**The token.** Redemption mints a 64-hex token whose audience is
`PlaybackHandoff` (§2.2), stored as its SHA-256 in `playback_handoffs_tokens`
with its file, expiry, minting token and `device` label (default `Playback
handoff`, at most 256 bytes). It is never a row in `tokens`, so no native
lookup can accept it (§2.2). `GET /api/v1/me/devices` unions the table in, so
the token is listed there and `DELETE /api/v1/me/devices/{prefix}` revokes it.
The code's claim and the token are written in one transaction on both stores.
It lives six hours from redemption and dies
with the token that minted it — logout, a password change, revoking that
device — so signing out of the web app stops the player too.

**Player context and next episode.** Context is
`{file_id, item_id, start_ms: 0, audio: null, subtitle: null, metadata, next}`.
`metadata` contains only `title`, `series_title`, `kind`, `overview`, `year`,
`season_number`, `episode_number`, `runtime_ms`, and `air_date`; optional facts
are `null`. `next` is `null` or `{file_id, item_id, metadata}`. No filesystem
paths, credentials, sibling lists or generic library access are exposed.
The next episode follows the existing ordered children within the current
season, then the first episode of the immediate next season. The selected
file is the first in the ordinary quality-ordered file list whose bounded
availability observation is not confirmed missing; an unknown observation
remains eligible and the source open decides. Movies, a final episode, missing
hierarchy or a successor without an eligible file have no next entry.

Reading next metadata grants no playback access. Only an explicit Next request
changes the existing token's one-file scope; it preserves the original expiry,
login binding and token identity. The expected predecessor is compared inside
the write, so a repeated request cannot skip another episode. Old-file playback
and progress requests then fail their scope checks. Clients complete the old
item's final progress before requesting Next and open the returned file at zero.
A lost response can be resolved by reading context with the same token.

It is accepted only here, and only for its currently authorized file:

| Route | Scope check |
|---|---|
| `GET`, `POST /api/v1/files/{id}/decision` | `id` is the handed-off file |
| `POST /api/v1/files/{id}/hls/sessions` | `id` is the handed-off file |
| `GET /api/v1/files/{id}/direct` | `id` is the handed-off file |
| `GET /api/v1/files/{id}/subs/{subtitle}` | `id` is the handed-off file |
| `GET /api/v1/files/{id}/scrub-previews`, `…/{generation}/{sheet}` | `id` is the handed-off file |
| `POST /api/v1/items/{id}/progress` | `id` is the handed-off file's item |
| `POST /api/v1/client-log` | none: reports are attributed to the user |
| `DELETE /api/v1/playback-handoffs/self` | itself |
| `GET /api/v1/playback-handoffs/self/context` | current file metadata and the server-resolved successor summary only |
| `POST /api/v1/playback-handoffs/self/next` | expected current file; only the server-resolved immediate successor can become authorized |

A route above for another file or item answers 403 `handoff_scope`. Every other
user route answers 401, because the token is not a native bearer. HLS control,
status, playlists and teardown (`/api/v1/hls/{session}/…`) read no bearer at
all: the session id is their capability (§2.4), so the player uses them with
the session it created.

**`origin`.** plurx has no configured canonical origin. The redeem response
carries the `Origin` header of the mint request when it was a plain
`http(s)://host[:port]` — the origin the minting web app was served from,
which is the `server` it puts in the player URL — and `null` otherwise.

Codes and tokens live in the `playback_handoffs*` extension (SQLite v115; the
replicated store installs the same objects from its current-schema arm) and
are imported with `tokens` by a SQLite-to-cluster import, so an imported token
keeps its audience.

---

## 14. Watch state

| Method | Path | Auth | What it does |
|---|---|---|---|
| POST | `/api/v1/items/{id}/progress` | bearer | Reports a position; returns the winning watch row |
| POST | `/api/v1/items/{id}/scrobble` | bearer | Marks watched, cascading to every descendant |
| POST | `/api/v1/items/{id}/unscrobble` | bearer | Marks unwatched and clears progress, same cascade |

`progress` takes `{position_ms, duration_ms?, recorded_at?}` and has two write
paths. **Without** `recorded_at` — a live player's beat — the write is
coalesced, and the response reports the coalescer's view; it also touches the
direct-play registry, which is the only signal that a direct-play viewer who
paused with the film buffered still exists. **With** `recorded_at` — an
imported or offline fact — the write carries its own ordering clock and is
admitted only if it is not older than the stored row, so an old fact changes
nothing rather than rewinding newer playback.

Crossing 95 % of duration flips `watched`, once. The handler reads the prior
value first so it can distinguish "already watched" from "just became
watched" and notify only on the crossing, and `watched` is monotone in the
upsert, so a later beat at 10 % does not un-watch.

`scrobble` and `unscrobble` take **no body** and act on the whole item tree:
marking a show marks every episode underneath, because marking only the
container would leave Next Up offering episode one of a series you just said
you had seen. Both return `{"ok": true, "updated": <count>}` where the count
is the number of descendants that actually *changed* — re-marking a finished
series returns 0 and notifies nothing.

---

## 15. Dolby Vision disk conversion

Every route here is admin.

| Method | Path | What it does |
|---|---|---|
| PUT | `/api/v1/libraries/{id}/dv-conversion` | Sets that library's mode |
| POST | `/api/v1/libraries/{id}/dv-conversions` | Queues a bounded batch. 202 |
| GET | `/api/v1/files/{id}/dv-conversion` | Eligibility, probed DV metadata, ledger row, tool capabilities |
| POST | `/api/v1/files/{id}/dv-conversion` | Queues one file |
| GET | `/api/v1/dv-conversions` | Fleet progress and recovery guards, or a per-file ledger page |

Mode is exactly three literals: **`off`** (the default — queueing is refused
with 409 and the message *"library Dolby Vision conversion mode is Off"*, and
[a finished conversion waits](#held-and-ended-conversions)),
**`manual`** (only when an operator asks), **`auto`** (the daemon queues
eligible files itself). Anything else is a 400 naming all three.

A file is eligible only when all five hold: the container is `mkv`; the DV
profile is 7; `bl_compat_id` is 1 or 6; an enhancement layer is present; and
an RPU is present. Queueing maps the store's outcome onto 202 `queued`, 200
`already active`, 409 for an already-committed file that cannot be re-queued,
and 422 with the reason for anything else ineligible. A missing `dovi_tool`
or `mkvmerge` is a 503.

Ledger rows carry a state of `queued` · `running` · `verified` · `committed` ·
`failed`, plus `el_type`, `original_path`, byte counts before and after, the
error, timestamps, and an optional recovery guard.

### Held and ended conversions

A `queued` or `running` row whose `error` starts with "Not started" waits
without any work or space spent on it. Before a conversion begins, an empty file
is moved from the film's folder into a directory and back. If the filesystem
refuses renames that never replace a file, as the Linux NFS client is expected
to, and also the links that can stand in for them, the result could not be
published, so nothing starts. Each node asks a refusing filesystem again after an hour, or after its restart, and the
conversion starts by itself once the move works. Until then nothing is written
in the library, and such a film does not take the turn of another. A check that
failed for another reason also waits, with that reason, and is repeated after the
same growing pauses as below. A good answer is not asked for again until the
conversion starts.

A `verified` row has a finished replacement that is not committed yet. While
something holds it, its `error` says what, and where the original film is if
that is not at its own path. Each node looks again by itself. While the film or
the original is not in its place, or may not be, it does so in every pass.
Otherwise it looks three times and then after pauses that grow from two minutes
to an hour. These end a pause, at the next pass:

- a plain look at the film's path finds nothing, or another file, size or time.
  Over NFS an old answer can hide that; the pause then runs on
- the row's state, queue time or converted size changes, also by a retry
- the film's path, size or time in the catalogue changes
- the library's mode changes between `off` and another one
- the setting to keep originals changes
- the server restarts

A new F+ fit or a repair of the working directory does not end it. Until the
replacement takes the film's place, these are decided again:

- **The library is `off`:** the row and its working directory stay, and it
  continues when the mode is `manual` or `auto`. Off does not abandon it.
- **The filesystem refuses renames that never replace a file, and links too:**
  publishing there is not supported. The film stays as it is, and a replacement finished
  earlier stays in its working directory and uses its space. It is asked again
  as above, and neither is read.
- **The replacement could not take the film's place:** the film is put back in
  the same pass. It is not moved again for an hour, and then only after the
  replacement alone has made that move to a hidden name and back; a refused
  trial starts another hour. If the film cannot be put back, it stays in the
  working directory, the row names the path, and each later look tries. A node whose
  own mount refuses the move cannot put it back.
- **The replacement disappeared:** the film is put back if it was moved aside,
  and the row becomes `failed`.
- **The film changed** (other bytes, size or modification time, or the file is
  gone): the row becomes `failed` with the reason and its working directory is
  removed, but not while no film is at the path. Storage that cannot be read, or
  a lost lease, only holds the row.
- **The F+ fit or helper of an FEL film is no longer current:** it also becomes
  `failed`, because the replacement carries the older fit. Retry it.
- **Keep original:** the original is kept if the setting was on when the
  conversion ran or is on now. Turning it off later does not delete the original
  of an earlier conversion. A conversion finished by a build that did not yet
  record that it can publish keeps its original whatever the setting says. An
  older build ignores that record, and removes it if it rewrites the manifest,
  so a mixed cluster errs towards keeping.

Where an NFS client refuses only the renames, films are moved by links: a film
gets its new name first, and its old one is kept in the working directory until
the conversion has ended. The original is then always kept, because without the
rename an original is never deleted. If the setting is off, the `error` of the
`committed` row says so. If a node with the rename has begun a publication that
deletes the original, other nodes leave it alone. If a newer film that somebody
put there during a move cannot be put back, nothing is published, and the row
names the file. A film that its user deletes is not put back; an original that
is then only in the working directory stays there, and a row that has not been
committed names it. If the folder cannot be asked, the row says where the original was last
seen. To read a folder afresh there, a node first makes and deletes an empty
file `.plurx-renewal-…` in it, also in the film's own. If a node stops in
between, the file stays until this code next lists that folder, which may never
happen; it can be deleted by hand. Upgrade every node first: an older one deletes
the names kept aside. `scripts/dv-nfs-lab.py` tests this by hand on a real server
and clients, also for a film whose library is removed in between.

A stop between moving the film aside and publishing its replacement leaves no
film at the path. The next pass moves it back first, then decides as above.

Once the replacement has taken the film's place, the publication finishes or is
rolled back under its recorded choice, also while the library is `off`. If the
published replacement fails its check before the deletion of the original has
begun, the original is restored, and its catalogue row describes it again before
the conversion becomes `failed`. If somebody has put another film at the path
instead, the conversion becomes `failed` and that film and any original stay as
they are. A film that cannot be read only holds the row.

After the commit, each node looks at the folder until nothing of the conversion
is left there, and then not again before its restart, unless the film's path or
the row's times change. What cannot be removed it tries again after growing pauses
of up to a day. A missing film whose working directory is still there ends the
pause, or a change of the row's path or times. A recovery guard whose row is gone
pauses in the same way, until its own state changes.

Where renames are refused, the working directory of an ended conversion cannot
be removed automatically, but its large files are. Nothing is deleted anywhere
while the original is in the working directory, its record says that it may be,
or no film is at the path.

If a film leaves the library while its conversion is unfinished, a film that is
in the working directory goes back to its path if that is empty, and the
directory is removed. Nothing is replaced. An empty or unreadable folder may
only be unmounted, so it is tried again.

`GET /api/v1/dv-conversions` has two shapes. With `?file_ids=` (comma
separated, at most **256** ids and 6 KiB of raw input, each malformed token
its own 400) it returns per-file ledger rows and eligibility. Without it,
optionally narrowed by `?library_id=`, it returns tool `capabilities`, every
library's mode, the `keep_original` and `parallel` settings, `progress`
(`eligible`, `queued`, `running`, `verified`, `committed`, `failed`),
`progress_by_library`, `recovery_guards`, and `lost_conversions`: the `path`
and `reason` of at most 64 unfinished conversions whose film was deleted from
the library and whose files could not be settled. `lost_conversions_truncated`
says that there are more. Progress and guards are read in
one join so the counts and the page come from a coherent snapshot, and
`orphans_truncated` makes a large orphan set visible as a count even when the
page is capped at 256.

---

## 16. The analysis queue

The preparation status read and the enhancement Prepare request require an authenticated viewer; every other route here is admin.

| Method | Path | What it does |
|---|---|---|
| GET | `/api/v1/files/{id}/preparation` | Read-only per-file preparation facts; authenticated viewers, no work enqueued |
| POST | `/api/v1/files/{id}/enhancements/prepare` | Asks for the file's Dolby Vision title scan ahead of play (the item window's Prepare); authenticated viewers. 202 `requested` with `expires_at_ms` (12 h), 200 `joined`, `running` (with `job`) or `ready`; 409 `enhancement_not_applicable`, `title_analysis_settled`, `source_changed` or `item_offloaded`; 503 `prepare_queue_full` with a retry |
| GET | `/api/v1/enhancement-work/{job_id}` | The job view behind View job; authenticated viewers. Dolby Vision title-scan and F+ refit jobs only, on a file the caller can open (404 otherwise): `{job_id, title, state, item{id, title}, file_id, stages[{id (requested · queued · running · recorded · failed · cancelled), label, state (done · current · todo), detail?, at_ms?}], unlocks, fallback, admin}`. `admin` is `{node_id, last_error_code, cancellable, prioritizable}` for an admin and `null` otherwise. Actions use the admin job routes |
| POST | `/api/v1/files/{id}/analysis` | Durably requests analysis for one or both components. 202 |
| GET | `/api/v1/analysis/summary` | Counters plus a queue-health verdict |
| GET | `/api/v1/analysis/coverage` | This node's index coverage measurement: the one running (progress) and the last result |
| POST | `/api/v1/analysis/coverage` | Starts a measurement in the background unless one is running. 202 either way; `started` says which |
| GET | `/api/v1/analysis/shared-start` | This node's shared-start qualification: `state` (`idle` · `running` · `finished` · `yielded` · `stopped` · `rig_limited` · `failed`), progress, `next_file_id` where an unfinished run stopped, and the result `lines`. To follow one run, pass its `run_id` and the previous response's `next` as `after`. A replaced run returns 409. [the shared-start qualifier guide](playback-control/SHARED-START-QUALIFICATION.md) defines the lines |
| POST | `/api/v1/analysis/shared-start` | Starts a qualification on this node: `{"library_id", "scope": "all"\|"hdr", "file_ids": [], "clients": [], "positions": [], "from_file_id"}`; a `library_id` or `file_ids` must select at least one file. Positions are nonnegative seconds and default to zero. 202 with its `run_id` and status. A concurrent start returns 409. It creates no session and writes nothing to the store |
| POST | `/api/v1/analysis/shared-start/stop` | Stops the running qualification. Supply its `run_id` to fence the request against a newer run. Children are joined before it reports `stopped` |
| GET | `/api/v1/analysis/jobs` | Keyset history page with server-side filter and search |
| GET | `/api/v1/analysis/jobs/{id}` | One job's exact durable state and attempt history |
| DELETE | `/api/v1/analysis/jobs/{id}` | Cooperative cancellation |
| POST | `/api/v1/analysis/jobs/{id}/retry` | Creates a successor for one terminal job, derived for its target: a fragment-index successor names the index engine that node reports now. `409`, queueing nothing, when the job can no longer run; a job whose target reports another engine while no reporting node runs the one it names is then also settled as `pipeline_superseded` ([JOB-SERVICE](features/JOB-SERVICE.md#what-a-retry-queues)). A failed copy-index coordinator is released for its origin node to coordinate again instead, and is itself returned; `409` when it has nothing to release ([JOB-SERVICE](features/JOB-SERVICE.md#retrying-a-copy-index-coordinator)) |
| POST | `/api/v1/analysis/reopen` | Bulk reopen; **dry-run by default**; optional `last_error_code` (one of the bounded `plurx_analysis_queue_failed_by_code` codes) selects one cause; `released` counts the `reopened` rows that are copy-index coordinators released rather than queued again (row `released: true`, `successor_id: null`), which are not held to the headroom |
| POST | `/api/v1/analysis/reconcile` | Preview and replace obsolete unfinished requests; **dry-run by default** |
| PUT | `/api/v1/files/{id}/timeline-annotations/{kind}` | Writes a durable manual boundary |
| DELETE | `/api/v1/files/{id}/timeline-annotations/{kind}` | Discards it, with explicit confirmation |

A single-file analysis request returns HTTP 409 with `analysis_source_changed`,
`analysis_prediction_stale` or `analysis_generation_conflict` when the corresponding
identity check refuses admission. A concurrent change during result lookup can produce
HTTP 409 with `analysis_state_changed`. HTTP 429 distinguishes the runnable intake ceiling
(`analysis_queue_full`) from the hard active backlog ceiling (`analysis_backlog_full`).
For a multi-component request, inspect each component's acceptance and error in the
202 response when another component was accepted.

The preparation response has `file_id` as a decimal string, `checked_at_ms`,
`source_current`, and `active` (actual queued/running work). Its `playback`,
`subtitles`, `markers`, `probe`, `metadata`, `versions`, `thumbnails`,
`conversion`, `search`, and `downloads` objects distinguish completed,
missing, failed, unknown, optional and on-demand work. No field disables play.
Subtitle completion follows the configured preferred track when present,
otherwise all tracks. It is independent of this playback's selection. Styled
tracks require both WebVTT and Matroska outputs. Embedded-track receipts must
match a previously recorded attestation for the current local source object;
without that evidence status is unknown. Reading status never hashes media or
starts extraction. Empty tracks are settled but explicitly labelled empty.
Prepared versions count current-source published artifacts with complete holder
records; playback still verifies copies when used. Metadata completion for TV
children belongs to the provider-enriched show. Home/recording metadata and
chapter thumbnails are not portrayed as background work that must finish.

### Reconcile obsolete unfinished requests

**Reconciliation:** `POST /analysis/reconcile` with `{}` previews up to 100
unfinished requests in request-ID order. Pass the returned `next_cursor` as
`cursor` until it is null to inspect the entire backlog. Each candidate includes
its title, original and replacement node IDs, reason, eligibility, and an opaque
`candidate_id`. Preview never mutates the queue.

Apply with `{"dry_run":false,"candidates":[{"request_id":"…",
"candidate_id":"…"}]}` (at most 100 selections). Keep
`reassign_unavailable` identical between preview and apply. The server derives
the replacement again and checks the preview identity before an atomic
create-or-join and retirement. A changed request returns `changed`; a successful
repair returns `reconciled`. Re-preview after any interrupted batch. Applying
while content analysis is disabled returns 409.

Queued fragment-index requests without a worker result are eligible. So is a
submitted request whose engine no reporting worker runs, while no worker owns its
build: that build can never be claimed, even if it was waiting to retry. Current
requests, running builds, other submitted work and live playback interests are
preserved. The engine comes from the target node's current
worker report, which must be less than 30 seconds old. Peers predating this
field are unknown. Explicit `reassign_unavailable:true` permits moving unknown
targets to the receiving node only when that node can access the source.
Same-engine forced rebuilds cannot be moved across nodes while their original
forced slot exists; preview reports `rebuild_target`. Other components and
terminal history are outside this operation. Predictive requests retain their
producer's expiry ownership and report `producer_owned`; a different generation
alone does not make a playback request obsolete.

The operation retains the predecessor with `request_reconciled`, subject to
normal history retention, and does not delete artifacts. Replacing a submitted
request cancels its build unless another request waits on it, and closes the
attempt that staged it; finished attempts are not rewritten. A replaced request
does not use up its generation, so returning to the old engine can queue it again.
Ordinary successors join an identical existing generation. Forced successors
retain rebuild intent and use a deterministic identity for safe retries, joining
an active forced rebuild on the same target when its source, engine and video
match. A forced slot on a different target reports `rebuild_target` in preview.

### 16.1 Two vocabularies

Storage states are `queued`, `running`, `submitted`, `ready`, `failed`,
`cancelled`. **Clients should read `durable_state`, not `state`** — the raw
storage word will mislead you:

| `durable_state` | Means |
|---|---|
| `stale` | the source was superseded — wins over everything else, and is not a failure |
| `queued` | waiting, and claimable now |
| `retry_wait` | queued, but serving a backoff (`not_before_ms` is in the future) |
| `claimed` | a worker holds it |
| `staged` | produced, not yet published to the target node |
| `published` | done |
| `failed` | terminal failure |
| `canceled` | cancelled (note the single-l spelling on the wire) |

`GET /analysis/jobs` accepts a comma-separated `state=` subset and normalizes
the aliases (`running`→`claimed`, `ready`→`published`,
`cancelled`→`canceled`); an unrecognized value is a 400. `filter=` is `all` ·
`working` · `attention` · `ready` · `expected` · `counted` (exactly the
failed requests the job overview counts under its `request_only` causes: no
job, a retry could help, not superseded by a later request); `q=` is capped at 120
characters; `limit=` defaults to 25 and is echoed back clamped to `10..=100`;
`cursor=` is the opaque triple from `next_cursor` and is validated on the way
in.

Each row carries, among others, `job_attempt_errors` — the code each charged
attempt ended with, oldest first. A row with an attached worker job takes it
from the job; any other request row (one that failed before it resolved to a
job, or an older generation) takes it from its own claims in
`analysis_attempts`, the last claim at each attempt number, capped at the
last 32. Uncharged waits are not listed; the detail view's `attempt_history`
shows every claim. That field exists because the terminal
`job_error_code` for an exhausted budget is always `attempt_limit`, which
names no cause. Fragment-index rows may also include `index_diagnostic`,
`index_retry_deadline_ms`, `effective_retry_at_ms`, and `terminal_reason`.
The diagnostic is a bounded versioned object: unknown versions and invalid or
oversized records appear as absent instead of leaking untrusted store text.

### 16.2 The health verdict

`GET /analysis/summary` returns counters plus `health`, and `health` is
**absent until this node has taken its first store sample** — a verdict with
nothing behind it would read as `idle`, which is a claim.

| Verdict | Means |
|---|---|
| `idle` | nothing ready, claimed, claimable or past lease in 24 h. A fully indexed library and a paused one look identical from here, and neither is a fault |
| `healthy` | work is going in and coming out |
| `degraded` | work is going in and not coming out, but not enough of either to be sure; or lease losses are a quarter of claims; or attempt-limit failures are a tenth of them; or two consecutive samples show work running past its lease |
| `dead` | nothing produced in 24 h **and** either at least 20 claims in that window, or zero claims with a claimable backlog. A queue that is running and producing nothing |

### 16.3 `retry` versus `reopen`

`retry` is the single-row operator override: the job must be exactly `failed`
or `cancelled`, it mints one successor, it kicks the queue, and it performs
**no** headroom check.

`reopen` is the bulk form, for the shape retry is wrong for — a queue that
failed every job it claimed for days, leaving four figures of terminal rows
because the *queue* was broken and not the sources. It is deliberately awkward
in four ways:

- **`dry_run` defaults to `true`.** An empty body reports and changes nothing,
  because the destructive reading of an empty body is the one nobody asked
  for.
- **`limit` counts distinct source files, not requests** — a file with a
  failed fragment index and a failed marker pass is one unit. Default 50,
  bounded at 500.
- **It respects a headroom floor of 512 active slots**, so discovery, the
  foreground enqueue that playback does, and the single-row Retry are not
  taken down with it.
- **It skips loudly rather than refusing**: a row whose successor cannot be
  created is counted in `skipped_unavailable` and left to discovery.

Candidates are counted only while no request for the same source, component
pipeline version, video identity, and target is already live, which is what
makes it safe to press twice — a
file repaired on Monday is not re-forced on Friday. One exception: a ready
copy-index coordinator of another generation, made before the failure, does
not stand for a failed coordinator, because it published the index the failed
one was to repair. Watch
`stopped_at_headroom` and `scan_truncated` on the response: either means more
work is waiting and the call must be repeated.

The selected-video completion repair uses the same route with
`"repair_revision":"video-completion-v1"` and component `fragment_index`.
Its preview returns exact candidate descriptors, eligibility, stable candidate
IDs, a continuation cursor, receipt counts, and skipped reasons. It reads at
most 1,500 pipeline candidates and the ordinary 50/500 distinct-file limit
still applies. Apply must send those exact descriptors back with
`"dry_run":false`; the Store treats them as untrusted and atomically rechecks
the source, predecessor fence/update time, pipeline identity, current head,
active successors, receipt, and 512-slot headroom. A stale descriptor is
reported, never replaced by a newly selected file. Repeating or racing apply
returns the durable successor from the once-per-source/pipeline receipt.

### 16.4 Timeline annotations

`{kind}` is exactly `intro` · `recap` · `credits` · `preview`. `PUT` takes all
five of `start_ticks`, `end_ticks`, `timescale`, `start_ms`, `end_ms`, stamps
provenance `manual`, and requires the file to have a measured duration.

**What a manual annotation overrides is the automatic detector**: once a
manual row exists, a reanalysis, a pipeline-version bump or a rebuild cannot
replace or move it. It is bound to the file's source identity, so a change to
the underlying media does invalidate it (409).

`DELETE` is deliberately awkward too: the body must carry both the current
`revision` and `"confirm_discard_manual_override": true`. A missing or false
confirmation is a 400; a stale revision is a 409.

### 16.5 How to read the queue

Read `durable_state` per row together with the summary's `health`. A healthy
queue has rows moving `queued → claimed → staged → published`, a small
`working` count against `total`, and attempts in the low single digits.

What is stuck: rows in `claimed` whose `lease_expires_ms` is behind `now_ms`
mean a worker died holding the claim. A large `retry_wait` population with
`not_before_ms` far ahead is a queue *serving backoff*, not a queue working —
read `job_attempt_errors` for what the attempts actually ended with. `staged`
rows that never reach `published` mean the artifact exists but is not on
`target_node_id`. `stale` rows are not failures at all. The unambiguous alarm
is `health.verdict == "dead"`, and the fix — once the underlying cause is gone
— is `POST /analysis/reopen`, dry run first.

### 16.6 Index coverage

The queue says what is moving; coverage says how much of the library the
result already covers. A measurement judges every file in this node's Movies,
Shows, Home (photos excluded) and Recordings libraries by item detail's
`vod_index_status` rule — `indexed` only when every copy identity a client can
ask for has a local exact index or a cluster artifact this node's source
attestation reaches — and counts the answers per class: `sdr`, `hdr10`,
`hlg`, `dolby_vision_p5`, `dolby_vision_p7`, `dolby_vision_p8`,
`dolby_vision_other`.

Each class carries `files`, `bytes`, `identities`, `identities_indexed`, and
the per-file states `indexed`, `partial`, `pending`, `refused` and
`unsupported`. `unavailable` counts files the node stat'ed and did not find;
`unobserved` counts files whose stat did not answer in time (the walk waits
at most two minutes in total for stats, in its own small probe pool, never
item detail's). Neither has its cluster artifacts consulted, as on the detail
page.

The walk reads the catalogue and stats every source, so `POST` starts it as
a background task and `GET` returns `{running, last}`: `running` is
`{started_at_ms, files_total, files_done}` while one runs, and `last` is the
previous result (or `{error}`). One runs at a time per node, and the result is
process-local.

---

## 17. Live TV

```
 ADMIN                    ANY USER                  CHANNEL WORKER
   │ GET  /live-tv/readiness │                   (durable channel assignment)
   │ POST /live-tv/readiness/refresh                        │
   ├────────────────────────────────────────────────────────▶ discover.json
   │◀── verdict + snapshot ─────────────────────────────────┤ lineup.json
   │                         │                              │ graph probe
   │              GET /live-tv/channels                     │
   │                         ├─────────────────────────────▶│ snapshot cache
   │                         │◀── freshness, age_seconds ───┤ (30 s fresh,
   │                         │    channels[]                │  5 min stale)
   │       POST /live-tv/channels/{channel}/sessions        │
   │                         │  ┌ phase 1: start ──────────▶│ forced lineup
   │                         │  │  ≤17 s/attempt, ≤24 s     │ refresh, pick
   │                         │  │◀ capability + activation ─┤ tuner, spawn
   │                         │  │   token                   │ ffmpeg
   │                         │  │ ┌ phase 2: activate ─────▶│ provisional
   │                         │  │ │  5 s                    │ expires in 40 s
   │                         │◀─┴─┘ 200 {session_id,        │ if not activated
   │                         │       playlist_url, …}       │
   │              ┌─ GET  .../master.m3u8 ─────────────────▶│ captions
   │              │  GET  .../index.m3u8 ──────────────────▶│ ≤6 segments
   │              │  GET  .../segment-000001.ts ───────────▶│ listed
   │              │  GET  .../status ─────────────────────▶ │ each of these
   │              └─ PUT  .../keepalive ──────────────────▶ │ sets last_touch
   │              DELETE /live-tv/sessions/{capability}     │ cancel, kill
   │                         │                              │ ffmpeg, close
   │  no DELETE? now - last_touch ≥ 45 s ───────────────────▶ the tuner GET
   │  (checked on a 250 ms tick) → identical teardown, then 410 Gone
```

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/live-tv/readiness` | admin | Verdict from cached device state |
| POST | `/api/v1/live-tv/readiness/refresh` | admin | Verdict, forcing a fresh fetch and re-probing the encoder graph |
| GET | `/api/v1/live-tv/channels` | bearer | The sanitized lineup |
| GET | `/api/v1/live-tv/guide` | bearer | The cached programme guide, clipped to `?from=<unix>&hours=<1..336>`. Never triggers a fetch. Carries `next_refresh_at` so a client polls on the owner's clock |
| POST | `/api/v1/live-tv/guide/refresh` | admin | Forces one guide refresh on the owner and returns the new document |
| GET | `/api/v1/live-tv/guide/readiness` | admin | Advisory: what has to be true for the configured source to work, and whether it is |
| POST | `/api/v1/live-tv/channels/{channel}/intents` | bearer | Persist a protocol 5 start intent before tuner admission; returns its ID, expiry and configuration generation |
| POST | `/api/v1/live-tv/channels/{channel}/sessions` | bearer | Two-phase start; issues the capability |
| GET | `/api/v1/live-tv/sessions/{capability}/master.m3u8` | **capability** | Live master returned for split audio and video or native captions |
| GET | `/api/v1/live-tv/sessions/{capability}/index.m3u8` | **capability** | Muxed live media playlist |
| GET | `/api/v1/live-tv/sessions/{capability}/{role}/{rendition}/index.m3u8` | **capability** | Issued live video or audio rendition playlist |
| GET | `/api/v1/live-tv/sessions/{capability}/{role}/{rendition}/{kind}/{object}` | **capability** | Issued rendition init or media fragment |
| GET | `/api/v1/live-tv/sessions/{capability}/{segment}` | **capability** | One MPEG-TS segment |
| GET | `/api/v1/live-tv/sessions/{capability}/status` | **capability** | Session state |
| PUT | `/api/v1/live-tv/sessions/{capability}/keepalive` | **capability** | 204; renews the idle timer and nothing else |
| DELETE | `/api/v1/live-tv/sessions/{capability}` | **capability** | Releases the session and the tuner |
| DELETE | `/api/v1/live-tv/starts/{request_id}` | bearer | Retires the client's own start id: stops whatever it produced and fences it. `{"outcome": "stopped" \| "ended" \| "retired"}` |
| POST | `/api/v1/live-tv/starts/{request_id}/resume` | bearer | Rejoins the session that id still owns. `{"outcome": "live", "session": …}`, or `pending` / `ended` / `retired` with no session |
| GET | `/api/v1/live-tv/starts/{request_id}` | bearer | What became of that start: `starting` \| `active` \| `ended` \| `retired` \| `unknown`. Never a capability |

The three `starts/{request_id}` routes are the opposite shape: they take the
account bearer and no capability, because after an unclean end the client's
own request id is the only handle it still has. The id is redacted from the
access log all the same — it derives a capability through replay and resume —
and the retire and resume stay eligible during node maintenance, for the same
reason the session DELETE does: a viewer must be able to let go of a tuner
precisely when the node is being worked on.

### 17.0 Recording

The DVR mutation routes write intent; they do not open tuners or files.
Serving workers compete for an atomic capture claim before opening either.
Runtime reads aggregate current observations from all workers and match the
durable recording attempt. Stop preserves useful bytes through independently
claimed finalization. Delete prevents publication; file cleanup remains pending
until a worker with the recording's storage identity removes its artifacts.
The worker then removes that recording's catalog file and empty item, clears
`item_id`/`file_id`, and finally clears `path`. Deleted recording history is
retained. Older already-purged rows with catalog links are repaired by the
same worker; this explicit deletion does not consume the scan prune budget.

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/dvr/status` | bearer | Switch, root, free space against the floor, tuner slots and reserve, next start |
| GET | `/api/v1/dvr/overview` | bearer | Bounded versioned foreground projection: exact counts, at most 64 active rows, owner observation age, next capture and server-calculated capabilities. `availability` is `complete`, `partial` or `unavailable`; missing counts are `null`, never an invented zero. Admins alone receive diagnostics |
| GET | `/api/v1/dvr/recordings` | bearer | Rows; `?state=` filters by name, `?after=` and `?limit=` page. Excludes `deleted` unless named |
| POST | `/api/v1/dvr/recordings` | bearer | Record one airing: `{channel_id, airing_start}` copies the programme from the guide, or `{channel_id, capture_start, capture_end, title}` records a fixed span with no guide at all |
| GET | `/api/v1/dvr/recordings/{id}` | bearer | One row, with `item_id`/`file_id` once the scan has linked it |
| GET | `/api/v1/dvr/recordings/{id}/events` | bearer | Newest lifecycle events first with `?before=&limit=`; mutually exclusive `?after=` returns ascending incremental events. Carries `next`, `history_complete` and `truncated_before_sequence` |
| POST | `/api/v1/dvr/recordings/{id}/attention/ack` | bearer | Monotonically marks one recording reviewed through `{"through_sequence":N}` for this user. It changes neither media nor recording state |
| DELETE | `/api/v1/dvr/recordings/{id}` | bearer | Planned → cancelled, durably. Recording → records the stop request, `202 {pending}`. Finished → deleted with its file, and only with `?delete_file=1` |
| POST | `/api/v1/dvr/recordings/{id}/restore` | bearer | Cancelled → scheduled. The only way back; rule expansion never does it |
| GET | `/api/v1/dvr/schedule` | bearer | Legacy `?days=<1..14>` remains. Windowed readers default to now −12 h through now +12 h and may supply `from`, `to` (at most 24 hours), repeated `channel_id` (at most 64), `after`, and `limit` (at most 100); rows order by `(capture_start,id)`, `next` pages, and `conflicts` remains exact for the whole requested scope |
| GET | `/api/v1/dvr/attention` | bearer | Per-user paginated projection with `rows`, opaque `next` and exact `total`; unresolved current conditions precede unreviewed historical outcomes. The cursor carries its section, exclusive key and both first-page upper watermarks, so new incidents appear on a refreshed first page rather than inside an in-progress traversal |
| GET | `/api/v1/dvr/rules` | bearer | Series rules, in priority order |
| POST | `/api/v1/dvr/rules` | bearer | Create; `from_airing` fills mode, value and channel from a guide cell |
| PUT | `/api/v1/dvr/rules/order` | admin | Renumber every rule. The order decides who gets a tuner when two rules want one |
| PUT | `/api/v1/dvr/rules/{id}` | bearer (owner or admin) | Edit |
| DELETE | `/api/v1/dvr/rules/{id}` | bearer (owner or admin) | Delete. Its pending airings are withdrawn on the next tick — not cancelled, because that is the viewer's word |
| GET | `/api/v1/dvr/reminders` | bearer | The caller's reminders; `?due=1` returns only fired ones, each saying whether a recording already covers it |
| POST | `/api/v1/dvr/reminders` | bearer | `{channel_id, airing_start, lead_s?}`. Works with recording switched off — a reminder needs no tuner |
| DELETE | `/api/v1/dvr/reminders/{id}` | bearer | Own only |
| POST | `/api/v1/dvr/reminders/{id}/ack` | bearer | Fired → acked, so a second device does not show it again |

Typed error codes here include `dvr_disabled`, `airing_unknown`, `airing_past`,
`rule_limit`, `reminder_limit`, `delete_file_required` and
`invalid_attention_sequence`. Malformed history, attention and schedule
cursors are typed 400 responses rather than empty pages.

Runtime observation expires after 20 seconds. `attempt_bytes_written` and
`write_bps` count successful application writes in the current attempt; they
are not decoded-video, filesystem-sync or playable-duration claims. A
`total_bytes_written` value exists only when the owner knows the distinct
prior-attempt baseline. The optional `observation.capture_service` describes
an input-paced sample from that attempt. `sample_age_ms` gives the age of
its completed write and `acknowledged_bytes` gives the cumulative bytes at
that sample. `write_deadline_slack_ms` measures the remaining time on the
write timeout at completion. `queued_write_bytes` counts outstanding bytes
reserved by that sink after the write. `null` means the corresponding fact
is unavailable or older than 15 seconds. Older owners and attempts without
a positive sample omit `capture_service`. Every response in this block is
private and `no-store`.

The session routes take no account bearer at all, and an `Authorization`
header on them is ignored. Two consequences follow: their capability values
are redacted from the access log, and they stay eligible during node
maintenance and on a non-voting learner while the lineup read and new starts
do not — an in-flight viewer keeps playing through a maintenance window, and
nobody new gets a tuner.

### 17.1 Cluster device, temporary channel workers

The network tuner has no permanent node owner. Any eligible serving node can
reach it; replicated claims assign each channel ingest to a temporary worker.
Viewers and recordings on that channel share the ingest. Capacity is counted
across workers, including connections still draining. A lost worker affects
its sessions; other workers can use available device capacity.

A session capability still names its worker for routing:

```
    ltv1.<base64url(worker_node_id)>.<uuid-v4>
```

The parser requires exactly three canonical parts. The worker additionally
checks the current configuration, boot identity, claim epoch and lease. The
legacy `owner_node_id` response field is compatibility metadata, not a device
placement setting. Enablement lives in Settings → Live TV; readiness never
disables that control. Configuration changes increment the generation and
fence old operations without a physical-fencing checkbox.

Protocol 4 clients first POST the playback envelope to the channel's
`intents` route. The response is `{request_id, admission_expires_at_ms,
config_generation}`. Persist `request_id` before POSTing the same playback
envelope and ID to `sessions`; replay must retain the same envelope.
`v5_` IDs contain 32 lowercase hexadecimal digits and have a five-minute
admission window. Retirement is durable even before admission, and an unknown
protocol 5 ID can never fall back to legacy admission. Legacy 32-hex IDs retain
a bounded 24-hour retire guarantee. User-scoped recovery routes resolve the
same durable assignment through any ingress.

### 17.2 Advisory readiness

`GET` reads cached device state; `POST …/refresh` requests fresh device and
encoder observations. The body remains `{ready, enabled, owner_node_id,
generation, checks[], snapshot?}`, with `{id, ready, message}` checks.

| Check | Observation |
|---|---|
| `configuration` | Address format, policy capacity and output settings; an empty address may be saved, but playback needs a private/link-local device address |
| `cluster_protocol` | Legacy protocol publication by active serving nodes |
| `start_recovery` | Negotiated recovery protocol support |
| `cluster_resource` | A reachable worker advertises protocol 5 durable intents |
| `worker_observations` | Per-node device identity, capacity, protocol and encoder results; timeouts remain explicit |
| `clock_sync` | Clock synchronization and shared storage identity require operator verification |
| `serving_authority` | Current quorum serving authority |
| `owner_network` | A reachable eligible worker can read the configured device |
| `lineup` | Fresh sanitized channels are available |
| `session_limit` | Configured capacity compared with reported hardware capacity |
| `ffmpeg_graph` | Encoder graph observation on the selected worker |
| `drm_boundary` | Protected channels remain unsupported |

Read each observation rather than treating the aggregate `ready` value as
permission. `enabled` is an independent operator choice. Individual operations
still require authentication, valid device data and current claims. Upgrade
all serving workers before broad use: old binaries do not participate in the
new admission protocol. Older binaries refuse the newer on-disk schemas on
restart; a running predecessor and physical tuner behavior require separate
rollout qualification.

### 17.3 The lineup

`GET /api/v1/live-tv/channels` requires Live TV to be enabled and serves a
sanitized snapshot from an eligible reachable worker. It does not gate the
feature on an all-node protocol attestation or probe the encoder.

The response is `{freshness, age_seconds, last_success_at, refresh_error?,
protocols[], channels[]}`, where `freshness` is `fresh` (fetched within 30 s) or `stale`
(the refresh failed and this is the last good projection, up to 5 minutes
old). Each channel is `{id, guide_number, guide_name, favorite, drm, support,
hd?, video_codec?, audio_codec?}` where `support` is `ready` or
`drm_unsupported`. The three format fields are the tuner's lineup claims:
`hd` is a Boolean, and codec names are trimmed strings of at most 32 bytes.
An absent or malformed format field is omitted, not guessed from the virtual
channel number or from whether the channel is ATSC 1.0 or 3.0.

Nothing else from the device's lineup survives. In particular, these fields
describe the broadcast source, not the stream Cinema delivers. The device URL
is validated and then **discarded** — a client never receives one, and the
server never follows a lineup-supplied URL.

**DRM channels are marked, not hidden.** A household that can see channel 2.1
on the TV should see why Cinema will not play it rather than wonder where it
went. The DRM marker fails **closed**: `true`/`1` is protected, `false`/`0`
and absent are not, and *anything else* — a string, a null, an unfamiliar
number — is protected. The favorite marker uses the same parser with
fail-*open*, because a field that decides sort order is not a field that
decides whether to open a tuner.

The refusal is enforced again at start, not only in the lineup: a start
re-fetches the lineup forced, so it never rides the stale projection, and a
protected channel is 415 `drm_unsupported`.

**Legacy settings fields.** `PUT /api/v1/settings` still accepts
`live_tv_owner_node_id` and `live_tv_fenced_owner` from the single-owner model
#537 replaced, and ignores their values. Shipped Apple and Android clients send
`live_tv_owner_node_id` with every tuner-configuration save. Neither sends
`live_tv_fenced_owner`: both still define the change (`FencedOwner` in
`LiveTvApi.kt`, `.fencedOwner` in `LiveTv.swift`) but no production path
constructs it, so it is accepted only so an older or third-party client that
does send it is not refused. They still count as a Live TV
save, so they need `live_tv_config_generation` and bump it even when nothing
else changes. `GET /api/v1/settings` keeps `live_tv_owner_node_id` (always the
answering node) and `live_tv_transition_from_owner_node_id` /
`live_tv_transition_drain_before` (always `""` / `0`) for clients that decode
them.

### 17.4 Session status separates source, delivery and reception

`GET /api/v1/live-tv/sessions/{capability}/status` returns
`{state, channel, owner_node_id, encoder, output_height, media_sequence,
age_seconds, idle_seconds, signal?, error?}`. `channel` carries the source
format fields from §17.3; `encoder` and `output_height` describe plurx's
H.264/AAC delivery stream. Optional `delivery` is the full delivery plan, and
optional `sent_stream` (§9.7) describes what the session sends.

When the device exposes `/status.json` and names a busy tuner row for the
session's virtual channel, `signal` is
`{strength_percent?, quality_percent?, symbol_quality_percent?}`. All three
values are the device's normalized `0..100` readings. Strength is received RF
level; quality is the tuner's signal-quality reading; symbol quality reflects
whether demodulated symbols are arriving without errors. Read them together:
high strength with low quality can still be a bad signal, while symbol quality
below 100 means the tuner is seeing errors.

Signal is diagnostic and best-effort. It is cached for 4 seconds, a missing or
unsupported `/status.json` answer is cached for 15 seconds, and either case
never fails playback or the status request. The `signal` object is omitted
when the device cannot supply a bounded matching row; absence means
*unavailable*, not zero. The endpoint is capability-authenticated and the
device address, tuner resource and target IP never leave the owner.

### 17.5 The capability's three clocks

All enforced on a 250 ms tick:

- **Provisional, 40 s** — a start that is published but never activated dies.
  Sized to exceed the controller's 24 s start plus two 5 s activation
  exchanges, so a lost activation response cannot strand a tuner.
- **Idle, 45 s** — once activated, 45 s without a touch ends the session.
  Playlist, segment and status reads all touch it, so a client genuinely
  fetching segments never needs the keepalive; the PUT exists for the paused
  case. The web client heartbeats every 10 s and deliberately does *not*
  keepalive a hidden tab, so a backgrounded tab drops its tuner in 45 s.
- **Producer progress, 30 s** — independent of the client. If the encoder
  stops advancing the playlist the session ends. The start budget is separate
  and split: 15 s while the tuner has delivered *zero* bytes ("the channel may
  have no signal"), 30 s once bytes are flowing.

The keepalive extends `last_touch` and nothing else. It cannot revive an
expired session — the handler checks terminal state, cancellation and
activation *before* touching the clock, so a keepalive against a dead session
is 410 `capability_expired`, not a resurrection.

`DELETE` is idempotent by construction: a well-formed capability with no live
session succeeds, so a retried delete is 204. A malformed capability is 410.
Idle expiry performs exactly the same teardown; the difference is only who
started it and 45 seconds of tuner time.

Segments are `segment-<digits>.ts`, at most 10 digits; anything else is a 404
before any session lookup. The published window is at most 6 segments and a
request outside it is 410. At most 4 segment responses stream concurrently per
session; the fifth is 502.

Error codes: `invalid_request` (400), `channel_not_found` (404),
`request_timeout`/`startup_timeout` (408), `settings_conflict` (409),
`capability_expired` (410), `drm_unsupported`/`codec_unsupported` (415),
`stream_failed` (502), and `live_tv_disabled`, `tuner_capacity`,
`encoder_capacity`, `tuner_unavailable`, `device_unavailable`,
`owner_unavailable` (503). `tuner_capacity` means every tuner plurx may use is
held and carries `holders`/`watchable`; `encoder_capacity` means the tuners
were free but the owner's video encoder pool refused the transcode this route
needs — a copy route on the same channel would have started.

---

### 17.5 Library channels — a deterministic schedule over finite media

Library channels use the same finite HLS session service as ordinary VOD, but
only through the dedicated session route below. The server resolves the
effective immutable generation from its UTC clock, verifies the pinned file
fingerprint, supplies the source offset, and binds the complete typed worker
recipe to the durable request identity before producer placement. Activation
requires that exact pre-placement record, and the canonical media-session
recipe carries it through ownership transfer and recovery. Following
sessions do not consume the normal playback-start/history notification; an
ordinary session for the same user and item remains ordinary VOD.

Every response under this prefix is `Cache-Control: private, no-store`.
Personal-channel IDs that are not the caller's are 404. Shared definitions are
visible to signed-in users; only their owner or an administrator may mutate
them, and only an administrator may publish shared visibility.

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/library-channels` | bearer | Visible channel summaries with private favourite state and derived now/next; `management=true` is admin-only |
| POST | `/api/v1/library-channels/subject-previews` | bearer | Persist a subject preview; 202 acknowledgement with `job_id`, state, counts and stable `preview_seed`; body carries `recipe`, `request_id`, optional `preview_seed` |
| GET | `/api/v1/library-channels/subject-previews/{id}` | owner/admin | Poll state and at most 50 named decisions; `verdict=match\|no_match\|uncertain` and opaque `cursor` paginate; item IDs are decimal strings |
| DELETE | `/api/v1/library-channels/subject-previews/{id}` | owner/admin | Cancel preview work; saved-channel work and cached decisions survive |
| POST | `/api/v1/library-channels/preview` | bearer | Bounded recipe evaluation without file I/O or publication; accepts an opaque `cursor` plus reusable `preview_seed`, and returns `next_cursor`, `first_ten`, diagnostics and the effective seed |
| POST | `/api/v1/library-channels` | bearer | Idempotently persist a definition (201; replay 200); queue publication and return without inference |
| GET | `/api/v1/library-channels/{id}` | bearer | Definition, revision, generation pointers, and mutation capabilities |
| PUT | `/api/v1/library-channels/{id}` | bearer | Full expected-revision replacement; the working schedule stays active until the next rotation |
| DELETE | `/api/v1/library-channels/{id}` | bearer | Idempotent deletion with mandatory `expected_revision` and `request_id` query parameters; media is never deleted |
| POST | `/api/v1/library-channels/{id}/rebuild` | bearer | Rebuild with next-rotation or next-programme activation and optional reshuffle |
| GET | `/api/v1/library-channels/{id}/build` | bearer | Durable queued/building/ready/failed state, bounded error/count facts, active/pending generations, attempts, success and activation time |
| PUT | `/api/v1/library-channels/{id}/favourite` | bearer | Idempotently set the caller's private favourite |
| GET | `/api/v1/library-channels/guide` | bearer | At most 20 channels and 24 hours, capped at 1,000 derived occurrences; continue with the opaque cursor in `X-Plurx-Next-Cursor` |
| POST | `/api/v1/library-channels/{id}/resolve` | bearer | Resolve server-now only; opens no file and creates no session |
| POST | `/api/v1/library-channels/{id}/sessions` | bearer | Revalidate an occurrence and create one following finite-HLS session |

Recipe version 1 gains optional `subject`: trim, NFC normalization, at most 500
Unicode scalar values. Creation with an absent, null or empty subject keeps
ordinary rules. On update an **absent** subject preserves the stored subject;
explicit null or empty clears it. Advanced filters remain AND constraints;
explicit includes bypass subject matching but never eligibility, scope or an
explicit exclusion. New editors always serialize clearing. `subject_recipe`
on channel detail mirrors the recipe with decimal-string identifier arrays for
browser-safe round trips; ordinary numeric arrays remain accepted.

Saving and enabling require no preview or provider readiness. Subject work is
`queued`, `running`, `waiting_for_provider`, `complete`, `failed`, `cancelled`
or `superseded`. Progress is available as `matching` on owner/admin detail and
build responses. Polling returns total/processed/matched/rejected/uncertain,
`result_revision`, a bounded error, and named decision reasons/evidence. A
changed results/catalogue cursor returns 409 `subject_cursor_restart`; missing,
expired or unauthorized jobs return 410 `subject_preview_gone`. Preview leases
expire after 24 hours; restarting a preview reuses exact cached decisions.
Only `match` or explicit inclusion admits a title. Incomplete/provider errors
never become negative decisions. Existing rotations remain playable throughout
classification; publication retains normal next-rotation/next-programme rules.

The collection's canonical spelling has no trailing slash. The server also
accepts `/api/v1/library-channels/` for list and create during the first native
client rollout; new clients must use the canonical route.

`resolve` returns the channel and definition revision, generation, cycle and
ordinal, server time, half-open start/end boundaries, pinned item/file, source
position, and explicit capabilities. The session call repeats the generation
and occurrence plus a monotone client `tune_sequence`; it nests the existing
finite-HLS create body under `playback`. Its response is
`{playback: <StartResponse>, library_channel: <accepted purpose>}`. A slot that
changed between the two calls is 409 `channel_occurrence_changed`, and the
client resolves once more rather than starting stale media.

The runtime switch `library_channels_enabled` is always compiled and affects
resolve/session admission only. Listing, preview, authoring, empty-state help,
and existing schedules stay inspectable while it is off. Its readiness rows
(Settings → Live TV → Library channels) are advisory and cannot veto an administrator's explicit save.

Preview cursors bind the caller, normalized recipe, candidate-content digest,
and offset. Guide cursors bind the caller, channel-generation state, requested
window, and final ordered occurrence. A changed binding is `409
catalogue_changed` instead of a page assembled from two catalogue or schedule
states. Create, update, rebuild, and delete idempotency records live for 24
hours, are capped at 1,000 per account, and reject a reused request identity
with a different normalized operation.

Following authorization is not a one-time check. Every finite-HLS control
exchange reloads the durable session purpose and current channel state. A
disabled or deleted channel ends following with `410 channel_unavailable`; an
unavailable authoritative store refuses the exchange with `503
channel_store_unavailable`. Detached **Watch from start** playback has ordinary
VOD purpose and is unaffected by later channel state.

## 18. Trakt and the Curator seam

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/api/v1/trakt/status` | admin | Link state, sync state, pending device code |
| POST | `/api/v1/trakt/link` | admin | Begins the device-code flow |
| DELETE | `/api/v1/trakt/link` | admin | Deletes the stored token pair |
| POST | `/api/v1/trakt/sync` | admin | Nudges the sync loop; returns status immediately |
| GET | `/api/v1/coming-soon` | bearer | Curator calendar proxy, 28-day horizon, 15-minute cache |
| GET | `/api/v1/monarr/status` | admin | Active probe of Curator, plus watch-outbox counters |

### 18.1 Trakt

`POST /trakt/link` starts an OAuth 2.0 **device-code** flow — no redirect, no
callback URL, no browser round trip through plurx. It returns immediately with
`pending: {user_code, verification_url, expires_in}`; the client shows the
code and polls `GET /trakt/status`. A background task polls Trakt on the
interval Trakt named, adding 2 s on a slow-down, until expiry. On success the
access token is used once to learn the username, and **both tokens are sealed
with the node's credential key before the store write**, so the pair is never
durable in cleartext even momentarily. Missing client id or secret is a 409
telling you to add them first. Only one pending link exists per server, so a
second POST replaces the first.

`status` reports `configured` (both settings are saved — it says nothing about
linking), `linked`, `trakt_username`, `connected_at`, `last_sync_at` (omitted
when never), `syncing` (process-wide), `note`, and `pending`. `pending` is
suppressed when it belongs to another user, or when the link now exists and
the attempt carried no error — so a completed link clears itself while a
failed one stays visible until retried.

`DELETE /trakt/link` deletes the local row and drops in-memory scrobble
sessions. It does **not** call Trakt to revoke the token.

`sync` is a single notify on the loop's kick channel: it does not wait, does
not report the outcome, and cannot fail. The result appears later in `note`
and `last_sync_at`. The loop itself runs hourly, is skipped on a node that is
not a committed voter, refreshes the token when it is within 24 hours of
expiry, and then gates on Trakt's own last-activities value — if nothing moved
remotely, nothing moved locally, and a sync has run before, the pass returns
immediately. Otherwise it is genuinely bidirectional: it pulls watched movies,
watched shows and playback positions in, and pushes local-only watches out in
chunks of 500. Live scrobbling runs separately from the playback handlers.

### 18.2 `GET /api/v1/coming-soon`

Readable by any signed-in user, because it feeds the home screen. It proxies
Curator's calendar over a 28-day horizon with a 10-second timeout.

**The proxy is the feature.** A browser calling Curator directly would need
Curator's API key in its own JavaScript, and that key can edit the whole Curator
library. One server-side hop removes it.

The cache is process-global with a 15-minute TTL, not keyed by user — so each
node in a cluster keeps its own — and **the failure result is cached too**. A
Curator outage therefore produces an empty rail for the full quarter-hour even
after Curator returns.

When Curator is unreachable the fetch error is swallowed and logged, and the
response is still `200 {"configured": true, "entries": []}`. **There is no
distinction on the wire between "monarr is down", "the key was rejected", and
"the calendar is genuinely empty."** Unset settings return
`{"configured": false, "entries": []}` instead — an absent rail rather than an
error, because not pairing Curator is a valid choice.

Each entry is `{date, kind, title, detail, has_file, poster?, item_id?}`.
`poster` is always a plurx URL, and `item_id` is the local item so the card is
clickable. Curator's own ids are used server-side to resolve the entry and are
deliberately **not** serialized: forwarding another application's ids invites
someone to build on them.

Artwork is resolved *after* the cache read, so a title that finished scanning
two minutes ago picks up its poster immediately rather than staying pictureless
for the rest of the quarter-hour. The provider fetch is an SSRF boundary: a
relative path is resolved against TMDB, and an absolute URL is accepted only
over HTTPS on port 443, with no userinfo, and only from `image.tmdb.org`,
`static.tvmaze.com` or `covers.openlibrary.org` — redirects re-checked against
the same list, non-image responses rejected, and a 15 MiB ceiling on both the
declared and the streamed length.

### 18.3 `GET /api/v1/monarr/status`

Deliberately an active probe rather than a cached flag: the person looking at
it has just typed a URL and a key. It reads Curator's status endpoint and
changes nothing.

`{configured, reachable, version?, error?, watched_pending, watched_sent,
watched_failed}`. When `configured` is false it returns without probing, so
`reachable: false` with no `error` means "not configured" while
`reachable: false` with an `error` means the probe ran and failed. The three
error strings separate the three failures that look identical from a settings
screen: `cannot reach Curator at <url>: <root cause>`, `Curator rejected the API
key`, and `Curator returned <status>`. The root cause is the *deepest* error in
the chain, not the HTTP client's outer wrapper — the difference between a DNS
failure and a refused connection is the entire diagnosis in a two-container
setup, and the outer message discards it.

**How to read it, and the trap.** `configured` is an echo of what is stored
and goes true the moment a URL and a key are saved, correct or not.
`reachable` is live *only for the moment you called it*. And
`reachable: true` does **not** imply the coming-soon rail works: this probe
hits Curator's status endpoint, the rail hits its calendar. A key Curator
accepts for one and not the other reads as connected beside a permanently
empty rail, and §18.2 explains why `/coming-soon` will not tell you either.
When status says connected and the rail is empty, the answer is in the log at
target `plurxd::integrate`, message `coming-soon fetch failed` — and remember
the empty result is cached, so a fix takes up to 15 minutes to show. The three
`watched_*` counters are an unrelated fourth answer: `watched_pending` climbing
means Curator is down and the outbox is doing its job, while `watched_failed`
is terminal.

### 18.4 Where the scoped-key wall actually stands

[INTEGRATION.md](INTEGRATION.md) §2 describes a wall that runs both ways, and
it is real — but it stands on `POST /api/v1/scan` and
`GET /api/v1/scan/requests/{id}` (§6.3), not on either route in this section.
`/coming-soon` takes a bearer and `/monarr/status` takes an admin; neither
accepts a scoped key, and a `plx_` key on them is a 401.

That is the direction of the data, not an oversight: scan is Curator calling
**into** Cinema and needs a narrow credential Curator can hold, whereas these
two are Cinema calling **out** to Curator, holding Curator's key server-side. The
credential that matters here is Curator's key in Cinema's settings, and keeping
it off the client is the whole reason both routes exist.

---

## 19. Cluster administration

Every route is admin unless the row says otherwise. `/cluster/status` and
`/cluster/support-bundle` additionally accept the cache-only admin proof
(§2.2) so they still answer when the store cannot be reached.

| Method | Path | Auth | What it does |
|---|---|---|---|
| POST | `/api/v1/cluster/join-tokens` | admin | Mints one single-use **voter** join token |
| POST | `/api/v1/cluster/learner-join-tokens` | admin | The same, wire-distinct, for a **learner** |
| GET | `/api/v1/cluster/join-tokens` | admin | Outstanding (issued, unexpired) join tokens: `{fingerprint, raft_id, role, created_at, expires_at}` (milliseconds), at most 100; empty when not a cluster |
| DELETE | `/api/v1/cluster/join-tokens/{fingerprint}` | admin | Revokes one unused join token by its eight-hex fingerprint; 404 once it is used, expired or unknown |
| GET | `/api/v1/cluster/work/storage-domains` | admin | Library roots, applied `mappings`, latest `pending` revision/state, `waiting_on` (at most 32 rows) and distinct `waiting_total`. Each domain can have an aggregate background source reader limit through `storage_domain_source_readers` on `/api/v1/settings`. Without a domain limit, the per-root limits still apply. Library workers have a separate limit of two per provider. |
| PUT | `/api/v1/cluster/work/storage-domains` | admin | Array of `{library_id, root_path, domain_id}` saves the desired revision immediately, at most 256 roots / 64 KiB. Empty IDs are omitted for the global fallback. Returns 200 with `saved`, `revision`, `applied`, latest `pending`, `waiting_on` and `waiting_total`; 400 for invalid input or a stale library root. Eligible nodes apply atomically when affected jobs and disturbed-domain readers no longer depend on the previous mapping. [Apply status](server/STORAGE-DOMAINS-DEFERRED-APPLY-STATUS.md) |
| GET | `/api/v1/cluster/jobs` | admin | Optional `state` (a stored state, or `active` = queued+running+cancelling, `blocked`, `finished` = succeeded+failed+cancelled, `all`), `kind`, `group` (`library`, `analysis`, `dv`, `prep`, `subtitles`, `housekeeping`), `node_id`, `q` (substring of title, library or id), `by` (`requested_by`), `error_code` (exact last error code, `unknown` for none, across every retained row; failures a later run superseded are left out), `limit` (1–100; default 100) and `cursor` (the previous `next_cursor`). Queued, active and blocked lists are in claim order (administrator front, due, priority, age) with a 1-based `position` on queued rows; other lists are newest first. `total` counts every matching row. Each row adds `group`, `requested_by` (`playback`, `manual`, `schedule`, `discovery` or the stored consumer kind), `item_id`, `front`, `retry` (`null`, or a failed or cancelled job's newest later run `{job_id, state}`, `state` one of `queued`, `running`, `succeeded`, `failed`, `cancelled`: the same work started again by any path, an administrator retry included), `waiting_on` when a queued row waits on something nameable (a targeted library scan's value as in §6.3, or `output_capacity:<node>`: that node has less room than the `copy_output_prepare` or `encoded_output_prepare` job reserves, by the rule its claim uses; read from the node per request, and absent when the node does not say or is building another output), and `blocked` with `reason`, `refused_by` and `suggested_node` when it cannot start. `settled` is true on a failed row whose last error is a verdict about the file itself (`fragment_index_build` ended `unsupported`, `source_video_short` or `source_video_damaged`, `media_probe` ended `probe_refused`) or a `fragment_index_build` a newer index replaced (`publication_superseded`): history, not a failure to act on, with `retry_supported` false. `node_bound` is true when the job's payload names the one node it can run on; such a row carries no `suggested_node`. `waits_for_node` is the node a blocked row waits for: a `node_bound` row whose node takes no work, or a hydration whose artwork holder cannot be reached (blocked as `holder_unreachable` from its first hand-back). Bounded counts and up to 64 recent repair plans; payloads, paths and ownership tokens omitted |
| GET | `/api/v1/cluster/jobs/overview` | admin | `{observed_at_ms, paused_all, state_all, groups:[{id, running, queued, blocked, failed_24h, state, paused, drainable, completed_window, pace_window_ms, pace_per_min, eta_ms, churn, last_finished_ms}], churn:{window_ms, retries, yields, lost_leases}, causes:[{group, kind, code, count, retry_count, retrying, request_only, nodes, retryable, last_ms}], running, running_total, blocked, blocked_total, waiting_on_nodes:[{node_id, count, bound, unreachable, more, reason}], finished:[{group, kind, count, succeeded, failed, last_ms, node_id, nodes, title?, took_ms?, scan}], oldest_queued_ms:{all, <group>}, overdue_manual}`. `state` (and `state_all`) is the switch: `running`, `draining` (new work declined, queued work continues) or `paused` (nothing new claimed); `paused` stays for compatibility. Pace: a group's attempts that succeeded in the last 15 minutes, per minute; `eta_ms` is the queued count that can start (blocked left out) at that pace (`null` at zero pace or while the group or all work is paused). Churn: attempts finished in the last 5 minutes as `retry`, `yielded` or `lease_expired`, for all work and per group. Causes: every retained failure no later run superseded (a later run that succeeded, or that failed and is counted itself, so work that keeps failing counts once), by group and last error code, including failed analysis requests that never had a job (`request_only` of `count`, which the list cannot show) unless running them again could not help (its target node reports a different index engine and no reporting node runs the one it names, its target was removed, its source revision is gone, it was superseded, or it ended `unsupported`, `source_video_short` or `source_video_damaged`; a target that reports nothing retires nothing). A failed job whose last error is a verdict about the file (`fragment_index_build` ended `unsupported`, `source_video_short` or `source_video_damaged`, `media_probe` ended `probe_refused`) or a `fragment_index_build` a newer index replaced (`publication_superseded`) is a settled outcome, no cause and not in `failed_24h`; `kind` is the kind with most of them; `retry_count` is what `retry-cause` acts on now (retryable kinds and request-only analysis failures with no live later run) and `retryable` is `retry_count > 0`. `retrying` is how many of `count` have a queued or running later run: they are being retried, are in neither `retry_count` nor a failure nothing can retry, and a cause whose `retrying` equals its `count` is work in progress (`retryable` is then `false`). `running` and `blocked` hold at most 50 list rows; `blocked` also holds queued jobs pinned to a node in maintenance or a learner that is not serving (`reason`, `refused_by`, `suggested_node`). `waiting_on_nodes` counts the `blocked` rows that carry `waits_for_node`, per node, and exactly those: `count` rows, of which `bound` can only run on that node and `unreachable` copy artwork it holds; `more` when the node may hold more than the rows read; `reason`, why they wait (why the node takes no work, or that it cannot be reached). `nodes` is `{<node_id>: {running, queued_pinned}}`, counts not rows: running jobs by owner and queued jobs pinned or targeted to the node. `finished` groups terminal attempts of the last 30 minutes by kind. Its `scan` is `{jobs, added, updated, unchanged, removed}` summed over the library scans that finished, and is `null` for other kinds, or when any of those scans has no stored result; `unchanged` is the newest count per scanned path, not a sum over repeat scans. |
| GET | `/api/v1/cluster/jobs/{id}` | admin | Durable summary, latest 16 attempts and first 100 interests. Each attempt carries `outcome` (`succeeded`, `failed`, `cancelled`; `yielded`: requeued uncharged; `retry`: requeued and charged; `lease_expired`: its owner stopped renewing) and `error_code`, the failure or yield reason (for a yield, why the node gave the job back, such as `node_local_refusal`, `source_changed`, `foreground_preempted` or `library_turn_limit`). `more_waiters` identifies truncation. `job.retry` is the newest later run and `job.waiting_on` the `output_capacity` wait as in the list, and `job.index_diagnostic` is `null` or the bounded index diagnostic an analysis build recorded (`selected_stream`, `expectation_provenance`, `covered_ms`, `expected_ms`, `container_ms`, `fragment_count`, `output_bytes`, `elapsed_ms`, `budget_ms`, `exit_category`, `stderr_tail`, …). Add `?explain=true` to sample the first blocking store claim predicate on the serving node. An empty block with `evaluated=true` means these predicates passed. Placement, physical capability and turn arbitration are checked separately. |
| POST | `/api/v1/cluster/jobs/{id}/prioritize` | admin | Idempotently raises a queued Dolby Vision title-scan or F+ refit job ahead of ordinary maintenance. The original job, interests, retry timing and resource admission still apply. Returns `{id, prioritized: true}` on success. A job that is already running answers `{id, prioritized: false, running: true}`: its claim took it off the front and nothing is kept for a later retry. 404 for other work, 409 when the job cannot be prioritized |
| POST | `/api/v1/cluster/jobs/{id}/cancel` | admin | Idempotent cooperative cancellation; running children retain reservations until joined or expired |
| POST | `/api/v1/cluster/jobs/{id}/retry` | admin | JSON `request_id` UUID identifies one deliberate retry; failed/cancelled core work creates a fresh admin interest or fragment analysis generation. Optional `node_id` (a member that takes that kind of work) pins the job the retry creates to that node; a retry that joins existing work pins nothing, and a replay of the same `request_id` returns its original job without pinning again. A refusal names its cause (source changed, queue full, quota). A failure that is a verdict about the file (`settled` on its row) answers `409`: running it again would end the same way, and a changed file is analysed anew. Preserve the UUID across transport retries; active work returns conflict |
| POST | `/api/v1/cluster/jobs/{id}/front` | admin | Empty body. Moves any queued job to the front of every node's claim order, so the next eligible node to take work of its kind claims it. Returns `{id, front}`; 409 with a plain message when the job is not queued |
| POST | `/api/v1/cluster/jobs/{id}/run-on` | admin | JSON `{node_id}` (a committed member). A queued job is pinned so only that node claims it (`{id, outcome: "pinned", node_id}`); `{"node_id": null}` clears a queued job's pin (`{id, outcome: "unpinned"}`). A failed or cancelled one is retried pinned there: the retry response, with `node_id` only when the retry created a job now pinned there (an `existing` outcome joined queued work and pinned nothing). 409 with a plain message when the node is not a member, is in maintenance, is a learner that is not serving or cannot run that kind, the job's payload names its own node, or the job is running or succeeded |
| POST | `/api/v1/cluster/jobs/pause` | admin | JSON `{group, paused}`; `group` is a job group or `null` for all background work. Replicated: claims of a paused group stop on every node (the analysis lane follows `analysis`); running work finishes. Playback and recordings never pause. Returns `{group, paused}` |
| POST | `/api/v1/cluster/jobs/drain` | admin | JSON `{group, draining}`; `group` is a job group or `null` for all background work. Replicated: while draining, admission of new work of that group is declined (`409 group_draining` on the routes that ask for it; automatic producers skip), queued and running work continues, and a request a viewer waits on is still accepted. Draining ends a pause of the same scope and pausing ends a drain. Returns `{group, draining}` |
| POST | `/api/v1/cluster/jobs/retry-cause` | admin | JSON `{group, code, node_id?, cursor?}`: retries every retained failure of that overview cause that its `retry_count` counts, at most 500 per call, optionally pinned to a member: failed jobs whose kind takes a retry and that have no live later run, newest first by `(updated_at_ms, id)`, then for `analysis` failed analysis requests that never had a job (with `node_id`, only those for that target node; a reopen keeps its request's node), oldest first, within the bulk reopen's headroom. A request's retry is derived for its target: a fragment-index retry names the index engine that node reports now (what it named, while the node reports nothing). A failed copy-index coordinator among those requests is released instead of queued again, which needs no headroom, and is counted in `released`, not `retried`: it is rebuilt when its title is next played as a copy, and `note` says so. A request whose target reports another engine while no reporting node runs the one it names is not queued again either: it is settled as `pipeline_superseded` and counted in `superseded`. A second call right after acts on none. `409 group_draining` while the group or all work is draining. Returns `{retried, released, superseded, existing, skipped, more, cursor, note}`: `existing` counts retries that joined queued work; `more` is true only when a next failure exists that this call did not reach (the cap or the headroom stopped it), and then `cursor` (an opaque string, otherwise `null`) is sent back as `cursor` to go on past the failures already acted on, so failures that cannot be retried never hold back the ones behind them; `400` for a cursor the server did not issue |
| GET | `/api/v1/cluster/nodes` | admin | Live roster, capacity, protocol range, per-node readiness |
| GET | `/api/v1/cluster/status` | admin (cache-only ok) | The aggregate: roster + own snapshot + cached peer observations |
| GET | `/api/v1/cluster/features` | admin | Every cluster feature per node: setting, `state` (`cannot_admit`, `working`, `idle`, `refusing_some`, `falling_back`, `off`, `not_applicable`, `not_reporting`), counters since start and over the last hour, last success/refusal and up to 32 recent refusals; plus each node's `admission {can_admit, unknown_dimensions}`. Fans out to peers through `/internal/v1/cluster/features/local` (2 s); a peer that does not answer is `reachable: false` with no cells. Shape: [CLUSTER-FEATURE-VISIBILITY.md](cluster/CLUSTER-FEATURE-VISIBILITY.md) |
| GET | `/api/v1/cluster/support-bundle` | admin (cache-only ok) | ZIP: the aggregate, a redacted log tail, a README, a manifest |
| POST | `/api/v1/cluster/backups` | admin | Builds one portable, checksummed backup from this voter's published snapshot; skips with `status: skipped` when another voter holds the lease |
| POST/DELETE | `/api/v1/cluster/nodes/{node_id}/restart-preparation` | admin | Fences and unfences new mutable media work on **this** process |
| POST | `/api/v1/cluster/nodes/{node_id}/promote` | admin | Promotes a ready learner to voter |
| POST/DELETE | `/api/v1/cluster/nodes/{node_id}/maintenance` | admin | Enters and clears the durable maintenance fence on **this** process |
| POST | `/api/v1/cluster/nodes/{node_id}/intake` | admin | Body `{accepting}`. `false` enters maintenance, `true` leaves it, on the named node: this node runs it itself; another node is asked over the signed `/_internal/v1/activity-intake` exchange and prepares its own fence. Returns that node's roster; refusals keep their code (`maintenance_preflight_unsafe`, `maintenance_resume_unsafe`, …) and sentence. `node_not_found` for a non-member; `409 intake_needs_cluster` on a server that is not a replicated cluster member |
| POST | `/api/v1/cluster/election` | admin | Forces a leadership change |
| GET | `/api/v1/cluster/ingress` | bearer | Up to 8 client **origins** of this cluster's voters, the answering node first, each with a host name to show |
| GET | `/api/v1/cluster/media` | admin | Media-pool placement diagnostics |
| POST | `/api/v1/cluster/media/offers` | admin | Diagnostic placement offers for one file |
| POST | `/api/v1/cluster/leave` | admin **+ body `node_id` = this backend** | Removes this process from membership, then drains and exits |
| POST | `/api/v1/cluster/protocol/learner/{activate,deactivate}` | admin | Narrows or widens the active protocol range |
| DELETE | `/api/v1/cluster/nodes/{node_id}` | admin | Removes another voter or learner — never self |
| POST | `/api/v1/cluster/join/{redeem,finalize}` | **join-token digest** | Stages, then confirms, a voter |
| POST | `/api/v1/cluster/learner/join/{redeem,finalize}` | **learner token digest** | The same on the learner path |
| GET | `/api/v1/cluster/artwork/{filename}` | **cluster HMAC** | Serves node-local artwork to a peer |

`POST /api/v1/cluster/media/offers` reports `shared_source_pressure` once for
the requested file. `foreground_window_protected` means the storage arbiter
is protecting a foreground reader's window. `background_reader_slots_held`
means two distinct background holders use the same applied domain.
`unknown` covers unavailable or incomplete evidence. These are advisory
facts about existing commitments. The worker still checks source access and
admission when it prepares playback.

`GET /api/v1/cluster/media` can include `nodes[].io.relay_ingress`.
`POST /api/v1/cluster/media/offers` reports the answering ingress's
optional `local_relay_ingress` separately from the worker offers. Each
object reports `downstream_queue` and `upstream_body`, with `waits`,
`waited_micros` and `no_progress_deadlines` for each. The first measures
waiting for space in the relay queue. The second measures waiting for the
peer's response body. `body_bytes_handed_to_http` counts bytes handed to
the local HTTP body in the same 30-second observation window. Network and
egress capacity remain unknown, and
`network_capacity_bytes_per_second` is `null`.

A fragment job retry retains its exact copy-video variant. If the source or
pipeline changed so that variant cannot be resolved, it returns conflict; use
the media detail analysis action to request a new current generation.

`GET /api/v1/cluster/ingress` is the one route here any signed-in user may
call. It lists the **origins** a client can reach this cluster through:

```json
{
  "node_urls": ["https://media1.lan:32443", "https://media2.lan:32443"],
  "nodes": [
    {"url": "https://media1.lan:32443", "label": "lab1"},
    {"url": "https://media2.lan:32443", "label": "lab2"}
  ]
}
```

`node_urls` and `nodes` are the same list in the same order, at most 8 long.
The answering node comes first when it is a voter; the rest are the other
committed voters heard from recently. A learner, a node still joining, and a
node that publishes no client origin are never listed, and a standalone server
returns both lists empty. Each `url` is the origin that node publishes for
clients (`cluster.client_url` in [OPERATIONS.md](OPERATIONS.md)), not the
address other nodes use. Each `label` is the node's short host name, or the
origin's host when the node has no name. The answer never carries node ids,
Raft addresses or private ports.

### 19.1 Joining

```
 admin ─▶ POST /cluster/join-tokens ──▶ {token, expires_at, raft_id}
                    │  token row: issued · role · expires_at
                    │  the operator copies the token to the fresh node,
                    │  which decodes it LOCALLY and never sends it back
                    ▼
        POST /cluster/join/redeem   ── sha256(token) + identity fields
                    │  one Raft transaction: claim origin, reserve token,
                    │  install role intents, publish staged node, CAS the
                    │  active protocol range
                    ▼  token row: redeeming, bound to ONE node id
        POST /cluster/join/finalize ── voter ⇒ committed VOTE
                    │                  learner ⇒ committed member, NOT a voter
                    ▼  token row: redeemed (terminal)
             VOTER ◀── promote ── LEARNER
                    │
     the way out:   maintenance → restart-preparation → leave / DELETE node
```

The issued token carries the cluster id, an allocated Raft id, the bootstrap
peers, and the cluster secrets, sealed with a per-token key. The joining node
decodes it locally and sends only its **digest**, so the secrets never cross
the public listener. These four routes take no account token at all, and the
code states both directions of the reason: requiring one would make a fresh
node impossible to admit, and accepting one would widen an admin token into a
node credential.

Because the route is deliberately unauthenticated, every identity field is
validated *before* any replicated read, and possession is checked with one
indexed lookup before the quorum protocol read — so an unknown digest cannot
buy leader traffic.

**Single use.** The row moves `issued → redeeming → redeemed` and never back.
Redemption binds the credential to exactly one generated node id, so a leaked
token cannot admit a second machine (409 `join_token_reserved`); a retry from
the *same* node id is idempotent. An expired `issued` row is the API's only
**410**. Expiry and redemption both stop reserving the Raft id, so an
abandoned token does not consume the id space.

**The voter/learner split is in the wire, not a flag.** The learner token has
a distinct prefix, distinct associated data and a distinct version constant,
so a build that only knows the voter form refuses it three times over rather
than reinterpreting a learner payload as a voter join. The redeem request has
no role field at all: the role is written into the token row by the issuing
admin and read back from there, because the request body is under the joiner's
control and the token row is under the coordinator's.

### 19.2 `GET /cluster/nodes`

A live read per request. Beyond the obvious roster fields, five distinctions
are load-bearing:

- **`role` vs `is_voter`** — `role` is the durable *admission* role; a voter
  keeps it while Raft temporarily carries it as a non-voting learner during
  catch-up. Conflating them mislabels a joining voter as a permanent learner.
- **`removal_pending`** — a durable removal fence still owns this node, which
  can remain in Raft membership after a rejected or indeterminate request.
  Exposed rather than rendering the node as fully operational.
- **`learner_protocol_ready`** — the binary running *now* proved the protocol
  by writing its capability row inside the same transaction as its current
  heartbeat. `false` here is exactly what blocks activation.
- **`bounded_read_ready`** — a fresh local quorum and apply proof. A learner
  is a read worker only while this is true, and losing it removes the node
  from readiness and placement without changing voter redundancy.
- **`capacity`** — `{voting_nodes, voting_quorum, voting_failure_tolerance,
  non_voting_replicas, ready_read_workers}`. Capacity and quorum are
  deliberately separate arithmetic: a learner adds a recoverable copy and
  possibly a read worker, and increases *neither* quorum nor failure
  tolerance. Do not infer either from the length of `nodes`.

`protocol` reports `active_min`/`active_max` (what the cluster's replicated
features require) beside `binary_min`/`binary_max` (what *this* binary
implements) and `learner_protocol_pending`, which names the nodes blocking
activation.

### 19.3 `GET /cluster/status` — an aggregate that does no fan-out

The request reads three node-owned projections: the 5-second roster cache,
this process's own live snapshot, and the 5-second peer-status cache. It
performs **no** store or peer I/O. The fan-out happens in a background loop
every 3 s, probing at most 8 peers concurrently under one shared 2-second
deadline, each peer capped at 1 s and 256 KiB. An unpopulated roster cache is
503 `cluster_roster_unavailable`; an expired one is `cluster_roster_stale`.

Peer states are kept apart deliberately, because collapsing them prints
"unreachable" for a node that has just replied:

| `observation` | Means |
|---|---|
| `answered` | success, body deserialized, and the `node_id` matched who we asked |
| `unreachable` | silence: not reachable, no HTTP base, or transport said so |
| `timed_out` | too slow inside the per-peer or shared budget |
| `refused` | answered 401/403 — **evidence the node is up**, so look at cluster secrets and clock skew, not at power |
| `http_error` | any other non-success status. Also an answer |
| `invalid_response` | the body would not deserialize, or the sample was older than 5 s |
| `identity_mismatch` | the roster and the answering process disagree about identity — configuration, never transient |
| `unavailable` | *this* node's cache holds nothing for that member |
| `peer_limit` | beyond the 8-peer probe budget, so never probed |

`error_class` narrows `unavailable` further into `not_observed` (the cycle ran
and produced nothing), `cache_unavailable` (no cycle has completed — a node
that just started) and `cache_stale` (cycles have stopped completing).

`sample_age_ms` is computed differently for self and peers on purpose: for a
peer it is the *local monotonic* age of the cache entry, never the peer's own
clock, because skew would otherwise make current evidence look stale or
future-dated evidence look permanently fresh. Anything past 5 s is forced to
`invalid_response` and can never read as healthy.

`verdict` is `{safe_to_restart_one, candidate_node_id, blockers[],
warnings[]}`. The candidate is chosen from committed-roster order rather than
from whoever served the aggregate, so every observer with the same evidence
names the same node — otherwise two operators could concurrently prepare two
different voters. The aggregator never proxies the mutation; it must be sent
to the named node directly.

`replica_check` is the latest comparison of the nodes' databases, absent
before the first one: `{check_id, requested_at_ms, state, applied_index,
compared_nodes[], missing_nodes[], mismatches[], undecided_tables[]}`. `state`
is `running`, `complete` or `incomplete`. Each mismatch is `{node_id,
check_id, tables[{table, rows, expected_rows}]}`; an older `check_id` means the
node has not answered since; equal counts mean different content.
Findings also appear as the warnings `replica_rows_differ`,
`replica_rows_undecided` and `replica_check_incomplete`, never as blockers.
The answer comes from this node's last look, up to 5 minutes old.

**How to read it.** Start at `verdict`. `safe_to_restart_one: true` with a
candidate and no blockers is the healthy shape; a `mixed_builds` warning
beside it is expected during a rollout. Then read `nodes[]`: healthy is
`answered`, a small `sample_age_ms`, no `error_class`, and
`status.serving.ready`. When `verdict` blocks, read the blocker codes before
the node rows — `majority_not_preserved`, `leader_term_disagreement` and
`protocol_incompatible` are cluster-wide facts and name no node, while the
rest carry a `node_id` and point you at that node's own status object. And
note that `maintenance[]` is a *separate* per-node judgement: a node unsafe to
put into maintenance may still be a perfectly healthy member, because entering
maintenance has stricter target-specific requirements than surviving a peer's
restart.

### 19.4 Maintenance, restart preparation, promotion, election

**Maintenance and restart preparation must be sent to the target itself** — a
mismatched `node_id` is a 409 saying so. Both are serialized against every
other planned-outage operation, both take a replicated claim, both collect a
*fresh* direct aggregate as a preflight, both open a local fence bounded by
the committed lease, wait for pre-existing admissions to settle, and only then
commit. Any expiry along the way says "run preflight again".

Restart preparation adds two refusals maintenance does not have: the
aggregate's verdict must say a restart is safe, and **this node must be the
aggregate's named candidate** — otherwise it tells you to open the candidate
node directly. Its response carries `restart_commands`, populated only once
the node is drained, and they are **advisory text**: the daemon never invokes
a supervisor.

The maintenance verdict deliberately differs from the rollout verdict: it
admits a *busy* target, because fencing is how work drains, and it admits the
*leader*, because the core hands leadership off before the durable fence
commits.

**Promotion is one-way** — there is no demotion route in this release. It
refuses unless the target is a committed non-voter admitted as a learner, with
a fresh heartbeat showing reachable, bounded-read-ready and zero apply lag,
that then applies a new quorum-confirmed barrier, and with a storage probe no
older than 30 seconds reporting at least 512 MiB of headroom.

**Forced election** exists mainly for a leaderless but otherwise reachable
voter set, so its preflights read *local* applied state; Raft still requires a
real quorum to elect or commit. It refuses without quorum, and while any
removal, promotion, join staging or maintenance is pending.

### 19.5 Leaving, and removing someone else

`POST /cluster/leave` is the irreversible one, and the body's `node_id` must
equal this backend's own — requiring it binds the destructive POST to the
backend the operator confirmed, so a non-sticky load balancer cannot route the
confirmation and the action to different nodes. Membership removal is
**synchronous** and shutdown is signalled only after the change commits, so a
refused leave keeps serving normally. A voter self-leave is permitted even for
the leader, because the departing process is still alive to settle its owned
work and commit a membership excluding itself.

`DELETE /cluster/nodes/{node_id}` refuses self-removal (use leave), the
current leader, and any removal that would leave fewer than three voters.
Offline work owned by the target is settled **before** the membership change
commits, never after, because a half-committed removal leaves packages owned
by a node that no longer exists. It is irreversible: the node must re-join
with a new token.

Once removed, the node's serving role is `Fenced` and every route but
`/healthz` and `/metrics` answers `node_removal_fenced` (§3.2).

### 19.6 `GET /cluster/artwork/{filename}`

The only route authenticated by a filename-bound HMAC. The caller sends its
node id, a timestamp and a signature over
`"plurx-artwork-v1\n{node_id}\n{timestamp_ms}\n{filename}"`, keyed by the
cluster API secret. Verification requires the timestamp within **60 s**, a
valid MAC, **and** that the named node is currently a live member. Anything
else is a bare 401.

The filename is bound *into* the signed message, so a captured proof
authorizes exactly one file and nothing else. It does not accept an account
bearer because this is a peer-to-peer capability, not a household one — the
same rule the join routes state from the other direction. And it **never
proxies a second hop**: the handler reads local bytes only, so a filename
absent everywhere is a bounded 404 instead of a fan-out cycle around the
cluster. The user-facing image route (§6.7) is the one that races peers.

A non-voting learner answers this route too: it advertises the artwork it
prepared, and it may be the only node that holds it.

The reserved `variant-{64 lowercase hex artifact key}` name serves a published
artwork derivative under the same exact-name proof. The response must match
the committed blob digest and byte count on the serving node. It never reads
an unpublished staging file, never resizes for a peer, and still rejects a
`size` query. Older peers return a bounded miss for this name.

### 19.7 `GET /cluster/support-bundle`

A ZIP of four entries: the aggregate as pretty-printed JSON, the last 200
entries of the **cluster** log ring, a README stating what the archive
excludes, and a SHA-256 manifest. Every log message passes through a redactor
that replaces the whole message when it contains any of `authorization`,
`bearer`, `token`, `secret`, `password`, `signature`, `api_key`, `username`,
the join-token prefix, or any path separator, and truncates whatever survives
to 512 characters. Size is bounded on every axis: 64 roster rows, 8 peer
payloads each capped at 256 KiB when fetched, 200 log entries.

---

## 20. The Plex-compatible façade

Mounted at Plex's own absolute paths, **not** under `/api/v1`. Tier 1: the
endpoint set the Kodi-family clients actually use ([CLIENTS.md](CLIENTS.md)
§3). It is a façade over the *same* services rather than a fork, so a bug
fixed in the decision engine is fixed for a native client and for Kodi at
once.

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/` | none | Capabilities container for Plex clients, the web app for browsers |
| GET | `/identity` | none | `machineIdentifier` and version, before sign-in |
| GET | `/library` | `X-Plex-Token` | Two children: `sections` and `recentlyAdded` |
| GET | `/library/sections` | `X-Plex-Token` | One directory per Movies/Shows library |
| GET | `/library/sections/{id}/all` | `X-Plex-Token` | Up to 5000 top-level items, with per-user view state |
| GET | `/library/metadata/{key}` | `X-Plex-Token` | One video (movie/episode) or directory (show/season) |
| GET | `/library/metadata/{key}/children` | `X-Plex-Token` | Children of a show or season |
| GET | `/library/metadata/{key}/{kind}` | `X-Plex-Token` | Artwork — `art` serves the backdrop, anything else the poster |
| GET | `/library/parts/{file_id}/{mtime}/{name}` | `X-Plex-Token` | Direct play with range support. `{mtime}` and `{name}` are parsed and discarded; only `file_id` selects the file |
| GET | `/photo/:/transcode` | `X-Plex-Token` | Image-resizer shim. Parses `?url=` and returns the original — **no resizing happens** |
| GET | `/:/timeline` | `X-Plex-Token` | Writes playback progress |
| GET | `/:/scrobble` · `/:/unscrobble` | `X-Plex-Token` | Marks watched/unwatched, cascading over the item tree |
| GET | `/search` · `/hubs/search` | `X-Plex-Token` | Identical handler; text search capped at 50 hits |

**Tokens.** `X-Plex-Token` values are ordinary plurx tokens, not plex.tv
tokens. The value is read from the header or from a same-named query
parameter, hashed, and looked up like any other. There is no anonymous
fallback: a missing or unknown token is a 401. Only `/` and `/identity` are
credential-free, so discovery works before sign-in. The access log strips the
entire query string on every request rather than enumerating token spellings.

**Format.** Every façade response is XML with
`Content-Type: application/xml;charset=utf-8`. Content negotiation is not
implemented — see §23.

**How `/` decides.** The dispatch is header-based, not User-Agent-based: any
of `X-Plex-Token`, `X-Plex-Client-Identifier` or `X-Plex-Product`, or an
`Accept` containing `xml` but not `html`, gets the Plex capabilities
container; everything else gets the web app shell. (A separate User-Agent
classifier exists for playback network priors and is not consulted here.)

**The machine identifier** is the replicated instance id, on a standalone
server and on every node of a cluster, so a cluster is one server to a Plex
client. `cluster.present_nodes` changes it to the node id on cluster members.
It always matches what GDM advertises as `Resource-Identifier`, because Plex
clients dedupe GDM records on that field; the switch reaches both without a
restart.
The advertised version is bare semver on purpose: several clients compare it
numerically and a git build stamp would not parse.

**GDM discovery.** A UDP responder on `239.0.0.250:32414` answers only
payloads beginning `M-SEARCH`, unicast back to the sender, with
`Content-Type: plex/media-server` and the identifier, name, port and version.
It is multicast-TTL-scoped to the LAN, which is what keeps it from being a
reflection amplifier, and it is **disabled entirely when the HTTP bind is
loopback** — publishing a loopback address would give every client a button
that can never connect. The port can be overridden by environment variable; an
unparseable value or a port the kernel refuses disables the responder with a
warning rather than failing startup.

**The façade never contacts plex.tv** (REQ-PLEX-3). There is no PIN-link flow
and no sign-in redirect anywhere in `plurx-compat-plex`. The separate Plex
source connector (REQ-PLEX-4, `plurx-plex`) does contact plex.tv, server-side,
to link a user's own Plex account and import Plex servers as shared sources. Tier 2 — emulating plex.tv so Infuse, VidHub,
Symfonium and the official Plex apps work — is deferred.

**What the façade does not expose.** Books and Home libraries have no honest
Plex section type, so they are absent from `/library/sections` and every
metadata handler 404s them; the same is true of book, audiobook, folder, video
and photo item kinds.

---

## 21. Internal node-to-node RPCs — not public API

> **Do not build against anything in this section.** These paths are a private
> control plane between plurxd processes in one cluster. They carry no
> compatibility promise, and their paths, bodies and status codes change
> without notice or version bump. **Account credentials are never accepted on
> this surface and never forwarded across it** — a user or admin bearer, an
> `X-Plex-Token`, or an HLS capability gets a 401 at every one of these
> handlers, because they read peer authority out of the cluster headers and
> nothing else. That is asserted by test, not by convention. The paths are
> documented here so that an operator reading an access log or a firewall rule
> can tell what they are looking at.

### 21.1 What signs a request

Per-node **Ed25519** cluster authority — a durable per-node key. No shared
secret and no HMAC is used on any route in this section (the artwork HMAC in
§19.6 is a different wire).

```
   caller node                                receiver node
   ───────────                                ─────────────
   sign_internal_peer_request(               exact_auth_from_headers()
     target, ts, nonce,          ──HTTP──▶   authorize_internal_peer_*(
     METHOD, PATH, BODY)                       auth, METHOD, PATH, BODY)
        Ed25519 over the exact                    │
        route + raw bytes                         ▼
                                              handler
   authorize_internal_peer_response  ◀──────  sign_internal_peer_response(
     (status ‖ body)                            nonce, path, status ‖ body)
```

Headers: `x-plurx-cluster-node`, `-target`, `-time-ms`, `-nonce`,
`-signature`, and `x-plurx-response-signature` on signed responses. Four
predicates gate the routes — one for the activity snapshot (committed voters),
one for exact request authority (any committed member, learners included), a
read variant under a tighter window, and a voter-only variant.

A private additive response header, `x-plurx-peer-auth-refusal`, distinguishes
`invalid_proof`, `rate_limited`, `replay_capacity` and
`authority_unavailable` on a peer-authentication **401**. The status and
response body are unchanged. Ordinary user-token refusals have no header.
This is advisory diagnostic metadata, never an acknowledgement, response
signature or authority proof. Missing, unknown, repeated or over-32-byte
values remain an unclassified refusal; metadata on a successful response is
ignored and cannot replace its mandatory exact signature. It neither extends
a deadline nor requests an automatic retry.

Common checks: the target must be this node; the timestamp must be within
**30 s** (**5 s** for the read variant); sender and target must differ; the
signature must be 128 hex characters over the exact method, path and raw body;
the nonce must be a canonical UUID admitted once, from a bounded replay cache
that *refuses* rather than evicts when full; and a global rate bucket runs
ahead of any signature work. The transport disables redirects, reads under one
deadline and a byte budget, rejects an over-budget `Content-Length` before
streaming, and refuses a response signed for the wrong node or nonce.

### 21.2 The routes

| Method | Path | Body limit | What it does |
|---|---|---|---|
| GET | `/_internal/v1/activity-snapshot` | — (signed exact member read) | Bounded node-local delivery and Source processed-work snapshot. Includes committed learners. The response is signed by the owner; an older node without this exact exchange appears as an unavailable Activity peer during the coordinated upgrade |
| POST | `/_internal/v1/activity-source-processed-stop` | 256 B (signed exact member request) | Stops one exact Source processed operation or retained B processed successor on the named member and waits for its owner settlement or confirmed Source End. Body binds `node_id` and one-way `stop_id`; signed empty 204 means settled, 404 absent, 503 unresolved. No household credential crosses this route |
| POST | `/_internal/v1/activity-control` | 1 KiB (signed exact member request) | Runs one admin Activity control on the named member: `{node_id, control: {action: stop_stream|stop_process|release_retained|stop_offline|skip_producer|stop_producer, …}}`. Answers a signed 200 carrying `{status, code, message, body}` so the ingress relays the member's own outcome. No household credential crosses this route |
| POST | `/_internal/v1/activity-intake` | 1 KiB (signed exact member request) | `{node_id, accepting}`: the named member enters or leaves maintenance itself. Same signed answer shape as `activity-control` |
| POST | `/_internal/v1/activity-starts` | — (signed exact request) | This node's own page of start-attempt rows for the fleet `activity/starts` read; response is signed by the node |
| GET | `/_internal/v1/clock` | — (empty exact request) | Signed `{node_id, received_unix_ms, sent_unix_ms}` for four-timestamp clock observation. Any exact committed member, including a learner; unchanged 30 s auth window. The prober captures the exact signed request timestamp and bounded-body receipt before verifying the response; 1 KiB response budget and 2 s peer deadline. The route itself only measures; since 2026-10-04 (#793) the observations it supplies feed the cluster clock guard, which refuses takeover, the expired-session scan, membership changes and readiness only while the Developer switch `cluster.clock_guard_enforced` is on (default off; see OPERATIONS.md). |
| GET | `/api/v1/internal/cluster/operations-status` | — | This node's own operations status, for the aggregate |
| GET | `/internal/v1/cluster/features/local` | — (signed exact member read) | This node's own cluster-feature cells and admission, for `/api/v1/cluster/features`. The response is signed; an older node without the route appears `reachable: false` |
| POST | `/internal/cluster/sharing/node/key` | 1 KiB | Exact-request member-authenticated (401 unsigned otherwise); every other answer is signed. Open on learners and in maintenance. A malformed request is 400 `sharing_handoff_invalid_request` on every node; otherwise nodes without the key answer 404 `sharing_handoff_not_holder`, and each member may make each kind of request once per 20 s (429 `sharing_handoff_rate_limited`). The node holding the saved Tailscale API key acts for the requesting member's own device: `{"op":"join","public_key":<32-byte X25519, base64>}` deletes the member's earlier recorded device and returns `{public_key, sealed}` (a single-use auth key sealed to that key); `{"op":"keep"\|"remove","device":<id>}` disables key expiry for, or deletes, a non-external device named exactly `cinema-<server>-<member>` (409 `sharing_handoff_device_mismatch` otherwise). See [SHARING-OWN-NODE.md](features/SHARING-OWN-NODE.md) |
| POST | `/api/v1/internal/auth/cache-revocation` | 256 B | Propagates one credential-revocation phase |
| GET | `/internal/v1/media/snapshot` | — | This node's media-pool snapshot |
| POST | `/internal/v1/media/offers` | 64 KiB | One placement bid; starts no work |
| POST | `/internal/v1/media/quality-candidates` | 64 KiB | Exact-request cluster authentication precedes source access. Returns this worker’s recipe-bound quality candidates for the source stamp, device capabilities, selected tracks, audio offset and presentation. Four concurrent reads and a 2 s deadline bound inspection; no encoder starts. Invalid requests return 400, exhausted read permits 429 and deadline expiry 504. The caller retains the worker identity; unavailable or older workers supply no candidate evidence. |
| POST | `/internal/v2/media/quality-candidates` | 64 KiB | Exact-request cluster authentication precedes source access. Accepts the catalog request, remaining `budget_ms` and optional expected planning binding. Returns validated candidates, `complete` and typed `causes`; deadline expiry retains validated partial rows with incomplete status. Four read permits are shared with v1; the request bounds inspection to the shorter remaining allowance or 1.5 s. Invalid bodies return 400 and exhausted permits 429. No encoder starts. Protocol 8 workers carry dispatch bindings; v1 fallback is incomplete discovery evidence and cannot dispatch a canonical recipe. |
| POST | `/api/v1/internal/media/shared-cache-canary` | 1 KiB | Proves shared-cache identity and generation |
| GET | `/internal/media/cache-copy/{recipe}/{digest}/{object}` | — | A signed committed member may fetch the authenticated manifest (`object=manifest`) or one zero-based manifest object from a published local transcode. Each object is authorized as an idempotent signed read (five-second proof, the read budget), because one copy asks for hundreds in a row. Full digest checks, bounded response permits and cache reader pins apply; this never starts an encoder. |
| GET | `/internal/media/scrub-previews/{file_id}` | — | This node's scrub preview manifest for a file, plus `idle_ms` since its last sheet was written; 404 when it holds none. Signed cluster read request; it never asks a third node |
| POST | `/internal/media/scrub-previews/{file_id}/make` | empty | Asks this node to make a file's scrub previews because another node's viewer opened it. 202 when it is free, can open the file and puts it first; 409 when not. Signed cluster request |
| GET | `/internal/media/scrub-previews/{file_id}/{generation}/{sheet}` | — | One of this node's sheets as JPEG. Signed cluster read request; at most four at a time per peer and eight in all, else 429 |
| GET | `/internal/media/fragment-index/{cache_key}` | — | Streams the verified local fragment index |
| GET | `/internal/media/copy-index-v3/{source_key}/{blob_sha256}` | — | Streams the variant a readable v3 copy-index head points at, when this node holds it, verified against its variant row by size and SHA-256. Signed cluster read request, the fragment-index read permits (four per node, two per peer) and the 32 MiB blob bound apply. A quarantined, superseded or unknown variant is a plain 404; only a 404 whose body is `copy-index-v3-variant-absent` says this node lacks the bytes, and only that lets the caller retire this node as a holder. The source video is never opened. |
| GET | `/internal/media/soundtrack-packets/{demand}` | — | The finished soundtrack packet proof this node holds for one demand key: 64 hex characters of witness, then the proof. Verified against its receipt before it is sent. Signed cluster read request; four responses per node at a time, else 429, and a 32 MiB bound. 404 when this node holds none. The source is never opened and no work starts. |
| GET | `/internal/media/subtitle-source/{file_id}/{ordinal}/{format}` | — | Streams a verified local subtitle-source representation (`sup`, `webvtt`, or `matroska`) named by this node's manifest. Requires a signed cluster read request and the subtitle-cluster-sources switch; returns 404 for a missing or corrupt object so the caller can try another published holder. The source video is never opened. |
| POST | `/internal/media/subtitle-range` | Range identity (file ID, stamp, ordinal, anchor, span and sampled source attestation) | Produces one indexed Matroska text playback window. Exact signed request and response; 4 KiB request body, 8 MiB VTT bound, two workers per node and one per requesting peer, 25 s worker deadline. Source is resolved from the catalog and checked before and after extraction. Partial ranges never become whole-track publications. |
| POST | `/_internal/v1/live-tv/snapshot` | 16 KiB | Tuner readiness and lineup for the current generation |
| POST | `/_internal/v1/live-tv/guide` | 16 KiB | The owner's cached programme guide, relayed verbatim. Deliberately not gated on the Live TV protocol capability: an owner that predates the guide answers 404 and the ingress renders "no guide yet" rather than taking Live TV down across a mixed fleet |
| POST | `/_internal/v1/live-tv/start`, `/_internal/v2/live-tv/start`, `/_internal/v2/live-tv/start-split`, `/_internal/v1/live-tv/activate` | 16 KiB | Starts and activates a tuner session on the owner. The signed v2 split route affirms ingress support for split child URLs. |
| POST | `/_internal/v1/live-tv/resource` | 16 KiB | Fetches a playlist, segment or status for an owned capability |
| POST | `/_internal/v1/live-tv/stop` | 16 KiB | Releases a capability. (The single-owner model's generation drain beside it was removed on 2026-10-04: since #537 nothing sent it.) |
| POST | `/_internal/v1/live-tv/retire`, `/_internal/v1/live-tv/resume`, `/_internal/v1/live-tv/start-state` | 1 KiB | Retires a viewer's public start id on the owner, hands back the session it still owns, or reports what became of it. Three paths rather than one with a mode flag: `resume` selects a session, cancels the others and fences an id it has never seen, and a status read may do none of that. New paths rather than new fields on the signed start bodies: an owner that predates them answers 404, which an ingress renders as a typed answer that proves nothing about the tuner |
| POST | `/internal/cluster/media/sessions/start`, `/internal/cluster/media/sessions/activate` | 96 / 128 KiB | Starts and confirms a remote media session |
| POST | `/internal/cluster/media/sessions/prepare` | 96 KiB | Validates an already-reserved successor identity, primes its durable recipe on the target owner, and returns only after the existing actor slot accepts it |
| POST | `/internal/cluster/media/adaptive-attempts/status` | 256 KiB | Authenticated peer read of the exact durable adaptive attempt and its separately reported local owner state; this status is not native cleanup proof |
| POST | `/internal/cluster/media/adaptive-attempts/prepare` | 256 KiB | Authenticated original-worker replay; private causal v2 registration/grant retains the same charged P/M before ACK, fixes its worker cutoff from the original registration anchor, checks strict cluster clock evidence only when the grant is derived and accepted, and then closes admitted P/R entry on local clock evidence only |
| POST | `/internal/cluster/media/adaptive-attempts/adopt`, `/internal/cluster/media/adaptive-attempts/cancel` | 256 KiB | Authenticated exact-operation adoption or fencing of a registered finite worker; the Store row coordinates identity while the original local owner retains physical cleanup |
| POST | `/internal/cluster/media/sessions/abort`, `/internal/cluster/media/sessions/relay` | 96 KiB | Settles an abort; relays one owned HLS resource |
| POST | `/internal/cluster/media/sessions/control` | 20 KiB | Relays one playback-control exchange |
| POST | `/internal/media-sessions/sharing-ingress-close` | 2 KiB | Exact-request member authentication and current durable ownership authorize closure of one registered Source/B ingress driver. Binds principal, incarnation, owner identity/epoch, ingress boot, physical driver and registration sequence. Returns an exact member-signed receipt bound to the request nonce and path only after actual accepted-driver closure; absence, restart and timeout remain unavailable. |
| POST | `/internal/cluster/sharing/source/locate` | 16 KiB | Read-only, exact-request member-authenticated observation of an authorized file on this worker. Returns at most 8 KiB of signed file identity and actual registry boot under the inherited placement deadline (at most 9 s). The `x-plurx-source-locate: filesystem-v1` opt-in adds `filesystem` for a present file (`local` or `network`, from one `statfs` on the stated path). The observation reads no media and creates no Source claim, factory or producer. The ingress ranks a fresh owner local filesystem first, then lowest node ID; a live designation still answers only on its node. Cold-file placement precedes g0 and cannot redirect an uncertain invocation. |
| POST | `/internal/cluster/sharing/source/prepare` | 1 MiB | Exact-request member authentication binds a fresh Source invocation to its eligible worker, or resolves an already pinned pending invocation. Unknown replies never authorize alternate dispatch. |
| POST | `/internal/cluster/sharing/source/control` | 1 MiB | Forwards bounded Start/status/control/End exchanges to the retained Source worker and registry boot. Cleanup-only status cannot expose a playable envelope; response bound 64 KiB. |
| POST | `/internal/cluster/sharing/source/forward` | 1 MiB | Streams an authorized retained Source resource or direct response after registering the actual outer ingress driver. Preserves Range, HEAD and end-to-end response headers. |
| POST | `/internal/cluster/sharing/source/register`, `/internal/cluster/sharing/source/ack` | 1 MiB | Registers an exact principal-bound ingress obligation or acknowledges actual driver closure through the Source owner's guarded custody write. Timeout and missing state do not supply closure proof. |
| POST | `/internal/cluster/sharing/receiver/forward` | 128 KiB | Relays one authorized Shared receiver resource or direct response to its retained physical owner, with exact accepted-ingress custody and bounded streaming. SQL routing metadata cannot adopt an absent actor. |
| POST | `/internal/cluster/sharing/receiver/control` | 128 KiB | Relays bounded Shared receiver status/control/End through the existing receiver dispatch. End uses retained cleanup authority without registering a new writer; response bound 64 KiB. |
| POST | `/internal/cluster/sharing/receiver/register`, `/internal/cluster/sharing/receiver/ack` | 128 KiB | Authenticates one exact receiver ingress registration or actual-closure acknowledgement against the current owner fence and custody record. |
| POST | `/internal/cluster/sharing/receiver/plex/forward` | 128 KiB | Relays one Plex playback resource (master, index or a listed segment) to the session's owner node, streamed with the receiver forwarding body limits. Exact-request member authentication; the envelope names the owner node, incarnation and epoch the edge read from the route, and carries the viewer address the edge computed. The owner refuses a hop whose incarnation or epoch is not its live session's. |
| POST | `/internal/cluster/sharing/receiver/plex/control` | 128 KiB | Relays Plex playback status, control (canonical body, 64 KiB) and DELETE to the session's owner node, which serves them as a direct request with the carried viewer address. Member-signed reply, response bound 64 KiB; the edge passes on only control answers valid for the exchange or the control error pairs. |
| POST | `/internal/cluster/media/sessions/quality-control` | 4 KiB | Relays one quality-cancellation exchange to the expected owner (§10) |
| POST | `/internal/cluster/media/sessions/retain-output` | 1 KiB | Relays `{session_id, expected_owner_node_id}` for `POST /hls/{session}/retain-output`; a different owner is 400 |
| POST | `/internal/cluster/media/sessions/quality-schedule` | 160 KiB | Relays one quality-schedule exchange `{session_id, expected_owner_node_id, deadline_unix_ms, request}` with an inherited deadline; a different owner is 400 and the public status contract (§9.6) applies |

These path prefixes are historical, not a versioning scheme. In particular,
the `/api/v1/internal/…` ones are inside the API prefix **by spelling only** —
they are registered on the root router, so no API extractor and no account
auth ever runs on them. `/_internal/v1/live-tv/snapshot` is a POST despite the
name, because it carries a request body.

A non-voting learner serves only a subset of this surface; everything else
returns `learner_route_ineligible` (§3.2).

---

## 22. Web app, PWA and health

| Method | Path | Auth | Notes |
|---|---|---|---|
| GET | `/` | none | The app shell, or the Plex container (§20). `no-cache`: the assets it names are immutable, so a cached shell would pin a deploy's old hashes |
| GET | `/assets/{*path}` | none | Any row of the split web shell — `app.css`, `core/theme.js`, vendored `hls.min.js`, and the remaining body scripts (docs/clients/WEB-SHELL-LAYOUT.md). `public, max-age=31536000, immutable`; the `?v=<hash>` the shell carries is the version and is ignored here. A path that is not a row is a `404`, not the shell |
| GET | `/assets/{cluster-panel,playback-policy,playback-control,live-tv,library-channels,reader}.js` | none | `no-cache`. Sidecars: their own routes, not in the table above |
| GET | `/assets/reader.css` | none | `no-cache` |
| GET | `/connect.svg` | none | QR code of the server origin, taken from `?origin=`. Refuses anything that is not a bare `http`/`https` origin, and carries no credential |
| GET | `/manifest.webmanifest` | none | `public, max-age=86400` |
| GET | `/icons/{file}` | none | An allow-list of exactly four PNGs; anything else 404s |
| GET | `/download/plurx-android.apk` | none | The sideloadable APK |
| GET | `/healthz` | none | Liveness |
| GET | `/readyz` | none | Readiness |
| GET | `/metrics` | none | Prometheus text exposition |

A live `/healthz` response includes `x-plurx-ffprobe-identity` (`bound` or
`missing`). For a missing binding it also includes
`x-plurx-ffprobe-identity-reason`. The response still uses liveness status and
the `ok` body.

Every asset is embedded in the binary — the single-binary, works-offline
promise, no CDN.

The APK route is unauthenticated on purpose: it is the client binary, not user
data, and a TV's downloader or browser cannot attach a bearer token. It
resolves an environment override first, then the data directory; when neither
holds a file the response is 404 `no Android app published` and the web UI
keeps its download link hidden.

**The fallback matters when reading a 404.** Any unmatched path under `/api`
returns `404 {"error":"not found"}`; every *other* unmatched path returns the
app shell HTML with **200**, because the SPA uses hash routing. So a mistyped
Plex path answers with HTML and a success status.

### 22.1 The three operational endpoints

All three sit outside `/api/v1`, and `/healthz` and `/metrics` are the only
two paths that survive a fenced node.

`GET /healthz` returns `ok\n` and **never touches storage**, so it stays 200
on a node whose store is unreachable. That is the point: it is liveness, not
readiness. The one exception is the startup window before the application
router exists (§3.2), when it answers `503 server_starting`.

`GET /readyz` returns `ready\n`, or 503 with a one-word reason —
`maintenance`, `quorum unavailable`, `store unavailable`, `readiness unknown`,
or `starting` while the startup window of §3.2 lasts.
Maintenance is checked first. On a quorum-managed node the fresh quorum
watermark *is* the recent store proof and **no store ping is issued**: turning
readiness into another multi-second store request is exactly wrong at the
moment an isolated node needs to self-fence promptly. Only a single-node
SQLite deployment, which has no quorum proof, falls through to a ping.

`GET /metrics` is unauthenticated and safe to be so **by construction**: the
handler's state is a projection carrying only process-local counters and
background samples, with no store field at all, so it cannot reach library
data even if a future edit tried. The exposition is counts only —
`plurx_build_info`, `plurx_uptime_seconds`,
`plurx_transcode_sessions_active`, `plurx_scan_total{trigger}`,
`plurx_analysis_markers{kind,provenance,confidence}`, and blocks from the
store, membership, Raft, offline, Live TV, playback-control and blocked-GET
subsystems.

---

## 23. What has no spec, what is not implemented, and what older docs say

**There is no OpenAPI document, and nothing generates one.** Two documents
said otherwise until this file was written, and both were corrected in the
same commit: [ARCHITECTURE.md](ARCHITECTURE.md) §5 claimed the native API was
"OpenAPI-specified from day one", and [CLIENTS.md](CLIENTS.md) §1 claimed the
clients share "the server's OpenAPI-generated types". They do not; the shared
artifact is `tests/contracts/native-api.json`, a wire fixture compiled into
both native clients, and this document.

**The Plex façade does not negotiate JSON.** ARCHITECTURE.md §5 said "XML
`MediaContainer` by default, JSON on `Accept: application/json`". Every façade
handler returns XML unconditionally; `Accept` is read in exactly one place,
the root dispatch in §20.

**Four Plex endpoints ARCHITECTURE.md §5 names are not routed at all**:
`/video/:/transcode/universal/decision`,
`/video/:/transcode/universal/start.m3u8`, `/:/progress`, and `/playlists`.
`/library/recentlyAdded` and `/hubs` are advertised by the containers that
`/library` and `/` return and have no route either. Per §22, all of them
answer with the app shell and a 200 rather than a 404, which is worth knowing
before you conclude a client is misbehaving.

**Two more places where an older document disagrees with the code**, both
resolved in favour of the code here:

- `PLAYBACK.md` states that a transcode is "sdr, always". There is an HDR10
  transcode rung now: a client that proves HEVC Main10 PQ presentation can
  request it, and the server still refuses it for a source, rung or build that
  did not prove the chain (§7).
- `PLAYBACK.md` describes `GET /files/{id}/hls/start` as live wiring. It is a
  deprecated bridge (§9.1).

**Typed error codes are not centrally enumerated.** There is no enum; each
call site passes a literal. The codes documented in this file are the ones
their owning sections emit, plus the five middleware codes in §3.2, which are
reachable everywhere. A mechanical sweep of the crate finds roughly 75
distinct literals and also finds false positives, so it is not a substitute.

**This document is not generated, so it can rot.** Three things keep it
honest, in descending order of reliability: `tests/contracts/native-api.json`
gates the response shapes the native clients depend on;
`tests/operations/test_docs_index.py` fails the build if this file stops being
listed in [README.md](README.md) or if any link here stops resolving; and the
repository's rule that a change to behavior changes the docs in the same
commit. Nothing yet asserts that every route in the router appears in a table
here — that is the obvious next test, and until it exists, treat
`crates/plurxd-http/src/http/mod.rs` as the authority and this file as its
description.


---

## 24. Sharing administration — local owners manage private peer authority

The following ordinary-listener routes require `AdminUser`: a local owner's
bearer session, never a scoped integration key or a sharing credential. The
request bodies are closed JSON, at most 16 KiB. UUID path values must use
canonical lower-case, hyphenated spelling. Every sharing management response,
including errors, carries `Cache-Control: no-store`.

| Method | Absolute path | Operation |
|---|---|---|
| GET / PUT | `/api/v1/sharing/settings` | Read or save the sharing enabled choice. Saving either choice succeeds independently of readiness. |
| GET | `/api/v1/sharing/status` | Read this serving node's timestamped listener, certificate, egress and import observations. Unobserved host Serve and node-key state are `unknown`. |
| GET / PUT | `/api/v1/sharing/endpoints` | Read or replace approved source endpoints with `expected_revision` CAS. |
| PUT | `/api/v1/sharing/route` | Admin. Choose the Tailscale that carries this server's sharing: `{"route":"own_node"}` or `{"route":"host"}`. The host keeps carrying sharing until Cinema's own device is ready. `409 sharing_route_container` in a container, `409 sharing_own_node_unavailable` for an installation without the programs, `409 sharing_route_host_unavailable` for `host` on a computer with no Tailscale installed. |
| POST | `/api/v1/sharing/route/retire` | Admin. After a switch, end the host's old address: unpublish it, remove Cinema's Serve rule and end its device shares. `404 sharing_route_nothing_to_retire`; `409 sharing_route_not_ready`, `sharing_route_last_address` or `sharing_route_host_unavailable`, each leaving the old address to a later try. |
| POST | `/api/v1/sharing/exports/{id}/device-links` | Admin. Single-use Tailscale links (`shares`) for this Cinema's current devices that the recipient of an existing share has not accepted, and the names they have (`accepted`). An unaccepted earlier link is replaced. The share itself does not change. |
| DELETE | `/api/v1/sharing/own-node` | Admin. `404 sharing_own_node_absent` where Cinema has no device of its own; `409 sharing_own_node_enabled` while sharing uses it. Deletes Cinema's own Tailscale device with the saved API key where it can and wipes its sign-in state; returns `device_removed` (`false` when no key could delete it). |
| GET / PUT | `/api/v1/sharing/network-authorization` | Inspect the Tailscale account link and its cleanup facts, or seal a verified user-owned Tailscale API key; never returns the key. In a cluster every member gives the same answer (`scope: "cluster"`), asked of the server that keeps the key (`holder_node_id`, `holder_reachable`, `holder_in_cluster`); `last_error` is why the last pass over ended shares did not finish, with the `last_error_status` and `last_error_message` Tailscale gave; `stranded` lists records Cinema cannot finish, each with a `reason`. GET also returns the key's `tailnet` and, every 30 s, whether each recent device share was `accepted` and `accepted_by` which login (`shares`, `observed_at_ms`, `observation_error`). |
| DELETE | `/api/v1/sharing/network-authorization/stranded/{invitation}` | Admin. Discard Cinema's record of a share it cannot finish (`reason` `other_account`, `unknown_outcome` or `unreadable`); nothing is changed at Tailscale. `404 sharing_not_found`; `409 sharing_network_not_stranded` when Cinema can act on the record again; `503 sharing_network_holder_unreachable` when the server that keeps the key does not answer. |
| GET | `/api/v1/sharing/nodes` | Admin. One row per cluster member, this server first: `node_id`, `name` (its hostname in the cluster roster, the server name only without one), `is_self`, `reachable`, `holds_key`, `setup_state`, `tailscale_online` and its own Tailscale device (`tailscale`), each asked over the signed internal route. A standalone server returns its own row. |
| POST | `/api/v1/sharing/connection` | Inspect a combined invitation, return bounded Tailscale consent links, or probe pinned reachability with `probe: true`. With `accept: true`, sent only when an administrator chooses to import the invitation, also accept its Tailscale device shares with the saved API key. |
| POST | `/api/v1/sharing/invitations` | Issue one expiring Cinema invitation including single-use Tailscale device shares for selected local movie/show libraries. `include_network: false` explicitly issues the legacy format for an existing private connection. The reply has `id`, `invitation`, `expires_at_ms` and, when it restores the same invitation exactly, `invitation_qr`: the packed text to draw as the QR code. |
| GET | `/api/v1/sharing/invitations` | List this Source's open, unexpired invitations that nobody has used yet: `id`, `library_ids`, `created_at_ms`, `expires_at_ms`. Never returns the secret. |
| DELETE | `/api/v1/sharing/invitations/{id}` | Cancel the invitation. |
| GET | `/api/v1/sharing/exports` | List pending and active source grants. Ended grants are never rows; the first page also returns `ended`: grants the recipient ended, kept as notices until dismissed with DELETE. |
| POST | `/api/v1/sharing/exports/{id}/approve` | Approve the compared pairing code using the expected grant generation. |
| PUT | `/api/v1/sharing/exports/{id}/libraries` | Replace the selected library scope using the expected generation. |
| PUT | `/api/v1/sharing/exports/{id}/name` | Rename this Source's local label for a pending or active recipient using the expected current name; advances `mutation_generation`. |
| DELETE | `/api/v1/sharing/exports/{id}` | Delete the share (revoke the grant) or dismiss a recipient-ended notice. The hidden record keeps the old credential refused. |
| GET / POST | `/api/v1/sharing/imports` | List claiming, pending and active imports plus `ended` notices for shares the Source ended, or begin a pinned, identity-checked invitation claim. Once the Source approves it, the administrator who sent the request becomes a viewer of every shared library, unless viewers were chosen meanwhile. A new invitation from a Source whose share was deleted or ended pairs into that hidden import. |
| PUT | `/api/v1/sharing/imports/{id}/name` | Rename the recipient's local share label using the expected current name. |
| POST | `/api/v1/sharing/imports/{id}/re-pair` | Explicitly pair a replacement invitation into the selected import. |
| POST | `/api/v1/sharing/imports/{id}/rotate` | Persist a replacement credential before the recoverable upstream rotation. |
| GET / PUT | `/api/v1/sharing/imports/{id}/assignments` | Read the complete assignment snapshot or replace individually assigned local viewers using assignment-generation CAS. |
| GET | `/api/v1/sharing/imports/{import}/libraries` | Read fresh Source library scope using the current administrator login and import authority, independently of viewer assignments. |
| PUT | `/api/v1/sharing/imports/{id}/endpoints` | Update recipient-side numeric hints, retaining approved pins unless an owner explicitly confirms replacements. |
| GET | `/api/v1/sharing/imports/{id}/connection` | Diagnose this serving node's pinned connection to the import's approved source endpoints; read-only, sends no credential. |
| DELETE | `/api/v1/sharing/imports/{id}` | Delete the import (or dismiss its ended notice): hidden from every list, viewer assignments cleared, lifecycle advanced. The Source is told through `POST /sharing/v1/grant/end`, retried until delivered. |
| ANY | `/sharing` | Refuse peer traffic on the ordinary listener with `404 sharing_not_found`. |
| ANY | `/sharing/{*path}` | Refuse every peer path on the ordinary listener with the same typed 404. |

`POST /api/v1/sharing/imports` accepts an optional `name`. Omit it, pass
`null`, or leave it blank to use the verified Source Cinema's name. A supplied
name is trimmed and limited to 128 UTF-8 bytes without control characters.
This label belongs to the importing household and appears in its shared
library directory, history and management screens.

`PUT /api/v1/sharing/imports/{id}/name` is administrator-only and accepts
`{"expected_name":"Alex’s Cinema","name":"Alex’s Weekend Cinema"}`.
The new name must be nonempty after trimming and meet the same byte and
character limits. `expected_name` must exactly match the stored label;
a stale value returns `409 sharing_generation_conflict`, a missing import
returns `404 sharing_not_found`, and success returns `{"updated":true}`.
Renaming changes only the local label and update timestamp: Source identity,
credentials, assignments and authority generations are unchanged. Re-pairing
preserves the local name.

`POST /api/v1/sharing/connection` returns `name`, bounded `network` consent
links, `connected`, and `connection_error`. With `probe: true`, a failed
pinned connection returns one fixed code: `sharing_peer_unavailable`,
`sharing_identity_mismatch`, `sharing_protocol_unsupported`,
`sharing_peer_auth_failed`, or `sharing_invalid_peer_response`. Consent
links remain available when verification fails. An unchecked or successful
probe returns a null error; unchecked `connected: false` is not evidence
of a failed connection. This route never persists an import. Probe and
import failures log their phase, fixed code and local correlation UUIDs,
without invitation secrets, consent URLs or peer credentials.

With `accept: true` the route probes first. If the source does not answer,
the node that keeps the saved API key accepts the invitation's Tailscale
device shares, and `acceptance` lists one `ts_fqdn` and `outcome` per share;
otherwise `acceptance` is null. The key is used only when Tailscale reports
that its user also owns the device this server connects with. `accepted` and
`already_shared` need no further consent: probe again until the source
answers. `unexpected_device` means Tailscale accepted the link for another
device than the invitation named; its link is used too. After
`outcome_unknown` the link may be used. For any other outcome the share's
`network` link is the way to accept it by hand: `no_key`, `key_refused`, `different_account`,
`account_unconfirmed`, `not_connected`, `refused` (expired, used or meant for
another user), `holder_unreachable`, `holder_outdated`, `rate_limited` or
`unavailable`. Without `accept`, nothing
is ever accepted. A release that predates the field answers
`400 sharing_invalid_request`.

A probe also returns `diagnosis`, and `GET /api/v1/sharing/imports/{id}/connection`
returns the same object for a saved import: `connected`, a fixed `outcome`
(`connected`, `not_shared`, `no_answer`, `peer_offline`, `blocked`, `refused`,
`certificate_mismatch`, `tls_failed`, `no_private_source`, `identity_mismatch`,
`auth_failed`, `protocol_unsupported`, `invalid_response` or `unavailable`),
an operator `summary` and `next_step`, `checked_at_ms`, `elapsed_ms`, the
`source` machine name, `this_server` (this host's Tailscale login, tailnet,
machine name and IPv4 when observable) and one `attempts` row per approved
numeric address with its dial stage (`connected`, `timed_out`, `refused`,
`unreachable`, `connect_failed`, `certificate_mismatch`, `tls_failed`,
`no_private_source`, `invalid_target`), elapsed time and, on native hosts,
whether the address is in this host's Tailscale netmap (`visible`,
`peer_online`). `not_shared` means a native receiver's own netmap lacks the
source: the device share has not been accepted with this host's account.
The ordinary pinned connection decides `connected`; the diagnosis never
relaxes a pin. An import whose identity-checked connection fails returns its
diagnosis in the typed error body.

`GET /api/v1/sharing/endpoints` returns `{ "manifest": null }` before
initial address setup; a configured manifest contains `revision` and
`endpoints`. Invitation creation refuses an absent manifest with
`409 sharing_endpoints_unavailable`. The web invitation editor reads it
before Create and offers the existing address editor, retaining the selected
libraries for return. Address updates remain explicit `expected_revision`
CAS writes with pin confirmation; no invitation POST is replayed.

`GET /api/v1/sharing/status` also returns node-local `host_setup` with
`state`, `message` and `checked_at_ms`. When a step failed, `detail` names
it, quoting the host tool's own words with links removed. `tailscale` carries
the host's `login_name`, `tailnet`, `dns_name` and `ipv4` when the host's CLI
could be observed (native hosts, or Cinema's own device in Docker). Optional `tailscale_online` reports the
observed Tailscale control-plane connection (`true` or `false`); absent
means unknown. It is independent of forwarding
readiness and does not prove reachability from another Cinema. States distinguish `pending`,
`disabled`, `ready`, `tailscale_missing`, `sign_in_required`,
`permission_required`, `port_conflict`, `node_sign_in_required`,
`tailnet_locked`, `native_setup_required` and `unavailable`.
`native_setup_required` describes a native installation needing its installed
service or manual private forwarding. `route` is `host`, `own_node` or `unresolved` (the saved
choice could not be read, and nothing is dialled), `container: true` marks a
container, which has no choice, `own_node_available: true` an installation that
carries Cinema's own Tailscale, `own_node_kept: true` a server that went back to
the host's Tailscale and still holds its own device's sign-in, `switching: true` a switch whose new device is
not ready yet, and `retiring` the host's old address while it is still
published. `own_node: true` marks
Cinema's own Tailscale device ([own node](features/SHARING-OWN-NODE.md)):
`node_sign_in_required` carries an optional `sign_in_url` (only
`https://login.tailscale.com/` links) when no API key is saved,
`tailnet_locked` means a trusted device must sign it, `key_expiry` is the
device key's expiry while it is still set, and `legacy_host_component: true`
reports an earlier release's host helper that `scripts/uninstall-sharing-host`
removes.
`ready` confirms local host
configuration; peer access and two-home reachability still need pairing.
Managed host reconciliation may CAS-update this node's observed address and
certificate in the endpoint manifest. Other hosts and custom ports are
preserved. The list has no fixed length; `PUT /api/v1/sharing/endpoints` answers
`409 sharing_cluster_outdated` for more than four while a server in the cluster
runs a release that reads only four. This never creates or approves an invitation.
Configuration does not prove reachability. See
[Cinema address setup](OPERATIONS.md#sharing-cinema-addresses--set-up-before-creating-invitations)
for the private Serve port and trusted pin source.

The separate listener mounts only the peer router in
[sharing.rs](../crates/plurxd-http/src/http/sharing.rs). It accepts the dedicated
`CinemaShare` credential after pinned TLS, never household account tokens or
cluster credentials. It serves no local login, web, metrics or cluster routes.
Read the [sharing build contract](features/SHARED-LIBRARIES-IMPLEMENTATION.md)
for the identity-before-secret claim flow, approval, endpoint manifests and
rotation receipts. Viewer metadata and decision routes are listed below; live
shared playback remains unfinished.

Capacity refusals are `429 sharing_capacity`; conflicting generations are
`409 sharing_generation_conflict`; expired authority is `410 sharing_expired`.
A missing or unusable Store returns `503 sharing_authority_unavailable`.
Readiness remains advisory and does not erase or override the saved switch.

### Shared viewer metadata and decisions

These ordinary-listener routes use the current recipient account login and
its assigned import/library scope. Item and library IDs remain canonical
Source decimal strings; they are never local catalogue IDs. A full item
reference contains the import, Source server, catalogue epoch, library and
item. File references add the Source file, revision and import lifecycle.

Item details include optional `item.presentation`: `runtime_ms`, `air_date`,
canonical string `tmdb_id`, `imdb_id`, and up to four cached review-site
`ratings` (`source`, `value`, `scale`, optional `votes`). The Source reads
these fields from the authorized item snapshot and its existing ratings
cache; browsing does not call a rating provider. B requests the extension
with `?presentation=1` on the Source detail read. Older Sources may omit it,
and requests from older receivers retain the original response shape. This
extension applies to item details; catalogue pages keep their bounded summary
records. The web detail page also renders the already-delivered year, genres,
video, audio and subtitle facts.

An episode's `item` in the Continue Watching and item detail replies carries
`show_title`, its series' title, under the name Local episodes use. This
server reads it from the Source as two more metadata batches (the seasons,
then their shows) on the connection the reply came from, so any deployed
Source supports it. The field is absent on other kinds, and on an episode
whose season or show is missing, not shared or in another library, whose
lookups failed or together took over 1.5 seconds, or which came after the
reply's 200-item authority check was full. Absence never changes
`availability`. Catalogue pages, children and `items:batch` do not carry it.

Shared Auto decisions use a supported encoded plan when an HEVC remux has no
usable HLS index: Shared playback cannot use Local's continuous progressive
remux fallback. The Source selects the plan before initial preparation, with
the same client capabilities and track choices. Explicit Original requests
retain their copy semantics; H.264 remux can still build its index on demand.

| Method | Absolute path | Operation |
|---|---|---|
| GET | `/api/v1/shared/libraries` | List this viewer's assigned import/library identities and Source names, from this server's own active imports and assignments. No Cinema Source is contacted, so one that is away hides nothing. `availability` is `unverified`: whether a Source is reachable is learned from its own `/shared/imports/{import}/libraries`, which answers 503 while it is away. For a Plex server shared with the administrator who imported it, `availability` is `account_link_required` when the viewer has no linked Plex account the server is shared with (reads answer `409 sharing_plex_viewer_link_required`), and otherwise the list is the assignment intersected with the sections the viewer's own Plex account sees; a server that does not answer within three seconds lists as assigned. Clients treat an unknown `availability` as `unverified`. |
| GET | `/api/v1/shared/imports/{import}/libraries` | Read current Source libraries visible through this viewer's assignments. |
| GET | `/api/v1/shared/imports/{import}/libraries/{library}/items` | Read a bounded catalogue page with its Source cursor. Optional `sort` (`title`, `added`, `year`, `resolution`) and `show` (`all`, `unwatched`, `inprogress`, `watched`). Rows carry `resolution` and this viewer's `watch`; the first page also returns `sorts` (the orders this Source offers) and, unfiltered, `total`. `watched` and `inprogress` come from this server's own history (at most 200, newest first). |
| GET | `/api/v1/shared/imports/{import}/items/{item}/children` | Read a bounded page of children after authorizing the current parent item. |
| GET | `/api/v1/shared/imports/{import}/items/{item}` | Read current item/file facts, full references, signed file aliases when available and recipient watch state. `delivery_status` is `available` exactly when B issued a signed file alias for a file: launch capability, never producer readiness. |
| POST | `/api/v1/shared/imports/{import}/items:batch` | Read a validated metadata batch from a body of at most 16 KiB. Missing items retain their own result identities. |
| GET | `/api/v1/shared/continue-watching` | List per-Source watch-group summaries for this viewer. |
| GET | `/api/v1/shared/imports/{import}/continue-watching` | Hydrate this Source's current watch items; an unavailable Source is reported without stale title fallback. |
| POST | `/api/v1/shared/imports/{import}/items/{item}/progress` | Ordered Shared progress `{session_id, sequence, position_ms, duration_ms, watched}` for the viewer's exact published Shared session; `409 sharing_progress_conflict` carries `current_sequence`, and `503 sharing_progress_session_binding_unavailable` answers when no live session binds the beat. |
| POST | `/api/v1/shared/imports/{import}/items/{item}/watched` | B-private manual watched state `{watched: bool}` for a Shared movie or episode, after one fresh pinned Source membership read under current assignment. The Store write takes the next history sequence, so an earlier beat cannot restore the old position; Source history and Local watch state are untouched. Other item kinds answer `409 sharing_watch_unsupported`. |
| GET | `/api/v1/shared/imports/{import}/art/{resource}` | Signed recipient art alias under current viewer/import/Source scope. Verified snapshots reuse bytes; each delivery checks live scope. Variant or scope-capacity waits answer 429 with `Retry-After`; failed proofs remain 503.
| POST | `/api/v1/shared/imports/{import}/files/{locator}/decision` | Negotiate the complete existing decision DTO from runtime v2 capabilities, a signed file locator and current account/import/Source authority. The request body is bounded to 128 KiB. |
| POST | `/api/v1/shared/imports/{import}/files/{locator}/hls/sessions` | Shared HLS Start from a `CreateSession` body (at most 128 KiB, initial play/resume). The Start envelope uses B's session, playlist/control URLs and Shared status/control grammar.
| POST | `/api/v1/shared/imports/{import}/files/{locator}/playback` | The same Shared Start, at the typed playback alias. With `"presentation":"direct"` in the `CreateSession` body the Source recomputes the decision with the real caps and admits only direct play; the answer is `{presentation:"direct", session_id, url, length, mime}` where `url` is `{file_base}/direct?session=<B session>`. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/subs/{subtitle}` | One text subtitle track as WebVTT (`{n}` or `{n}.vtt`), read fresh from the pinned Source (at most 2 MiB, `text/vtt`, never cached on B). Caller: the signed-in viewer (header or `?token=`), or `?session=` naming a live Shared session that plays exactly this file revision; an account sent alongside a session must be that session's viewer. A bitmap track answers `422 sharing_asset_unsupported`. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/subs/{index}/overlay.json` | The track's `pgs-v1` manifest with its generation, cue geometry, source-time intervals and relative object names preserved, the file ID replaced by the canonical Source string plus the full reference (Source body at most 1 MiB). `202 {"state":"preparing","retry_after_ms":1000}` while the Source prepares it. Same callers as the subtitle route. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/subs/{index}/overlay/{generation}/objects/{object}` | One immutable overlay PNG (at most 1 MiB). A generation of another track or revision is `404 sharing_asset_not_found`. Same callers as the subtitle route. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/dv/active-area.json` | The Source's `dv-active-area-v1` timeline (Source body at most 1 MiB), read as exactly the document the Local route serves and re-serialized, with its generation as the `ETag`; this viewer's matching `If-None-Match` answers `304`. As with every shared asset it is `Cache-Control: no-store` and never cached on B, where the Local route says `private, no-cache`. `202 {"state":"preparing"}` while the Source's levels job reads the title, and the Source's typed `404` (`no_active_area`, `unreadable`, `too_variable`, `refused`) with the same code. Same callers as the subtitle route. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/chapters/{index}/thumb` | One chapter thumbnail JPEG (at most 1 MiB) made or read by the Source under its own chapter-thumbnail switch. Same callers as the subtitle route. |
| GET | `/api/v1/shared/imports/{import}/files/{locator}/scrub-previews`, `/api/v1/shared/imports/{import}/files/{locator}/scrub-previews/{generation}/{sheet}` | The Source's scrub preview manifest and sheets (§6), under the Source's own switch. A Source too old to know them makes both fail, and clients show the time alone. Same callers as the subtitle route. |
| any | `/api/v1/shared/imports/{import}/files/{locator}/stream.mp4` | Always `422 sharing_resource_unsupported`, for every method and before any import, account or Local lookup: progressive remux is not offered for shared files (Copy HLS covers it). |
| GET/HEAD | `/api/v1/shared/imports/{import}/files/{locator}/direct` | Shared direct-play bytes. Requires exactly one `session=<B session>` query naming a live direct session bound to this file alias, login and delivery grant; account headers are optional and, when present, must name the session's viewer. Range, If-Range, 206 and 416 behave exactly as `/api/v1/files/{id}/direct`. Never admits a session; an unknown session is 404, a missing one 400. |

Recipient metadata and decision bodies revalidate captured scope; Source
content retains its Source-scope checks. File aliases are not login/session
authority: decisions validate the current import and exact revision before
dialling the pinned Source. Missing keys, revoked scope and unavailable
Sources refuse delivery. Shared Start dispatches through B's receiver owner.

A Start for a Plex import plays through Plex's transcoder instead
([PLEX-SOURCE-CONNECTOR-API.md](features/PLEX-SOURCE-CONNECTOR-API.md#playback)):
the same envelope and session routes, HLS only. Its refusals are `409
sharing_plex_viewer_link_required` (a shared server and a viewer with no
linked Plex account it is shared with; that import's catalogue reads answer it
too), `409 sharing_plex_viewer_address_unverified` (the viewer's
address cannot be established), `422 sharing_plex_remote_not_allowed` (the
server refuses playback away from its home network), `422
sharing_plex_subtitle_unsupported` (a native subtitle track; Plex subtitles are
burned), the playing-account refusals `409 sharing_plex_viewer_relink_required`
(plex.tv refused the viewer's own link), `409 sharing_plex_viewer_not_permitted`
(the viewer's own Plex account cannot play the title), `409
sharing_plex_viewer_token_rejected` (the server rejected the viewer's freshly
fetched token), `409 sharing_plex_token_rejected` (the server rejected the
import's token, or the importing account unlinked; an administrator refreshes
the import) and `503
sharing_plex_account_unavailable` (plex.tv unreachable), `422 sharing_start_unsupported`, `409 sharing_start_conflict`, `429
sharing_start_capacity` and `503 sharing_start_unavailable`. A refusal before
Plex is asked (no active import, or the Plex switch off) is `503
sharing_start_receiver_refused` with `step` and `reason`. A dead import token answers the decision as well as the Start with `409
sharing_plex_token_rejected`; its `message` tells an administrator what to do
and anyone else whom to ask. Its `/decision`
is answered from the Plex catalogue without a transcoder call: always
`method: "transcode"` with `play_url` equal to `delivery.sessions_url`, SDR
MPEG-TS, AAC audio of at most two channels, every subtitle burned; the viewer refusals above
are answered there too. A fresh Start from the same `playback_id` replaces
that player's live Plex session, and a session idle for 300 s ends.

**Source failure reasons.** When this server reads a Source's own server
directly (a Plex import), a failure that is not a typed refusal keeps its
generic code (`503 sharing_source_unavailable` on catalogue reads, `503
sharing_decision_unavailable` on `/decision`) and adds a `reason` field from a
closed, source-neutral set: `source_unreachable`, `source_credentials_rejected`
(the import's own credential), `source_access_refused`, `source_protocol`. A
viewer's own credential rejected is answered as `source_access_refused`, never
as the import's credential gone. The field is additive: Cinema peer failures
carry none, and a client that reads only `code` sees the answer it always did.
A client must treat an unknown `reason` as absent.

**Viewer-facing `message`.** On the shared decision, Start and catalogue
routes `message` is always a literal sentence this server wrote, chosen per
code, per `reason`, and (for `sharing_plex_token_rejected`) per whether the
viewer is an administrator. It never contains text from Plex or from a peer
server (error bodies, decision texts). Native apps show it as sent; the web
client keeps its own closed code table and ignores it.

Shared Start reads `x-plurx-startup-remaining-ms`. B forwards it only to peers
advertising `start_budget_v1`; one ingress clock bounds discovery and answer
waits. Typed 503 `startup_timeout` or `media_session_overloaded`, with
`Retry-After`, preserves the request for rejoin. Owned preparation keeps its
own budget. Ready results without an accepted Start writer retire at the
fixed rejoin deadline through ordinary End. Clockless peers keep prior bounds.

Shared HLS accepts embedded burns and HDR10. The Source recomputes the plan
from original caps and its file facts; extraction and fonts belong to the
admitted operation. Burns encode and sidecars are capped at 64 MiB. B checks
returned HDR against the viewer's exact PQ/HLG claim; an SDR declaration
overrides decoder HDR capability.

Shared HLS negotiates Dolby Vision preservation, Profile 7 conversion and
compatible-base encodes from the Source's scanned facts and the viewer's caps.
DV delivery also requires B's explicit relay affirmation. Native text subtitles
can accompany HDR without burning it to SDR. Older Sources may still return
422 `sharing_start_dolby_vision_unsupported`; Direct retains original bytes
when permitted. Downloaded burns remain unsupported.

An affirming B can request one optional processed successor after first frame.
Pending Source FEL title qualification answers typed 503
`sharing_source_not_prepared` with `Retry-After: 1`; this is distinct from an
owner still working at the caller deadline (`startup_timeout`). B does not
retry the optional processed Start: it retains ordinary playback and reports
the generation-bound processing skip. A typed refusal proves neither End nor
absence of earlier resources. Runtime qualification stays in
[the sharing status](features/SHARED-LIBRARIES-STATUS.md).

The four pre-session asset routes answer `Cache-Control: no-store` and hold
no B cache; each body is file-scoped and the current login, import,
assignment and Source scope are re-observed before it leaves. Refusals are
typed: `401` without an account or session, `403 sharing_asset_binding_refused`
for a session that does not play this exact file revision, `400
sharing_invalid_request` for any query key other than one `token` and one
canonical `session`, `429 sharing_asset_capacity`, and `503
sharing_asset_unavailable` when the Source, its grant or the viewer's
assignment cannot authorize the read.
## 25. Jellyfin client connection and catalog

The compatibility surface is compiled and registered at `/jellyfin` even
when disabled. `jellyfin_compatibility_enabled` in the admin settings API is
an explicit, default-off choice. Its Developer readiness is advisory. Saving
creates a fresh generation atomically with the choice; login checks that exact
generation alongside password CAS before minting a scoped native user token.
Disabling during password work, including an off/on cycle, refuses the stale
mint. Media resource cleanup belongs to the later playback adapter.

The facade also answers at the server root on Jellyfin's standard port
(`server.jellyfin_port`, default 8096, on `server.bind`'s address), because
Jellyfin clients given only a host connect there. That listener maps every
request under `/jellyfin` before routing, so the rows below apply there with
or without the prefix, and nothing else (native API, web app, Plex routes) is
reachable on it. `TranscodingUrl` and `DirectStreamUrl` are
client-base-relative (`/Videos/...`): clients join their server address,
which already carries any mount. HLS manifest children are root-absolute
under the mount the client used.

Catalog queries follow Jellyfin's contract. A missing `Limit` returns every
row and `Limit` has no ceiling: pages are assembled from store reads of 500
rows, up to 10,000 rows per response, with the true `TotalRecordCount`. Every
Jellyfin `IncludeItemTypes` and `SortBy` name is accepted. Kinds Plurx does not
catalogue (BoxSet, Video, ...) select nothing, and orders it cannot compute
(Random, CommunityRating, ...) are skipped, falling back to SortName.
`SeriesId`/`SeasonId` scope a recursive read. `IncludeItemTypes=CollectionFolder`
alone lists the user's libraries. A name Jellyfin does not define is still a
400. A refused facade request (400, 403, 404 other than artwork, 405) is logged
once a second as `Jellyfin client request refused`, with its path and query,
and with credential values redacted.

| Method | Path | Authority and response |
|---|---|---|
| GET | `/jellyfin/` | JSON 404 |
| GET | `/jellyfin/System/Info/Public` | Enabled switch; native server identity/name and setup status; `Version`/`ProductName` are the tested protocol baseline (Jellyfin Server 10.11.11, J0), never the Plurx build |
| GET | `/jellyfin/System/Info` | Compatibility token; the public identity plus fixed state flags; `PackageName` is `plurx <build>`; no paths, encoder or update details |
| GET | `/jellyfin/Users/Public` | Enabled switch, no login; always `[]` (no native policy lists users to anyone signed out) |
| POST | `/jellyfin/Sessions/Capabilities` | Compatibility token; query report validated and accepted (204), not stored: the facade advertises no remote control |
| POST | `/jellyfin/Sessions/Capabilities/Full` | Same, JSON object body up to 16 KiB |
| GET | `/jellyfin/Search/Hints` | Compatibility token; required `searchTerm`; the catalog's literal title search as `SearchHints`; item types Plurx does not hold match nothing |
| GET | `/jellyfin/Items/{item_id}/Download` | Compatibility token and live item; `403 download_not_offered` (every returned policy has `EnableContentDownloading: false`) |
| POST | `/jellyfin/Users/AuthenticateByName` | Shared native password verification/throttle; `Username` and `Pw`; supported client metadata and device ID; exact enabled generation |
| GET | `/jellyfin/Users/Me` | Compatibility token; authenticated user projection |
| GET | `/jellyfin/Users/{user_id}` | Compatibility token; exact own permanent user ID |
| GET | `/jellyfin/Users/{user_id}/Views` | Own user ID; mapped movie and TV libraries |
| GET | `/jellyfin/UserViews/GroupingOptions` | Supported logical library IDs and names |
| GET | `/jellyfin/Library/VirtualFolders` | Logical library folders, without native scan roots |
| GET | `/jellyfin/DisplayPreferences/{id}` | Initial client presentation; no native persisted per-client preferences |
| GET | `/jellyfin/Items/{item_id}/Intros` | Authenticated live media item; empty native pre-roll collection |
| GET | `/jellyfin/MediaSegments/{item_id}` | Authenticated native skip markers; bounded segment-type filter, source-relative ticks |
| GET | `/jellyfin/Videos/{item_id}/{source_id}/Subtitles/{index}/{start_ticks}/{filename}` | The form `DeliveryUrl` names and both pinned clients request. Compatibility token in a header or `ApiKey`; exact source membership and global subtitle index; `Stream.vtt`/`Stream.webvtt` (native extracted VTT) or `Stream.srt`/`Stream.subrip` (bounded SRT representation); `start_ticks`, `EndPositionTicks` and `CopyTimestamps` apply Jellyfin's cue window; extraction and bitmap failures propagate |
| GET | `/jellyfin/Videos/{item_id}/{source_id}/Subtitles/{index}/{filename}` | Same, with the start as an optional `StartPositionTicks` query value |
| GET | `/jellyfin/Items/{item_id}/LocalTrailers` | Live item; empty array because native Movies/TV has no classified trailer records |
| GET | `/jellyfin/Items/{item_id}/SpecialFeatures` | Live item; empty array because native Movies/TV has no classified extra records |
| GET | `/jellyfin/UserViews` | Compatibility token; same library views |
| GET | `/jellyfin/Items/Latest` | Compatibility token; latest playable items in date order, array response |
| GET | `/jellyfin/Items/Resume` | Compatibility token; native resumable progress, paged envelope |
| GET | `/jellyfin/UserItems/Resume` | Same resume projection |
| GET | `/jellyfin/Users/{user_id}/Items/Latest` | Own user ID; latest array |
| GET | `/jellyfin/Users/{user_id}/Items/Resume` | Own user ID; resume envelope |
| GET | `/jellyfin/Shows/Upcoming` | Native episode air dates at/after the bound current UTC date |
| GET | `/jellyfin/Items/{item_id}/Similar` | Live source item; same supported item kind sharing native provider genres |
| GET | `/jellyfin/Shows/NextUp` | Native next-episode predicate; series filtering before paging |
| GET | `/jellyfin/Items` | Compatibility token; bounded catalog page |
| GET | `/jellyfin/Users/{user_id}/Items` | Own user ID; bounded catalog page |
| GET | `/jellyfin/Items/{item_id}/Images/{kind}` | Enabled switch, no login; mapped movie/TV Primary or Backdrop; prepared derivative only; per-address miss budget |
| GET | `/jellyfin/Items/{item_id}/Images/{kind}/{index}` | Same anonymous mapped artwork surface; only index 0 |
| GET | `/jellyfin/Items/{item_id}` | Compatibility token; live permanent item ID |
| GET | `/jellyfin/Users/{user_id}/Items/{item_id}` | Own user ID and live permanent item ID |
| GET | `/jellyfin/Shows/{item_id}/Seasons` | Compatibility token; direct season children |
| GET | `/jellyfin/Shows/{item_id}/Episodes` | Compatibility token; descendant episodes; optional season parent |

| GET, POST | `/jellyfin/Items/{item_id}/PlaybackInfo` | Compatibility token; live source membership, checked times and independently eligible direct or finite native VOD profile; native prerequisite and output validation precede advertisement |
| GET, HEAD | `/jellyfin/Videos/{item_id}/stream` | Compatibility token with `PlaySessionId`; or the token alone with `MediaSourceId`, resolving that login's newest pending or active direct play of exactly that source (Infuse names no play); or the play's scoped link as `tag` (case-insensitive query names); exact play/source binding; native direct bytes, Range and HEAD; live native grant and source fingerprint |
| GET, HEAD | `/jellyfin/Videos/{item_id}/{filename}` | Authenticated direct aliases or negotiated `master.m3u8` / `main.m3u8` entry; exact play/source binding |
| GET, HEAD | `/jellyfin/Videos/{item_id}/{play_id}/hls/{*resource}` | Fresh compatibility login and exact current native incarnation; closed manifest/init/fragment/subtitle names; native reader and publication authority |
| POST | `/jellyfin/Sessions/Logout` | Presented compatibility login only; native token exclusion, exact play release, other devices retained. |
| POST | `/jellyfin/Sessions/Playing` | Compatibility token; exact own play/item/source; activates its negotiated native direct or VOD reference |
| POST | `/jellyfin/Sessions/Playing/Progress` | Exact active play; checked position ticks, original manual revision and shared native watch effects |
| POST | `/jellyfin/Sessions/Playing/Stopped` | Forced durable final when supplied; no-position stop does not write zero; exact resource release and retry on storage failure |
| POST, DELETE | `/jellyfin/Users/{user_id}/PlayedItems/{item_id}` | Own user and supported item; shared cascading watched/unwatched marks with trusted login origin |
| POST, DELETE | `/jellyfin/UserPlayedItems/{item_id}` | Same marks; `userId` optional in the query and, when present, the caller's own |
| POST | `/jellyfin/Sessions/Playing/Ping` | `PlaySessionId` required; this login's active play only; renews exactly what a position-less Progress renews; never activates or revives |
| DELETE | `/jellyfin/Videos/ActiveEncodings` | `PlaySessionId` required (never by device alone; a `DeviceId` must be the login's); releases that play's native encoding and keeps its binding, so a later Stopped still commits; a direct play has none |

Player identity is stable within the authenticated user/device/client family,
including login replacement. Negotiation leaves an active play running.
Activating a replacement fences earlier bindings atomically; a delayed old
Stop cannot update watch progress or remove the replacement's direct presence.
Each direct presence/release key remains specific to its play UUID. Native
VOD normalization reserves `jellyfin:<PlaySessionId>` native request IDs; stale,
cancelled and revoked negotiation cannot replace the current native pointer.
A finite VOD candidate must pass the same native planner and source/index/engine
prerequisites before its URL is returned. Its private recipe identity includes
the trusted passive/VOD-only policy and optional bitrate ceiling. Older worker
request schemas refuse unknown policy fields rather than dropping the ceiling.

Every mapped HLS request requires a fresh login. URLs the facade returns
(`TranscodingUrl`, `DirectStreamUrl`, subtitle `DeliveryUrl`) are relative to
the client's configured server address, which already ends in `/jellyfin`, and
carry the presented compatibility login as `ApiKey`, as Jellyfin's do:
Jellyfin Android TV sends no header on media, HLS or subtitle requests. A
manifest repeats that `ApiKey` on every child URI, because a player resolves a
child without its playlist's query. The login authenticates nothing outside
`/jellyfin`, and request logs omit the query. Native manifests retain the movie's original clock, with closed
resource names rewritten to this mount and private native session IDs removed.
The observed MPEG-TS declaration uses the measured init-prefix fMP4 transport:
each fragment includes the exact native init bytes. Composite byte ranges map
to native object ranges, with both native validators rechecked; an adapter
cannot credit a partial fragment as fully fetched. Native buffered bodies
preserve their known Content-Length through the admitted lifetime wrapper.
HEAD keeps representation headers and returns no body. The master URL is
always a multivariant playlist. A play negotiated without manifest subtitles
gets one with no subtitle group, and its HLS subtitle resources answer 404;
its subtitles stay on the out-of-band subtitle route. Stop and logout use
the existing exact native release path. Bounded startup retry sharing and
no-signal/client qualification remain open in the compatibility build record.

Disabled requests, including unsupported mutations, answer JSON 404. Enabled
unsupported methods answer JSON 405; unknown paths answer JSON 404. The
native root still serves its app shell. Connection/catalog handlers use the
existing JSON deadline and serving-authority layers and fixed route groups.
The switch is read once per request, by the gate, and handlers use that
snapshot. Every matched request counts in
`plurx_jellyfin_requests_total{route,outcome}` under its route template, and a
request no route matches under `route="unmatched"`.

Bearer, `X-Emby-Token`, Emby authorization attributes, and the observed query
token carriers share the bounded credential parser. Duplicates are preserved;
conflicting carriers and scoped API keys are refused. Client/device metadata
selects replacement scope only after password authentication.

Catalog queries preserve real `StartIndex` (including an empty final page),
`Limit` from 0 through 500, parent hierarchy, recursive traversal, literal
search, supported item types, sort fields and direction. An ID tie-break
makes equal sort values deterministic. A Store read projects item bodies,
live wire mappings, token/user membership, watch facts and per-page source
facts together. Missing identities are primed in bounded batches followed by
a fresh projection; allocated IDs are never attached to an older item body.
Sources omit native paths/raw probes and retain actual global stream indices.
Pages with more than 5,000 sources and bootstrap inventories above 500 supported
libraries refuse rather than truncate.

Each subtitle stream in a PlaybackInfo source carries `DeliveryMethod`,
decided from the request's `SubtitleProfiles` the way Jellyfin 10.11.11
decides it: an embedded entry for the track's own format (direct play only),
then `External` or `Hls` entries in profile order for the track's format, then
the same allowing conversion, then `Encode`. Sidecars are produced only as
VTT or SRT and manifest renditions only as VTT; a bitmap track is embedded or
burned, never a sidecar. `External` adds `DeliveryUrl` at the five-segment
route with a zero start. A selected track that resolves to `Encode` makes the
play a transcode. Text means any codec the native extractor converts (every
non-bitmap codec, ASS included). On HLS the master carries renditions when any
text track resolves to `Hls`, and then every text track is reported as `Hls`,
because the native master carries them all. A request with no
`SubtitleProfiles` on an output that declares `ManifestSubtitles` or
`EnableSubtitlesInManifest` is treated as asking for VTT renditions.

A request that enables direct play over HTTP (`EnableDirectPlay: true`,
`DirectPlayProtocols` naming `Http`) and declares no `DirectPlayProfiles` is a
client choosing static delivery itself: Infuse sends exactly this and then
fetches `/Videos/{id}/stream?Static=true`, even where Jellyfin answered with a
transcode. It is negotiated as a direct play, and no subtitle selection turns
it into a transcode. `DirectPlayProtocols` accepts Jellyfin's protocol names
only.

PlaybackInfo evaluates each direct profile independently, including bounded codec
and container predicates, against the selected audio and coherent native probe.
Unknown constraints refuse; missing known facts follow the pinned reference's
required/optional rule. The FFprobe facts of the stored probe are rechecked
during admission and durable progress, so a rescan cannot change the
negotiation's constraint basis while preserving size and modification time.
Measurements plurx adds to that document itself (its `plurx_` fields) do not
end a play. One that also reclassifies the file, such as finding Dolby Vision
in a file catalogued without it, does. Transcoded URLs are not
advertised by this profile slice.

Mapped artwork needs no login while the switch is on (approved 2026-10-03):
anyone who has a mapped artwork URL can read that poster or backdrop. Only
mapped movie/TV items are served; there is no listing, avatar or path route.
Target-client artwork parity is not yet qualified. Misses (requests that enqueue work) admit at most 20 per minute per resolved
client address, an IPv6 client counting per /64; warm hits are not counted. The 4,096-address table refuses new addresses while full instead
of evicting live budgets. Cold requests enqueue a bounded, deduplicated intent
for the existing artwork owner and return an uncached JSON 404 with Retry-After.
The request performs no original read, peer fetch or resize. The owner verifies
source bytes and rechecks the exact item/source/switch generation before the
existing durable derivative admission. Warm requests serve verified derivatives.

**Scoped media links.** A direct-play `PlaybackInfo` answer carries one
unguessable 256-bit link secret in the source's `ETag`; Jellyfin Android TV
copies it into the direct URL it builds as `tag`, with no credential and no
`PlaySessionId`. The secret is the hashed secret of a native one-file grant for
that title, issued only to the authenticated negotiation, expiring within 24
hours of it, and refused once its play is stopped, superseded or from an
earlier switch generation, or once its login is revoked or idle-expired. The
link works only on `/Videos/{item}/stream` for its own item and source; a
presented login must be the one it was issued under. It never appears in the
authenticated `DirectStreamUrl`. A stopped or expired link answers typed
`410 media_link_gone`; an unknown one `404`.

Plays belong to the switch generation they were negotiated under: saving the
switch off ends every in-flight play, and turning it back on does not revive
them. Authenticated paused progress renews the current play's native passive
grant on whichever node owns it; an activation that replaces a play without
`Stopped` releases the predecessor's native session or direct grant.

This slice exposes connection/catalog, anonymous mapped artwork and playback behavior. Additional
playback negotiation and resource lifecycle remain under implementation; the
current source capabilities and playback policy do not advertise delivery.
Qualification progress is in
[the compatibility status](clients/JELLYFIN-COMPATIBILITY-STATUS.md).

Direct media currently requires the compatibility login on every request.
Scoped bearer media URLs are pending explicit approval; no such URL is issued.
The compatibility queue retains each beat's original play/revision through
leading and trailing writes. An explicit manual edit advances an eligible
unambiguous own play only if its prior revision was current; external edits
fence old compatibility beats without changing native online progress.
A final stop is serialized under the same user/item entry lock and commits
its exact tombstone with its watch update. It preserves another viewer's
pending beat. Failure still releases the exact direct presence/grant, leaves
reconciliation retriable, and returns an error rather than durable success.

## Incident diagnostics and independent support delivery

Implemented in the remote-diagnostics branch; release acceptance is tracked
in the [canonical ledger](features/REMOTE-DIAGNOSTICS-STATUS.md). The report
schema is `cinema.diagnostics.v1`. These operations observe evidence and
never start, stop, renew or recover playback.

Cinema routes are rooted at `/api/v1/diagnostics`. Sensitive replies are
private/no-store; snapshot and provisioning request JSON is limited to 16 KiB.

| Method and suffix | Authority and body | Result |
|---|---|---|
| `GET /capabilities` | Public; no report data | Version, snapshot window ceiling and non-secret configured support origin/readiness |
| `POST /history` | Current administrator only. Send UTC Unix milliseconds `from_ms` inclusive and `to_ms` exclusive, up to 30 minutes | 200 with `coverage` and typed events grouped by non-secret playback session label. Private, no-store. |
| `POST /snapshots` | Current `AuthUser`; `incident_at_ms`, `window_ms` ≤600000, optional established `correlation` and up to seven `related` session labels, optional `include_terminal_cause`, optional admin-only `include_system` | 202 with opaque owner-bound job ID and fifteen-minute expiry |
| `GET /snapshots/{id}` | Same user and password generation | Pending or bounded typed complete/partial/unavailable projection |
| `DELETE /snapshots/{id}` | Same user and generation | Cancel and erase; 204 |
| `POST /upload-grants` | Current `AuthUser`; canonical `report_id`, lowercase SHA-256 `sha256`, positive `length` ≤16 MiB, exact `privacy` booleans | Configured HTTPS `origin` and nested `grant` containing upload-only capability/expiry |
| `POST /enrollments` | Current `AuthUser`; canonical local `installation_id` UUID | Provision/rotate that user's installation; origin and restricted upload-only `authorization` |
| `DELETE /enrollments` | Current `AuthUser`; same installation UUID | Revoke its current enrollment and descendants when support is reachable |

Ordinary snapshots select only positively attributed events for that user.
### Earlier playback on this server

An administrator can search across accounts on the server receiving the
request. Use the server that served the player. Search covers the last seven
days within the configured playback telemetry retention. Zero retention
disables writes and reads. A scan reads at most 2,000 rows and returns at most
600 events. Only sessions observed in the interval qualify. Each can include
two minutes of surrounding context on either side. Conflicting viewer IDs
exclude a group. Device families are hints from client metadata.

Coverage is `partial` for best-effort evidence, `overflow` at the scan or event
bound, `empty` for no matches, `expired` before the retention floor and
`disabled` when retention is off. Other nodes and dropped writes may leave
gaps. An unavailable store returns 503. A viewer cannot use this operation.
Server rows carry a closed request outcome or terminal cause linked by
a digest. Earlier versions may have retained starts and stops alone.

### Recent viewer snapshots

A signed-in report can ask for the last eight distinct playback sessions in
its capture, newest first. A reproduction uses the end of its frozen recording
as the snapshot cutoff. The server window stays at ten minutes.
The primary `correlation` is required when sending
`related`. Each label is `s-` followed by 64 lowercase hexadecimal digits.
The server checks each session separately against the viewer's retained route
receipts, including after teardown. Missing sessions yield partial coverage
when other sessions are available. An entirely unknown set yields unavailable
context. Older servers that reject extra keys receive a single-session
retry. Clients that send `include_terminal_cause: true` receive a closed
`terminal_cause` fact on server producer terminal events. Earlier readers
receive the existing state alone. The values distinguish `client_release`,
`superseded`, `admin_stop`, `revoked`, `replaced`, `authority_fenced`,
`control_expired`, `startup_expired`, `pause_expired` and `unknown`. A worker
can observe producer cleanup and the durable session end separately. A 410
alone establishes only that the request was refused.

Server events include deduplicated route observations and failed HTTP requests
on recognized HLS session routes. Refusals carry the session digest, playback
route class, method, response status, typed error code and elapsed request
time. Events are held in a bounded ten-minute memory buffer. A worker restart
can remove evidence. Paths, query strings, raw session IDs, response bodies
and free-form log lines are excluded.

Only accepted server route receipts select workers; a client correlation label
cannot establish ownership. The exact signed internal peer route is
`POST /_internal/v1/diagnostic-snapshot`; it revalidates account generation
and returns a bounded signed projection. Jobs allow two per user, 32 per node,
three starts per user per five minutes, a 2 MiB result and a five-second total
collection deadline. Peer loss produces explicit partial coverage; it never
falls back to general log text. Optional system facts require administrator
authority; unauthorized inclusion is 403. Foreign job IDs return 404.

The support executable serves `/support/v1` on its ingress listener and
`/operator/v1` on a separate operator listener/origin. Cinema's credential
is read from a protected operator file and is used only by its dedicated,
redirect-refusing support client. Apps never receive that credential. An
enrollment can obtain one-report upload authority, not server evidence,
report contents, enumeration or operator access; offline revocation knowledge
is bounded by its maximum 24-hour expiry.

| Support method and suffix | Authority and behavior |
|---|---|
| `POST /grants` | Publisher or restricted enrollment/invitation; bind the four report identity/content/privacy fields; thirty-minute upload grant |
| `POST /uploads` | Bound upload grant and identical fields; reserve capture and return separate `management_grant`, `upload_id` and fixed `chunk_bytes` |
| `PUT /uploads/{id}/chunks/{index}` | Upload grant; 1 MiB body except final chunk, `X-Chunk-Sha256`; identical repeats succeed, conflicts are 409 |
| `GET /uploads/{id}/status` | Bound upload/creator/approved-phone grant; state, reference, expiry and received indexes only |
| `POST /uploads/{id}/refresh` | Creator management grant; refresh only the original unfinished capture, identity and absolute expiry |
| `POST /uploads/{id}/complete` | Upload grant; inspect exact full hash/length, bounded ZIP and schema; transactionally commit encrypted staged archive |
| `POST /reports/{id}/submit` | Creator or approved phone; bounded `description`; commit submitted receipt once, repeated finalization does not mutate evidence |
| `GET /reports/{id}/receipt` | Bound report grant; delivery/reference only |
| `DELETE /reports/{id}` | Creator or approved phone; erase content and revoke associated authority |
| `POST /handoffs` | Creator; `report_id` of staged capture; recoverable offer with fragment-only QR authority, manual code and expiry |
| `POST /handoffs/claim` | Code or QR claim secret plus fresh 256-bit phone `proof`; atomic single-phone reservation; comparison and state only before approval |
| `GET /handoffs/{id}/status` | Creator; claim/comparison/state/expiry for the TV |
| `POST /handoffs/{id}/approve` | Creator physical action and exact `comparison`; bind approved phone to current privacy revision |
| `POST /handoffs/{id}/reject`, `DELETE /handoffs/{id}` | Creator; optional explicit `keep_draft`; otherwise erase staged draft and revoke handoff |
| `GET /handoffs/{id}/phone-status` | Bound phone proof; management authority and report identity only after approval |
| `GET /reports/{id}/preview` | Approved phone only; safe summary, frozen description and privacy |
| `POST /reports/{id}/redact` | Approved phone only; exact privacy object; can narrow, never widen staged scope |
| `POST /invitations/redeem` | Operator-issued short code and phone/client proof; one-capture upload-only authority, no preview/inbox access |

Publisher provisioning uses `X-Publisher-Id` with its bearer credential;
report operations use only their dedicated bearer capability. Exact browser
origins are publisher-scoped, and ingress does not use cookies. Unknown
request/schema fields, malformed integers, nulls and duplicates are refused.
Typed failures are `invalid_report_or_request` (400), `authorization_required`
(401), `not_found` (404), `state_or_content_conflict` (409), `expired` (410),
`quota_exceeded` (429) and `storage_unavailable` (503), without reflected raw
SQL, credentials or report text. Quota/storage failures are retryable; a
successful receipt requires committed validated storage.

Operator registration starts with a protected one-use CLI-issued token and
upstream WebAuthn ceremonies. Named passkey sessions use Secure/HttpOnly/
SameSite Strict cookies plus a separate CSRF header for every report operation.
The inbox supports exact authenticated reference lookup, bounded safe field
filters/pagination, text-only details, verified ZIP download, labels, retention,
deletion and one-use invitation issuance. Deployment, limits and restore
fencing are specified in [the operations guide](server/REMOTE-DIAGNOSTICS-OPERATIONS.md).

## Optional Curator household login

Companion to [the implementation ledger](features/CURATOR-LOGIN-STATUS.md).
These routes add an explicit optional application connection; neither standalone
account directory depends on the other application. This is a fixed household
scope, not a general OIDC provider or a native API bearer exchange.

| Method | Route | Authority and result |
|---|---|---|
| GET | `/api/v1/delegation/clients` | Local native administrator; registered active application names, IDs, exact callbacks and generations, never secrets. |
| POST | `/api/v1/delegation/clients` | Local native administrator; JSON `name`, `redirect` (exact HTTPS URL, no query/fragment/userinfo). Returns `client`, `issuer`, and one-time `clientSecret`. |
| DELETE | `/api/v1/delegation/clients/{id}` | Local native administrator; disconnects and advances generation, immediately invalidating its codes/grants. |
| PATCH | `/api/v1/delegation/clients/{id}` | Local native administrator; JSON `name` (1–100 bytes). Renames an active application; its grants are unaffected. |
| POST | `/api/v1/delegation/clients/{id}/secret` | Local native administrator; issues a new one-time `clientSecret` (with `client` and `issuer`). The old secret stops at once; people stay connected. |
| GET | `/api/v1/delegation/info` | Public registered-client consent metadata: issuer, client and fixed `household-requests` scope. |
| POST | `/api/v1/delegation/consent` | Native user bearer remains on Cinema's origin; JSON `clientId`, `state`, `challenge` (S256). Returns the exact registered redirect with one-use `code`, echoed state and issuer. |
| POST | `/api/v1/delegation/exchange` | Confidential backend JSON `clientId`, `clientSecret`, `code`, `verifier`, `redirect`. Atomically claims one unexpired code and returns a separate opaque `grant`. |
| POST | `/api/v1/delegation/introspect` | Confidential backend JSON `clientId`, `clientSecret`, `grant`. Returns `active: false`, or current issuer/subject/audience/scope/display name/expiry. Never refreshes source login activity or returns administrator authority. |
| POST | `/api/v1/delegation/revoke` | Confidential backend JSON `clientId`, `clientSecret`, `grant`; idempotently removes that client's grant. |

Codes expire after 120 seconds and accept one redemption, with a unique claim
nonce. Grants expire after 30 days and become inactive sooner when their source
login expires/is revoked, their user is deleted or their client disconnects.
Source subjects are permanent wire UUIDs, never reusable integer IDs or names.
Wrong client proof, redirect, verifier, replay or source authority is refused.
All routes use bounded JSON bodies and `Cache-Control: no-store` /
`Referrer-Policy: no-referrer`. Grants cannot authorize native Cinema routes.
