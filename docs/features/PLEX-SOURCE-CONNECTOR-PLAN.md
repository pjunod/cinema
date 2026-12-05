# Plex source connector — import Plex servers as shared libraries

**Status:** open — revision 5: T2 takes the §3.3 fallback (separate Plex producer) after a Fable consult; PF-18/PF-19 superseded (dispositions in [the review log](PLEX-SOURCE-CONNECTOR-REVIEW.md)); T1 in review, T2 in progress.
**Updated:** 2026-12-03 · **Owner:** Claude (effort `E-F9EFF0DDC0`).

## At a glance

<!-- agent head: read this section first; the body below is reference. Keep it current when the status changes. -->

- **What this is:** Build plan for letting a Cinema server sign in to a Plex
  account and offer Plex servers that account owns, or that are shared with
  it, to assigned local viewers through the existing Shared Libraries viewer
  contract, so web, Apple and Android need no new screens.
- **Where it stands:**
  - Revision 5 (2026-12-04): T2's inventory took the separate Plex producer
    (§3.3), with a synthetic import row (§3.4) and a per-kind switch (§11).
  - T0 is measured (§14, F1-F15).
  - T1 (account link) is in review as #2201; T2 is in progress.
  - Owner decision D3 (PF-25) is taken.
  - T5 is in review (native half split to `main`).
- **Read further only for:**
  - owner decisions still open: `### 2.1 Owner decisions`
  - the architecture: `## 3. Architecture — Plex is a second source kind behind the shared viewer contract`
  - playback, the part that changed most: `## 7. Playback — B is the control authority for a Plex upstream`
  - task order and file ownership: `## 12. Build sequence and file ownership`
  - review findings: `## 15. Review findings and dispositions`

## 1. Goal and user journey

1. A Cinema user opens Settings → Account → **Plex** and presses *Link Plex
   account*. Cinema shows a 4-character code and `plex.tv/link`; the user
   approves it on plex.tv. Cinema never sees the Plex password.
2. An administrator with a linked account opens Settings → Sharing → **Plex**
   and sees the Plex servers that account can reach (owned and shared), with
   reachability and whether Plex is likely to allow remote playback.
3. The administrator imports a server. It becomes a Shared Libraries import
   of kind `plex`, labelled with the Plex server's name, and its libraries are
   assigned to local viewers with the existing assignment UI (initially
   nobody).
4. Assigned viewers browse, search, open details and play under Shared
   Libraries on web, Apple and Android. Continue Watching and next episode
   work as for any shared library.
5. Progress is kept in Cinema's per-viewer shared history and, per §2.1 and
   §8, reported to Plex under the account Plex should attribute it to.
6. Failures carry a concrete reason (§10).

## 2. Constraints and exclusions

- Sign-in uses the plex.tv PIN flow only. No password fields.
- Plex tokens are sealed with `CredentialKey` before any store write; they
  never go to a client, a log line, or a URL. Every Plex request is made by
  Cinema server-side.
- No feature gate, and no dependency on the Cinema-sharing switch: a
  Plex-only installation never starts the Tailscale listener or claim loops
  (§11).
- **Excluded:** any route around Plex's remote-streaming entitlement (Plex
  Pass / Remote Watch Pass): no forcing relay, no fetching original bytes
  without Plex's playback decision, no hiding the viewer's real location from
  Plex (§9). If Plex refuses, Cinema says so and stops.
- **Excluded (v1):** music, photos, live TV/DVR, Plex Watch Together,
  writes to the Plex library, re-exporting Plex imports to other Cinema
  servers, serving Plex imports through Cinema's own Plex compatibility
  façade, and Cinema's own HDR/Dolby Vision pipeline for Plex media (Plex's
  transcoder decides; documented quality cost).

### 2.1 Owner decisions

Fable's review found that revision 1's account model was itself "one Plex
login among several people" (PF-4), and that a Cinema server on the Plex
server's LAN would make remote Cinema viewers look local to Plex (PF-6).
The owner chose the recommended option for both on 2026-12-03 (registry
asks A-708CF8B2 and A-5E8FC15B).

- **D1 — whose Plex account plays (PF-4). Decided:** the
  administrator's linked account plays servers **it owns**; a server that is
  merely **shared with** that account plays only for viewers who linked their
  own Plex account and whose account can reach that server. Alternative:
  the administrator's account plays everything for every assigned viewer,
  documented as Plex seeing one account and one device.
- **D2 — LAN masking (PF-6). Decided:** Cinema forwards each
  viewer's real client address to Plex on decision, start and timeline
  (`X-Forwarded-For`) so Plex applies its own local/remote rule; if T0 shows
  Plex ignores it, Cinema refuses Plex playback for viewers who are not on
  Cinema's own LAN when Plex would see the request as local. Alternative:
  treat Cinema's connection class as the viewer's.
- **D3 — owned servers and linked viewers (PF-25). Decided 2026-12-03**
  (ask A-121933D3, answered in chat, Fable's recommendation): a viewer who
  linked their own Plex account **and** whose account can reach the server
  plays under their own account on owned servers too; the administrator's
  account plays an owned server only for unlinked viewers, and Plex then
  records their progress and watched state on the administrator's account
  (documented). The playing account is chosen before the decision and never
  changes after a refusal. Alternative: owned servers always play under the
  administrator's account.

## 3. Architecture — Plex is a second source kind behind the shared viewer contract

### 3.1 Decision

Shared Libraries already owns per-viewer assignment, MAC-signed file
locators, the per-viewer watch overlay, Continue Watching, artwork proxying,
receiver sessions on the ordinary `/api/v1/hls/{session}` namespace, and
native support on three platforms. Its implementation contract (§1.3) says a
future Plex adapter "must implement this authorization contract". So a Plex
server becomes an import of `kind = plex`. Routes, viewer DTOs, locators,
watch tables and clients stay as they are.

Rejected: a separate `/api/v1/plex/...` namespace (duplicates browse,
detail, playback and watch state on three clients and re-implements
qualified security).

This changes SHARED-LIBRARIES-IMPLEMENTATION §7 (playback is no longer
Cinema-peer-only). T2 records the change there.

### 3.2 Catalogue seam

Dispatch inside `read_catalogue_inner` (`crates/plurxd/src/sharing.rs`
~2586) between the existing peer calls and a Plex reader. Everything around
it stays common: admission, import load, `state == active`, the assignment
check, the post-read assignment re-filter (~2717-2777), and the 30 s reply
dedup cache. The same dispatch applies in `read_admin_libraries`,
`fetch_artwork`, `read_file_asset` and `scope_proof`.

```rust
enum CatalogueUpstream<'a> { Cinema(PeerConnection), Plex(PlexReader<'a>) }
```

`PlexReader` answers `CatalogueRead::{Libraries, Page, Batch, Item}` with the
existing `CatalogueReply` types (§6).

### 3.3 Playback seam — a separate Plex producer (decided in T2)

The T2 inventory took the fallback, after a Fable consult
(PLEX-SOURCE-CONNECTOR-REVIEW.md, T2). Plex playback does **not** go through
the Cinema receiver actor. The reasons:

- PF-19's crate-private constructors would let in-crate code create a
  `SourceEndReceipt` with no physical End behind it. That weakens the orphan
  and retirement invariants.
- `ReceiverStartState` is Source-shaped throughout: claim stages, ingress
  custody, dispatch closure, retry, lineage, tuple.
- A Plex transcode left behind expires within about 3 minutes (F11).

Cinema's actor, capsules (v1, unchanged), recipe and receipts are untouched.

- **Shared:**
  - Start ingress up to the `ReceiverCatalogueScope`
    (`shared_receiver_ingress.rs` ~220-262).
  - The receiver `SCOPE` SQL, with `PLEX_SWITCH` and the `PlexSource` floor in
    place of `SWITCH`.
  - `ReceiverSessionWriteAuthority`, the `media_sessions` row, and the client
    wire types (`StartResponse`, `ControlResponseV1`, `SharedVodStatus`).
  - `sharing_resources` and `validate_sharing_playlist`.
  - Catalogue, locators, assignment and watch.
- **Separate:**
  - Recipe kind `plex_source`, with its own struct; `RemoteSourceRecipe` is
    unchanged.
  - The actor and registry in `plex_source/playback.rs`.
  - The adjunct `sharing_plex_sessions`, a store module, and a Plex End/orphan
    sweep.
- **Session row (replaces PF-18's capsule v2).** The `sharing_plex_sessions`
  row is written in the activation transaction, before the decision request,
  so a crash after Plex starts a session still owes a stop. It holds:
  - `plex_session` (B-generated v4 UUID, Plex's `session` and
    `X-Plex-Session-Identifier`);
  - `import_id` and the playing account (D1/D3);
  - `connection`, `rating_key`, `part_key`, `delivery`, `viewer_address`
    (§9).

  It holds no token: tokens stay in `sharing_plex_imports` and
  `plex_accounts`. It has no foreign key to `media_sessions`, which the
  principal rebuild drops and renames.
- **Routing:**
  - Start dispatches on import kind after the scope is built.
  - Media goes through a sibling middleware beside `receiver_media`
    (`http/mod.rs` ~2464): the local Plex registry first, then the owner
    named by the session row.
  - The `media_sessions` local-session exclusions that skip `remote_source`
    (`sqlite/sessions.rs` ~136/271, `hiqlite_sessions.rs` ~1860/2050) also
    skip `plex_source`.
- **End.** Confirmed when `transcode/universal/stop` returns 2xx or 404, when
  `/transcode/sessions` no longer lists the session, or on a 401/403 (the
  token can no longer hold a session). Otherwise retry with backoff. After
  Plex's idle expiry (Cinema waits 5 minutes), record the End as settled by
  expiry in the Plex row; it is never a Cinema receipt.
- **PF-23** is unchanged: `SCOPE`'s epoch equality fences Plex writes too.
  **PF-26** (make-before-break, budget 2) lives in the Plex actor.

Proof: the Cinema receiver suites unchanged, plus goldens that pin Cinema's
SQL text and v1 capsule bytes before any T2 edit.

### 3.4 Import model

- `sharing_imports` cannot be altered: the replicated schema forks at 81/82
  and only exact adjuncts are possible. A Plex import is therefore an
  ordinary `sharing_imports` row (Fable T2 consult), with:
  - random canonical `claim_id`/`remote_grant_id`, so `SCOPE`, the art checks
    and every NOT NULL stay total;
  - stored `source_server_id`/`catalogue_epoch`;
  - `endpoints_json = '[]'`;
  - a `credential_envelope` sealed under the Credential purpose and import AAD
    whose payload `ImportCredential::open` refuses (version 2), so the key
    censuses stay total and no Cinema path can use it;
  - `claim_envelope` NULL and `state` straight to `active` (there is no
    claim).

  Plex imports share Cinema's capacity (32 active, 64 total).
- Plex transport lives in the adjunct `sharing_plex_imports(import_id PK FK
  ON DELETE CASCADE, client_identifier UNIQUE, library_identity, owner_kind
  ('owned'|'shared'), connections_json, token_envelope, linked_user_id,
  updated_at_ms)`.
- `ImportKind` on `ImportSummary` (`#[serde(default)]` cinema) comes from an
  `EXISTS` on the adjunct in `IMPORT_SUMMARY_JSON`, so the compiler finds
  every site that assumed a peer. These skip Plex:
  - the claim loop, rotation and refresh;
  - endpoints, diagnose and re-pair;
  - end delivery.

## 4. Linking a Plex account

### 4.1 Client crate

A new crate `crates/plurx-plex` holds the plex.tv and Plex Media Server HTTP
clients and wire types, keeping Plex-isms out of `plurx-core` (REQ-PLEX-3).
`reqwest` with rustls, base URLs injectable for tests. Headers on every call:
`X-Plex-Client-Identifier` (a per-installation UUID generated once and stored
in settings), `X-Plex-Product: Cinema`, `X-Plex-Version`, `X-Plex-Platform`,
`X-Plex-Device-Name`, `Accept: application/json`; tokens only in the
`X-Plex-Token` header.

| Call | Purpose |
|---|---|
| `POST plex.tv/api/v2/pins?strong=false` | PIN (`id`, `code`, `expiresAt`), typeable at `plex.tv/link`. |
| `GET plex.tv/api/v2/pins/{id}` | Poll until `authToken` or expiry. |
| `GET plex.tv/api/v2/user` | Validate; account `uuid`, `username`, `subscription` (messaging only). |
| `GET plex.tv/api/v2/resources?includeHttps=1&includeRelay=1&includeIPv6=1` | Servers: `name`, `clientIdentifier`, `owned`, `accessToken`, `connections[]`, `httpsRequired`, `publicAddressMatches`, `presence`. |
| sign-out / token revoke | Best-effort on unlink and user deletion. |

These plex.tv endpoints are not in Plex's official spec (developer.plex.tv
covers the Media Server). They are isolated in this crate, tested against
scrubbed recorded fixtures from T0, and any shape change is a typed
`PlexError::Protocol`.

### 4.2 Manager, store, routes

- `PlexAccountManager` (`crates/plurxd/src/plex_account.rs`) on `AppState`:
  one pending link per user, a global cap on concurrently polled PINs (8) and
  a per-user rate limit on link starts, poll at 2 s until `expiresAt`,
  `kick: Notify`.
- `plex_accounts(user_id PK REFERENCES users ON DELETE CASCADE, account_uuid,
  username, token_envelope, linked_at_ms, last_checked_at_ms, last_error)` in
  both backends; `PlexAccountStore` with get/put/delete and
  `delete_if_current` (CAS on the sealed token, as Trakt).
- Sealing: `CredentialKey::seal_plex(PlexSecret, ..)`, AAD
  `plurx.plex.v1\0` + length-prefixed fields: `Account{user_id,
  account_uuid}` or `ServerToken{import, client_identifier}`. Per-viewer **server** tokens (D1) are fetched
  from that viewer's resources per playback start and held only in the Plex
  actor's memory for that session. They are never stored; an owner that
  takes over a session re-fetches them, and settles the End by expiry if it
  cannot.
  *Amended (T4b, review amendment 8):* the manager also keeps each viewer's
  plex.tv resources answer **in memory** for 60 s (an unreachable plex.tv
  for 8 s), keyed by user and sealed link, one request per user at a time,
  each bounded at 5 s and counted in `plurx_plex_source_requests_total`
  (`endpoint="tv_resources"`); it bridges the decision to the Start and is
  evicted on unlink, user delete and a PMS 401 under that viewer's token.
  The token in it is the same never-stored server token. The sweep and a
  superseding Start's End may use a viewer's token for that **viewer's own**
  session only: the row records the Plex account it played as
  (`playing_account_uuid`, v158), and a token is fetched for it only while
  the viewer's current link is still that account; otherwise no stop is
  sent and the row settles `expired`. This is still the viewer's own
  playback, so the "own requests only" rule below holds.
- Only the linking user's own requests can cause their account token to be
  used: their own link status, and playback they start themselves. No admin
  route reads or uses another user's Plex account; the admin's server list
  and imports use the admin's own account.
- On user deletion and unlink: revoke best-effort, delete the row. On
  backup restore or clone: Plex tokens are disabled until re-linked, as for
  sharing secrets (SHARED-LIBRARIES-IMPLEMENTATION §10).
- Routes: `GET/POST/DELETE /api/v1/plex/account[/link]` (`AuthUser`, self
  only); admin: `GET /api/v1/plex/servers`, `POST /api/v1/sharing/imports/plex`
  `{client_identifier}`, `POST /api/v1/sharing/imports/{id}/plex/refresh`;
  existing `DELETE /api/v1/sharing/imports/{id}` disconnects.

### 4.3 Web

- Settings → Account: Plex link card (`web/pages/plex-settings.js`; new asset
  row in `WEB_ASSETS`, shell tag and `WEB-SHELL-LAYOUT.md` row in the same
  commit). Settings → Sharing: Plex server list and import rows.
- Viewer pages unchanged except source-neutral copy (§10).

## 5. Connections

- `PlexConnectionSet` from resources, refreshed on import, on *Refresh*, and
  after a transport failure (once, then fail).
- **HTTPS only** in v1, normal rustls roots and hostname verification
  (`*.plex.direct` certificates are publicly trusted). No plain HTTP.
- Never dial loopback, link-local, unspecified or cloud-metadata addresses,
  whatever plex.tv returns.
- For a server the account does not own, `local` connections are used only
  when `publicAddressMatches` is true.
- `*.plex.direct` names are resolved locally from the encoded address (T0
  F1); the address filters above apply to the decoded IP.
- Probes: bounded parallelism (4), 2 s each, `GET /identity` **without a
  token**; the returned `machineIdentifier` must equal the import's
  `clientIdentifier`. Preference local → remote → relay, then latency.
- Relay is used only when it is the only working connection; Cinema then
  plans for Plex's ~2 Mbps relay cap (§7.2). Connection class is shown in
  diagnostics.

## 6. Catalogue adapter (`crates/plurxd/src/plex_source/{catalogue,reader}.rs`)

### 6.1 Identity

- Library id = section `key`; item id = `ratingKey`; file id = `Part.id`.
  `SourceId::parse` requires canonical non-negative i64
  (`plurx-core/src/sharing.rs` 21-28); a non-integer key is skipped and
  logged. No id-map table.
- `source_server_id` = UUIDv5(`PLEX_NS`, `clientIdentifier`).
- `catalogue_epoch` comes from a durable per-server record
  `plex_server_epochs(client_identifier PK, epoch, section_uuids_json)`,
  independent of the account (T0 F10). The first import of a server creates a
  random epoch and records `{section key → uuid}` for the sections it sees.
  Later imports or refreshes, from any account, add newly visible sections;
  if a recorded key now carries a different `uuid` (Plex database rebuilt,
  `ratingKey`s renumbered), the epoch rotates. Re-linking or importing with
  another account keeps history; a rebuilt database gets a new epoch, and old
  history is retained but unreachable, never attached to the wrong titles.
  **PF-23:** rotation is checked on every catalogue read (each PMS answer
  carries `librarySectionUUID`), not only at refresh. On rotation the import
  is disabled: its lifecycle and assignment generations move, which fences
  every session, locator and cached reply, and the admin imports the server
  again under its new epoch (T3a; simpler and fail-closed compared with
  suspending assignments until re-confirmed; pending owner review, §15). The record is owned by T3a's
  catalogue adapter and survives import deletion.
- `FileRevision` = SHA-256 over `ratingKey`, `Media.id`, `Part.id`,
  `Part.key`, `Part.size`, `updatedAt`.
- Cursors: B-issued cursors over container offsets, bound to the query and
  to the section's `updatedAt`; a change mid-scroll, or a cursor from another
  list, yields `sharing_cursor_expired`. They are not signed: a cursor grants
  nothing, because library, parent and query are request fields checked
  against the viewer's assignment on every read, and a forged offset only
  pages within what the viewer may already list. The stamp hashes the
  section's `contentChangedAt`, `scannedAt` and `updatedAt` (T3a; pending
  owner review, §15).

### 6.2 Reads

| Read | PMS request |
|---|---|
| Libraries | `GET /library/sections` → movie and show sections. |
| Page (top) | `GET /library/sections/{key}/all?type=1|2&sort=…` with `X-Plex-Container-Start/Size`; `q` → title filter; `total` from `totalSize`. |
| Page (children) | `GET /library/metadata/{ratingKey}/children` with paging headers. |
| Item | `GET /library/metadata/{ratingKey}?includeChapters=1&includeMarkers=1` → `SourcePlayableFile` (container, codecs, HDR/DV, streams, chapters, intro/credits markers → `skip_regions`). |
| Batch | `GET /library/metadata/{k1,…}` (≤200). |
| Artwork | `GET /photo/:/transcode?url=…&width=&height=` built from the art token (§6.3). |
| Scope proof | One `GET /library/metadata/{ratingKey}` per item in scope; compare `librarySectionID` to the current assignments. Libraries-only scopes compare against `/library/sections`. Fails closed. |

**PF-21:** on a server shared with the admin, a viewer's visible sections
are the assignment **intersected** with the sections the viewer's own token
lists (TTL-cached 60 s); reads still use the playing token per D1.
Every reply passes the existing assignment re-filter. `Guid` `tmdb://` /
`imdb://` fill `presentation`.

### 6.3 Artwork tokens

A Plex server cannot issue Cinema's `SourceArtResource`, so for Plex imports
**B issues** the inner resource itself, in the Source layout, signed with its
receiver file-locator key under a distinct domain (`plurx.sharing.plex-art.v1`)
bound to B's identity. It binds the import's stored identity and grant,
library, `ratingKey`, art kind, variant and expiry, so every existing art
check applies unchanged. The art read fetches the item again, requires it to
still be in that library, and transcodes its current
`/library/metadata/{ratingKey}/{thumb|art}/{stamp}` — no stored path, no
lookup table (T3a). The variant has its own fixed decoded
layout next to the existing one (`sharing_artwork.rs` 139-158); clients
already treat art URLs as opaque.

## 7. Playback — B is the control authority for a Plex upstream

### 7.1 Model

Plex produces the delivery; Cinema relays it. This is the only model that
honours Plex's entitlement and the server owner's remote-bitrate and
transcoder limits. Pulling originals into Cinema's engine is rejected: it
bypasses Plex's decision, moves full-bitrate files across the internet, and
Cinema's engine input is a descriptor-bound loopback capability
(`source_input.rs` 1-3) that has no remote-input path.

### 7.2 Plex decision gates every playback

1. Cinema's planner proposes a delivery from the Plex file facts and the
   client capabilities (direct, direct-stream, or transcode target), bounded
   by the connection class (relay ⇒ ≤2 Mbps transcode).
2. Every start — **direct play included** — calls
   `/video/:/transcode/universal/decision` for a fresh Plex `session`, with
   the proposed `directPlay`/`directStream`/target parameters, the playing
   account's token (D1) and the viewer's address (D2).
3. Cinema proceeds only on Plex's positive decision (`generalDecisionCode`
   1000 or 1001, T0 F4) and with the delivery Plex chose. Direct play is
   requested with a declared direct-play profile (F5). A refusal is final for that start: it is never retried with
   different parameters to obtain a different answer.
4. Part bytes (direct play) are fetched only under that accepted decision's
   session identifier. A test asserts no part request without one.

### 7.3 Synthesized Start, status and control

B answers the shared Start with the ordinary `StartResponse` the clients
already validate (`crates/plurxd/src/web/core/file-context.js` 319-333,
Apple `SharedPlaybackModels.swift` 181-189, Android `SharedPlaybackModels.kt` 154, strict
decoding): `session_id` (B UUID), `playlist_url` on B's namespace,
`control.protocol = "plurx-playback-control-v1"`, `control.url =
/api/v1/hls/{B}/control`, `control.generation` (B UUID),
`control.control_epoch` (B-owned, from 1), `next_exchange_ms = 5000`,
`lease_timeout_ms = 300000`, `duration_ms` from Plex, `start_seconds`, and
`ladder`/`encoder`/quality candidates/`height` synthesised from the
planner's Plex-feasible targets. T3b writes field tables for `StartResponse`,
`ControlResponseV1` (`playback_control.rs` 986-1075, `is_valid_for`) and
`SharedVodStatus` (`sharing_playback_client.rs` 1734) and tests them against
all three client validators (PF-22). B owns `sequence` and replay;
`control_epoch` is the route `owner_epoch` (`shared_receiver_control.rs`
288-296). B sends Plex timelines from its own 10 s clock using the last
control position and `render_state`, and stops the Plex session when the
300 s lease lapses.

The T3b implementation design, with review and measurement changes (anchoring
at `start_seconds` 0 with `media_origin_ms` 0, declined-successor control
answers, explicit subtitles, bounded segment numbers, the viewer-address rule,
End and sweep), is [PLEX-SOURCE-CONNECTOR-PLAYBACK.md](PLEX-SOURCE-CONNECTOR-PLAYBACK.md);
it wins where it differs from this section. Unchanged here: sessions start at
`offset=0` (PF-24, F2, F12); transcode targets are H.264 + AAC in MPEG-TS and
HEVC/HDR reaches a client only by direct play; make-before-break successors
(PF-26, F13, budget 2) arrive in T3b-3; B generates the master and maps
`NNNNN.ts` to `seg<n>.ts` (F3); direct play is a range proxy of
`{conn}{Part.key}` under the accepted session, never a redirect; text
subtitles become WebVTT and image subtitles are burned by Plex.

## 8. Progress and watched state

- Cinema's per-viewer shared history stays authoritative for Continue
  Watching and the watched badge; no schema change.
- Plex timeline reports (10 s while playing; required to keep the transcode
  alive) and `/:/scrobble`/`/:/unscrobble` are sent with **the playing
  account's** token (D1). Under the recommended D1, a shared server plays
  under the viewer's own account, so the viewer's own Plex history moves; an
  owned server plays under the administrator's account, so its history moves
  — the plan documents this rather than suppressing it.
- T0 measures what an import-token timeline does to Plex state (`viewOffset`,
  On Deck, auto-scrobble near the end). Sessions are never hidden from the
  server owner's dashboard.
- **PF-25 / D3:** linked viewers play under their own account wherever it
  reaches the server, so their Plex history stays theirs. Unlinked viewers on
  an owned server play under the administrator's account and Plex pools
  their progress there (documented, never falsified). The `viewOffset`
  resume fallback and explicit `/:/scrobble`/`/:/unscrobble` are used **only
  when the playing account is the viewer's own link**; otherwise Cinema
  history alone decides resume.

## 9. Entitlement

- Plex's decision decides (§7.2). Cinema never forces relay, never switches
  delivery after a refusal, never fetches part bytes without an accepted
  decision, and never presents a remote viewer as local (D2).
- **Viewer address (PF-20):** captured once at B's Start from `client_ip`
  (`auth.rs` 540-552; `X-Forwarded-For` is honoured only from a trusted
  proxy, :353) and carried in the sealed dispatch facts and the cluster
  forward tuple; never re-read per request. It is forwarded on **every**
  Plex request of the session (decision, playlist, segment, part, stream),
  and only when globally routable. A non-global viewer address is allowed
  only when Cinema dials a `Local` connection and the viewer is inside one of
  Cinema's own attached subnets; otherwise the start is refused
  (`plex_viewer_address_unverified`).
- plex.tv `subscription` fields are used only to explain likely refusals in
  advance on the admin server list.

## 10. Failures

Typed reasons mapped to the existing availability states plus a `reason`. On the shared playback wire a reason is answered as `sharing_<reason>`; the remote refusal is 422, not 403 (PLAYBACK §4):

| Reason | Detected by | Viewer sees |
|---|---|---|
| `plex_token_rejected` | 401 from PMS or plex.tv | "Plex sign-in for this server expired." Admin sees *Refresh*; a viewer link shows *Re-link*. |
| `plex_server_unreachable` | all probes failed | "*Server* is offline or unreachable." |
| `plex_library_unshared` | the section is missing from `/library/sections` (not item 403/404, which is an item error) | library hidden; admin sees which one disappeared. |
| `plex_remote_not_allowed` | decision `generalDecisionCode` 2013 (HTTP 200), or 403 on part bytes for a remote viewer (T0 F4, F7) | "Plex only allows remote streaming when the server owner has Plex Pass or you have a Remote Watch Pass." No retry loop. |
| `plex_viewer_link_required` | D1: shared server, viewer not linked or cannot reach it | "Link your own Plex account to play from *Server*." |
| `plex_transcoder_busy` | transcoder limit / 503 | existing `busy` with retry. |
| `plex_protocol` | unexpected shape | logged with endpoint, token redacted. |

Copy that names "Cinema" for an unreachable source (`shared-libraries.js` 72,
249, and the Apple and Android equivalents) uses the source label and kind.

*As built (T5):* the `plex_*` reasons are log reasons; the wire keeps generic
codes plus a neutral `reason`, and a dead import token is `409
sharing_plex_token_rejected` (A-30C5F960, A-29363311). `viewer_link_required`
says only the importer plays, until T4c (A-9890ACD9). Native copy names the web
app (A-1B232D3E). `plex_library_unshared` is left to T4c: the admin assignment
editor shows a vanished section. Detail: API doc.

## 11. Cluster, switches, budgets, observability

- **Switch:**
  - Plex imports do not depend on `SHARING_ENABLED`. A replicated
    `plex_source_enabled` key is set by an account link or an import create
    and cleared by the last unlink; `fence_restored_sharing` clears it on
    restore, so a restored cluster has Plex off until it is re-enabled.
  - The receiving-side gates call `kind_enabled(store, kind)`: ingress Start,
    `viewer_decision`, receiver art and assets, content currency,
    `ensure_current` and `scope_proof`.
  - Source-side gates (`peer_guard`, Source file authority),
    `SharingManager::run` and `claim_loop` stay on `sharing_enabled`, so a
    Plex-only install never starts Cinema's listener or claim loops.
  - Plex writes embed `PLEX_SWITCH` and the floor in their SQL.
- **Owner eligibility:** a receiver actor for a Plex upstream may run on any
  member with internet egress and the credential key (Cinema upstreams keep
  their Tailscale-egress rule). A lost owner yields the existing honest
  reopen with position; the old Plex transcode is stopped (or expired, §3.3)
  before a successor's start, never two at once silently.
- **Schema/protocol floor:** replicated Plex tables are marker-less exact
  adjuncts provisioned at Store construction (`store/plex_accounts.rs`, the
  Source dispatch-guard pattern); there is no numbered replicated step,
  because the schema forks at 81/82. Member capability `plex_source_v1`
  (heartbeat, published only over the exact adjunct shape) gates every Plex
  write inside its transaction, as `SharingMemberFloor::PlexSource`. It lands
  in T2 and covers `sharing_plex_imports`, `sharing_plex_sessions` and the
  Plex `sharing_imports` insert. `plex_accounts` writes are not gated: an
  older member neither reads nor acts on that table. The effort reaches main
  as one unit.
- **Budgets:** per import, ≤2 concurrent Plex transcodes (a constant;
  direct proxies wait for direct play). *Amended (T5, A-D66818FD):* the
  catalogue budget is a concurrency budget (one read in flight per import,
  four per node, 30 s cache), not 20 rps; revisit in T4c.
- **Observability:** *Amended (T5):* `plurx_plex_source_{requests_total,
  sessions,decisions_total,refusals_total}`, closed labels, node-local; logs
  never carry tokens (tested). See
  [PLEX-SOURCE-CONNECTOR-OPERATIONS.md](PLEX-SOURCE-CONNECTOR-OPERATIONS.md).

## 12. Build sequence and file ownership

Effort branch `effort/plex-source`; each task is a PR into it. Before each
task merge: dispatch `Effort development gate`, record the focused
regression, `Regression-Test:` lines for `fix(`/`perf(` commits and
`Changelog:` lines in descriptions. Fable's adversarial review runs on the
effort branch before it opens into `main`. This effort does not wait for
Shared Libraries' own S8 live validation; T7 exercises the shared viewer
paths it relies on.

| Task | Scope | Owns | Focused regression |
|---|---|---|---|
| T0 | Spike against a real PMS + plex.tv: scrubbed fixtures for pins, user, resources, sections/metadata, decision (direct, direct-stream, transcode), master/index with and without `offset`, seek far segment, remote refusal, timeline side effects, `X-Forwarded-For`, idle-transcode expiry, library-identity signal | `crates/plurx-plex/tests/fixtures/`, findings in §14 | fixtures committed; plan updated |
| T1 | `plurx-plex` plex.tv client; account manager, store (both backends), sealing, account routes, web link card | `crates/plurx-plex/`, `plurx-core/src/secrets.rs` (plex fns), `store/*` plex_accounts, `plurxd/src/plex_account.rs`, `http/plex_account.rs`, `web/pages/plex-settings.js` | `cargo test -p plurx-plex`; `cargo test -p plurx-core --features hiqlite-store --lib plex`; `cargo test -p plurxd --lib plex_account`; `node --test tests/web/plex-settings.test.js` |
| T2 | Cinema goldens first; `sharing_plex_imports`/`sharing_plex_sessions` adjuncts; `PlexSource` floor; `ImportKind`; Plex import insert; Cinema loops skip Plex; `kind_enabled` + `plex_source_enabled`; catalogue/art/asset/scope dispatch scaffold; `plex_source` recipe kind (local exclusions, typed ingress refusal); record the SHARED-LIBRARIES §7 change | `store/plex_*`, `cluster/membership.rs` (floor), `store/sharing.rs` (summary, insert, restore fence), `sharing.rs`, `shared_receiver_ingress.rs`, session stores | Cinema goldens (SQL text, v1 capsule bytes) and shared-library/receiver suites unchanged; floor refusal; census with a Plex row; switch matrix |
| T3a | Plex imports, connections, catalogue reader, art variant, admin routes | `plex_source/{mod,catalogue,reader,art}.rs`; `http/sharing.rs`, `shared_artwork.rs` (after T2 lands) | fake PMS (axum on 127.0.0.1:0, T0 fixtures) |
| T3b | Playback in slices T3b-1/2/2b/3 ([PLAYBACK](PLEX-SOURCE-CONNECTOR-PLAYBACK.md) §1): session store, decision gate, synthesized Start/status/control, HLS normalisation, forwarding, direct proxy, successors, End, sweep, assets | `plex_source/{playback,hls,control}.rs`, Plex media middleware | fake-PMS playback + Start validated by the web validator under node and by Android/Apple decoder unit tests |
| T4 | Viewer links (D1), timeline/scrobble, resume | `plex_source/progress.rs`, plex_account (viewer token) | fake-PMS timeline/scrobble assertions |
| T5 | Failure reasons, source-neutral copy on web/Apple/Android, budgets, metrics, docs (REQ-PLEX-3 scope + REQ-PLEX-4, API.md, FEATURES, operator guide) | `http/error.rs`, client copy strings, docs | `node --test tests/web/shared-libraries.test.js`; `make paperwork` |
| T6 | Live validation (§13), effort → `main` via requested lane and `scripts/land` | receipts | — |

T2 and T3a/T3b touch `sharing.rs`, `shared_artwork.rs` and
`shared_receiver_*.rs`; they are sequential for that reason.

## 13. Validation

- Unit and contract tests against an in-process fake PMS driven by T0's
  scrubbed fixtures: PIN lifecycle and caps, sealing/AAD, connection
  selection (identity mismatch, address filtering, `publicAddressMatches`),
  paging and cursor expiry, identity and epoch derivation, art tokens, the
  decision gate (no part fetch without acceptance, no retry after refusal),
  Start synthesis against client validators, normalisation (unknown tags
  refused), End confirmation, every §10 reason, token absence in responses
  and logs.
- T2: existing Shared Libraries tests unchanged and green, plus goldens of
  Cinema's SQL text and v1 capsule bytes, and a write refused while a member
  lacks `plex_source_v1`.
- Live (T6): link via PIN; import an owned server and a server shared from a
  second account; browse/search/detail on web, Apple, Android; direct play
  and forced transcode on LAN; remote playback with and without an
  entitlement; seek and track changes; progress, Continue Watching and Plex
  history; unlink/refresh/expired token.

## 14. T0 findings

**Topology (owner decision, 2026-12-03, ask A-CF48734D):** a disposable
Docker Plex Media Server on a lab host with a few sample files, claimed by a
fresh **free** Plex account A; a second fresh free account B is the shared
viewer, so Plex's remote refusal can actually occur. A truly remote vantage
(phone hotspot or VPS) is used for remote-classification tests. No setting
changes on the owner's real server. Fixtures are scrubbed (tokens, account
ids, machine/client identifiers, IPs, `plex.direct` hostnames, names, titles,
paths) behind an automated grep before commit; the authorized devices are
revoked after T0.

Measured 2026-12-03 against PMS 1.43.6 (raw captures on the external drive;
scrubbed fixtures land with T1/T3). Each row says what it settles.

| # | Question | Observed | Settles |
|---|---|---|---|
| F1 | plex.direct DNS | The LAN resolver returned no answer for `*.plex.direct` (rebinding protection). | §5: resolve `a-b-c-d.<hash>.plex.direct` locally to the encoded IPv4 (reqwest `resolve`), TLS still verified against the hostname. The address filters apply to the decoded IP. |
| F2 | Index anchoring | The transcode index lists the whole title from 0 (46 × 8 s for 6 min) with or without `offset`; `offset` adds `EXT-X-START:TIME-OFFSET` and pre-offset segments are 188-byte stubs; a segment at 75 % was produced on demand (2.4 s). | §7.3: `vod: true` anchored at zero. Seek within the title is a segment request; no successor needed for seek. |
| F3 | Playlist shape | Master: one `EXT-X-STREAM-INF` → `session/{id}/base/index.m3u8`. Index tags: `EXTM3U`, `EXT-X-TARGETDURATION`, `EXT-X-ALLOW-CACHE`, `EXT-X-MEDIA-SEQUENCE`, `EXT-X-START`, `EXTINF`, `EXT-X-ENDLIST`. Segments `NNNNN.ts`, MPEG-TS. | §7.3: TS container; the normaliser maps `NNNNN.ts` → `seg<n>.ts` and strips `EXT-X-ALLOW-CACHE` and `EXT-X-START` (the offset is carried by `start_seconds`); any other tag refuses the session. |
| F4 | Decision codes | `1000` direct play OK; `1001` direct play unavailable, conversion OK; `3000` (direct-play sub-code) no direct-play profile; `2013` "Remote playback requires a Remote Watch Pass or Plex Pass." | §7.2 positive = 1000/1001; §10 `plex_remote_not_allowed` = `generalDecisionCode` 2013 (HTTP 200, `size` 0). |
| F5 | Direct play | Refused (`3000`) unless the request declares a direct-play profile (`add-direct-play-profile(...)` in `X-Plex-Client-Profile-Extra`); with it, `1000`. | §7.2: Cinema's planner emits both the direct-play profile and transcode target from the client capabilities. |
| F6 | Remote classification | `X-Forwarded-For` with a public address → `2013` regardless of `location`; `location=wan`/`cellular` without it → allowed. PMS honours the forwarded address and ignores the `location` parameter. | D2: forwarding the viewer's address is sufficient; the refusal fallback stays only as a guard should a future PMS stop honouring it (§9). |
| F7 | Byte enforcement | Part range request without a decision: `206` from a LAN viewer, `403` with a public forwarded address. | §9: PMS enforces the entitlement on part bytes too; Cinema's decision gate remains its own discipline. |
| F8 | Timeline side effects | Timeline under B's server token (playing → paused → 97 % → stopped) set B's `viewCount` 1 and On Deck; A's state unchanged. | §8: reports move the playing account's history and auto-scrobble near the end; D3 picks the viewer's own account whenever it can. |
| F9 | End | `transcode/universal/stop` → `200`, repeat → `404`. | §3.3: End confirmed on 2xx or 404. |
| F10 | Library identity | Every section carries a stable `uuid` (also `librarySectionUUID` on decisions) and `createdAt`; no server-level database id. | §6.1: epoch from a per-server epoch record keyed by section uuids (below). |
| F11 | Idle transcode expiry | A transcode with no requests was gone from `/transcode/sessions` about 3 minutes after its last request. | §3.3: an unconfirmed Plex End is confirmed by expiry after 3 minutes (plus margin); 10 s timeline reports keep a live session well inside it. |
| F12 | Backward seek | Session started with `offset=120`; after a forward segment request, a pre-offset segment returned a full 1.1 MB segment in 1.7 s. | §7.3: seek either way is a segment request; sessions start at 0 anyway (PF-24). |
| F13 | Concurrency | Two transcodes from one client identifier and token, distinct `session`s, both produced segments; `/transcode/sessions` listed both. | §7.3: make-before-break successors work; per-session identifier, not per-session client identifier. |
| F14 | Paused keepalive | A transcode receiving only `state=paused` timelines every 20 s stayed listed for the 405 s measured; one with nothing expired at about 3 min. | §7.3: B's timeline clock keeps paused sessions alive; the 300 s lease, not Plex, ends them. |
| F15 | Owner remote | The owner's free account, own server, public forwarded address → `2013`, as for the shared viewer. | D3: a linked viewer loses nothing against the administrator's account. |

A truly remote vantage is no longer needed for design: F6/F7 show PMS acts on
the forwarded address. T6 live validation still exercises a real remote
viewer.

## 15. Review findings and dispositions

Fable's reviews (r1 rework, r3 approve-with-changes) and every finding's
disposition are in [PLEX-SOURCE-CONNECTOR-REVIEW.md](PLEX-SOURCE-CONNECTOR-REVIEW.md).
