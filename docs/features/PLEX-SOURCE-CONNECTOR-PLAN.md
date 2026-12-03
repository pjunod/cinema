# Plex source connector — import Plex servers as shared libraries

**Status:** open — proposed 2026-12-03; Fable plan review pending.
**Updated:** 2026-12-03 · **Owner:** Claude (effort `E-F9EFF0DDC0`).

## At a glance

<!-- agent head: read this section first; the body below is reference. Keep it current when the status changes. -->

- **What this is:** Build plan for letting a Cinema server sign in to a Plex
  account and offer that account's owned and shared Plex servers to assigned
  local viewers, browsed and played through the existing Shared Libraries
  viewer contract so web, Apple and Android need no new screens.
- **Where it stands:** Proposed 2026-12-03 (effort `E-F9EFF0DDC0`, Claude
  owns). Awaiting Fable plan review (§13). Nothing is implemented.
- **Read further only for:**
  - the decision that shapes everything: `## 3. Architecture — Plex is a second source kind behind the shared viewer contract`
  - account linking and tokens: `## 4. Linking a Plex account`
  - catalogue, identity and artwork: `## 6. Catalogue adapter`
  - playback: `## 7. Playback adapter`
  - task order and file ownership: `## 11. Build sequence and file ownership`
  - open questions for the reviewer: `## 13. Review brief — questions for Fable`

## 1. Goal and user journey

1. An administrator opens Settings → Sharing → **Plex** and presses *Link
   Plex account*. Cinema shows a 4-character code and the plex.tv link URL
   (the same shape as the Trakt card). The administrator approves it on
   plex.tv. Cinema never sees the Plex password.
2. Cinema lists the Plex servers that account can reach: servers it owns
   and servers other people share with it. For each, it shows reachability
   (local / remote / relay only) and whether remote streaming is allowed.
3. The administrator imports a Plex server. It becomes a Shared Libraries
   import of kind `plex`, labelled with the Plex server's name. The
   administrator assigns its libraries to local viewers with the existing
   assignment UI. Initially nobody is assigned.
4. Assigned viewers see the Plex libraries under Shared Libraries on web,
   Apple and Android. They browse, search, open details and play. Continue
   Watching and next episode work like any shared library.
5. Progress is kept in Cinema's own per-viewer shared history. A viewer who
   links their own Plex account additionally reports progress and watched
   state to Plex under their own account (§8).
6. Failures carry a concrete reason: Plex account sign-in expired, server
   offline or unreachable, library no longer shared, or Plex refused remote
   playback because neither the server owner nor the viewer has Plex Pass or a
   Remote Watch Pass (§9).

## 2. Constraints and exclusions

- Sign-in uses the plex.tv PIN flow only. No password fields.
- Plex tokens are sealed with `CredentialKey` (purpose-bound AAD) before any
  store write. They never go to a client, a log or a URL that leaves the
  server. Every Plex request is made server-side by Cinema.
- No feature gate. The feature is in Settings → Sharing like Cinema imports.
- **Excluded:** sharing one Plex login among several people, and any attempt
  to get around Plex's remote-streaming entitlement (Plex Pass / Remote Watch
  Pass). If Plex refuses, Cinema says so and stops.
- **Excluded (v1):** music, photos, live TV/DVR from Plex, Plex Watch
  Together, writing to the Plex library (edits, deletes), Plex as a
  re-exported source to other Cinema servers, and serving Plex imports
  through Cinema's own Plex compatibility façade.
- `REQ-PLEX-3` ("never contacts plex.tv") governs the compatibility façade
  (`plurx-compat-plex`, `http/plex.rs`). This connector is a different
  feature in a different crate; §10 amends the requirement to say so rather
  than leaving two documents that disagree.

## 3. Architecture — Plex is a second source kind behind the shared viewer contract

### 3.1 Decision

Shared Libraries already owns every hard part of "a library that lives on
another server": per-viewer assignment, opaque MAC-signed file locators,
a private per-viewer watch overlay, Continue Watching, artwork proxying, a
receiver session that relays someone else's direct/HLS delivery on the
ordinary `/api/v1/hls/{session}` namespace, and native client support on
three platforms. Its implementation contract (§1.3) says a future Plex
adapter "must implement this authorization contract".

So a Plex server becomes an **import with `kind = plex`**. Everything a
viewer touches — routes, DTOs, locators, watch tables, clients — stays the
same. Below the import, a `SharedSource` dispatch selects either the existing
Cinema peer path (unchanged) or a new Plex adapter.

**Rejected alternative:** a separate `/api/v1/plex/...` namespace with its
own DTOs. It would duplicate browse, detail, playback and watch-state on web,
Apple and Android, and re-implement the assignment and locator security that
Shared Libraries already qualified.

### 3.2 The seam

There is no trait boundary today. There are two choke points:

- **Metadata:** `SharingManager::read_catalogue` → `read_catalogue_inner`
  (`crates/plurxd/src/sharing.rs` ~2566/2586) with the
  `CatalogueRead`/`CatalogueReply` enums (~2026/2043), plus `fetch_artwork`,
  `read_file_decision`, `read_file_asset`, `read_admin_libraries` and the
  body-authority `scope_proof` (~2410).
- **Playback:** the receiver actor (`http/shared_receiver_playback.rs`
  `run_owner`, `open_source_resource`, `current_source_status*`), with
  `shared_receiver_control.rs`, `shared_receiver_direct.rs`,
  `shared_receiver_assets.rs`, and the `end`/`status` calls used by
  retirement, orphan recovery and successors.

Introduce in `crates/plurxd/src/sharing/source.rs`:

```rust
pub enum SourceKind { Cinema, Plex }

/// What the receiver needs from "the server that has the media".
#[async_trait]
pub trait SharedSource: Send + Sync {
    // catalogue
    async fn libraries(&self, cx: &SourceCx) -> Result<Vec<SourceLibrary>, SourceError>;
    async fn page(&self, cx: &SourceCx, q: PageQuery) -> Result<CataloguePeerPage, SourceError>;
    async fn item(&self, cx: &SourceCx, id: SourceId) -> Result<SourceItemDetails, SourceError>;
    async fn batch(&self, cx: &SourceCx, b: MetadataBatch) -> Result<CataloguePeerBatch, SourceError>;
    async fn artwork(&self, cx: &SourceCx, art: &SourceArt) -> Result<PeerArtwork, SourceError>;
    async fn scope_current(&self, cx: &SourceCx, s: &ReceiverSourceScope) -> Result<bool, SourceError>;
    // playback
    async fn decision(&self, cx: &SourceCx, d: DecisionQuery) -> Result<SourceDecisionReply, SourceError>;
    async fn start(&self, cx: &SourceCx, s: SourceStart) -> Result<SourceStarted, SourceError>;
    async fn resource(&self, h: &SourceSession, r: SharingHlsResource) -> Result<SourcePeerResource, SourceError>;
    async fn direct(&self, h: &SourceSession, r: DirectByteRequest) -> Result<SourceDirectBody, SourceError>;
    async fn status(&self, h: &SourceSession) -> Result<SourceStatus, SourceError>;
    async fn control(&self, h: &SourceSession, c: ControlRequestV1) -> Result<ControlReply, SourceError>;
    async fn end(&self, h: &SourceSession) -> Result<SourceEndReceipt, SourceError>;
    async fn asset(&self, cx: &SourceCx, a: FileAssetQuery) -> Result<PeerFileAsset, SourceError>;
    // optional write-back (Plex only; Cinema returns Ok(()) — B-private history stays authoritative)
    async fn report_progress(&self, h: &SourceSession, p: ProgressReport) -> Result<(), SourceError>;
}
```

`CinemaSource` wraps the existing `PeerConnection` calls **one-for-one**:
step T2 is a pure refactor with no behavior change, proven by the existing
shared-library tests passing unchanged. The custody, retirement, orphan and
successor machinery keeps its own types; only its calls to the source go
through the trait. Pairing, claim, rotation, grants, Tailscale endpoint
pinning and everything under `shared_source_*` stay Cinema-only and are not
touched.

`SourceError` maps onto the existing `PeerError`-derived API errors
(`peer_failure`, `page_failure`), plus the Plex-specific reasons in §9.

### 3.3 Import model

- Add `kind TEXT NOT NULL DEFAULT 'cinema' CHECK (kind IN ('cinema','plex'))`
  to `sharing_imports`, with paired SQLite and replicated (hiqlite)
  migrations in the same task, following the Shared Libraries migration
  pattern (`store/sharing_schema.sql`, hiqlite durable schema).
- A Plex import fills the Cinema-shaped columns with stable synthetic
  values, so the viewer contract, watch tables and clients need no change:
  - `source_server_id` = UUIDv5(`PLEX_NS`, Plex `clientIdentifier`). Stable
    across re-imports of the same Plex server, so watch history survives a
    re-link.
  - `catalogue_epoch` = UUIDv5(`PLEX_NS`, `clientIdentifier` + Plex account
    UUID). A different Plex account importing the same server is a different
    catalogue (its visible libraries differ).
  - `remote_grant_id`, `claim_id` = synthetic UUIDs (fresh per import), so
    `receiver_import_scope` stops being Cinema-coupled without a schema
    exception.
  - `credential_envelope` holds the sealed Plex **server access token**
    (`SharingSecretPurpose::PlexServerToken`); `endpoints_json` holds the
    typed Plex connection list (§5). `claim_envelope` is empty.
  - `state` goes straight to `active`; there is no claim.
  - `observed_*` counters stay 0; Cinema-only code ignores Plex imports.
- Every Cinema-only path (claim loop, rotation, re-pair, endpoint manifest,
  Tailscale machinery) filters `kind = 'cinema'`, and the admin import UI
  renders Plex rows with Plex actions (refresh connections, unlink).

## 4. Linking a Plex account

Mirrors Trakt (`crates/plurxd/src/trakt.rs` `TraktManager`,
`http/trakt.rs`, `web/pages/settings-playback.js` `traktCardHtml`).

### 4.1 plex.tv client (`crates/plurx-core/src/plex/tv.rs`)

`PlexTvClient::new(client_identifier, base)` on the shared `reqwest`
(rustls) stack, base URL injectable for tests. Headers on every call:
`X-Plex-Client-Identifier` (a stable per-installation UUID stored in
settings, generated once), `X-Plex-Product: Cinema`, `X-Plex-Version`,
`X-Plex-Platform`, `X-Plex-Device-Name` (server name), `Accept:
application/json`.

| Call | Purpose |
|---|---|
| `POST https://plex.tv/api/v2/pins?strong=false` | Create a 4-character PIN (`id`, `code`, `expiresAt`). `strong=false` so the code is typeable at `plex.tv/link`. |
| `GET https://plex.tv/api/v2/pins/{id}` | Poll until `authToken` is set or the PIN expires. |
| `GET https://plex.tv/api/v2/user` | Validate the token; account `uuid`, `username`, `subscription`, `roles`/`entitlements` (for §9 messaging only). |
| `GET https://plex.tv/api/v2/resources?includeHttps=1&includeRelay=1&includeIPv6=1` | Servers (`provides` contains `server`): `name`, `clientIdentifier`, `owned`, `accessToken`, `connections[]{protocol,address,port,uri,local,relay,IPv6}`, `httpsRequired`, `publicAddressMatches`, `presence`. |
| `DELETE https://plex.tv/api/v2/tokens/{...}` / sign-out | Best-effort on unlink. |

These plex.tv endpoints are **not** in Plex's official OpenAPI spec
(developer.plex.tv documents the Media Server only). They are long-stable
and used by every third-party Plex client. The client isolates them in one
module, records real responses as test fixtures (scrubbed), and treats any
shape change as a typed `PlexTvError::Protocol`, never a panic.

### 4.2 Manager, store and routes

- `PlexAccountManager` (`crates/plurxd/src/plex_account.rs`) on `AppState`:
  one pending link per user, background poll at Plex's PIN cadence (2 s,
  stopping at `expiresAt`), `kick: Notify`, status snapshot. It runs on any
  node; the durable write goes through the replicated store like Trakt.
- Table `plex_accounts(user_id PK, account_uuid, username, token_envelope,
  linked_at_ms, last_checked_at_ms, last_error)` in both store backends;
  `PlexAccountStore` trait in `store/mod.rs` with get / put / delete /
  `delete_if_current` (compare-and-set on the sealed token, as
  `delete_trakt_auth_if_current`).
- `CredentialKey::seal_plex_account(user_id, ..)` / `open_plex_account`
  with AAD `plurx.plex.account.v1\0<user_id>`; and
  `SharingSecretPurpose::PlexServerToken` for per-import server tokens.
- Routes (all `AuthUser`; the account belongs to the signed-in user):
  `GET /api/v1/plex/account`, `POST /api/v1/plex/account/link`,
  `DELETE /api/v1/plex/account/link`.
- Admin-only: `GET /api/v1/plex/servers` (resources for the admin's own
  linked account, annotated with already-imported state),
  `POST /api/v1/sharing/imports/plex` `{client_identifier}` (create the
  import from the admin's account), `POST /api/v1/sharing/imports/{id}/plex/refresh`
  (re-read resources: new connections, rotated access token).
  Existing `DELETE /api/v1/sharing/imports/{id}` disconnects.
- Unlinking the admin's account does not delete imports: they keep working
  on their own sealed server token until Plex rejects it, at which point the
  import reports `plex_token_rejected` and offers *Refresh* (which needs a
  linked account).

### 4.3 Web

- Settings → Sharing gains a **Plex** card (`web/pages/plex-settings.js`,
  new asset: `WEB_ASSETS` row, shell tag and `WEB-SHELL-LAYOUT.md` row in the
  same commit): link/unlink with the pending code ("this updates by itself"),
  server list with import buttons, per-import connection state.
- Settings → Account (per user) gains the optional *Link your Plex account*
  card for progress write-back (§8), same component.
- The viewer-facing Shared Libraries pages are unchanged; copy that says
  "Cinema" for a source becomes the source label (`source_name`), and a Plex
  import shows a Plex badge from a new optional `source_kind` field the
  clients ignore if unknown.

## 5. Connections

- `PlexConnectionSet` (typed `endpoints_json` for Plex): the resource's
  connection list plus `httpsRequired`.
- Selection, refreshed on import, on *Refresh*, and lazily after a
  connection failure: probe every connection in parallel with
  `GET {uri}/identity` (2 s budget each), require the returned
  `machineIdentifier` to equal the import's `clientIdentifier`, prefer
  local → remote → relay, then lowest latency. Cache the winner with a
  5-minute TTL; on a transport failure re-probe once before failing.
- TLS: `*.plex.direct` certificates are publicly trusted; verify them with
  the normal rustls roots. A plain-HTTP local connection is allowed only when
  the server does not require HTTPS **and** the address is a private LAN
  literal (the same private-address rule `live_tv.rs` uses), never over the
  internet.
- The chosen connection's class (local/remote/relay) is part of the
  receiver's view of the source and feeds §9's entitlement messaging and
  §7's bandwidth expectations (relay is capped at ~2 Mbps by Plex).
- All PMS calls use the import's sealed server `accessToken`, sent in the
  `X-Plex-Token` header (never as a query parameter in anything Cinema logs).

## 6. Catalogue adapter (`crates/plurxd/src/sharing/plex/catalogue.rs`)

### 6.1 Identity

- Library id = Plex section `key`; item id = Plex `ratingKey`; file id =
  Plex `Part.id`. All are non-negative integers in practice. The adapter
  rejects (logs, skips the row) any non-integer key, because file locators,
  watch tables and clients require canonical decimal i64 ids. If live
  validation finds non-integer keys in normal libraries, add a
  `plex_id_map(import_id, kind, plex_key, local_id)` table instead — not
  planned up front.
- `FileRevision` (64-hex) = SHA-256 over `ratingKey`, `Media.id`,
  `Part.id`, `Part.key`, `Part.size`, `Part.updatedAt`/item `updatedAt`.
  A replaced file changes the revision, so a stale locator fails cleanly.
- Catalogue generations in page replies: `catalogue_revision` = hash of
  section `updatedAt`s; `scope_generation` / `catalogue_generation` derived
  from the section list. Cursors are Cinema-signed keyset cursors over
  `X-Plex-Container-Start` offsets plus the section's `updatedAt`, so a
  library change mid-scroll yields the existing `sharing_cursor_expired`.

### 6.2 Reads

| Trait call | PMS request |
|---|---|
| `libraries` | `GET /library/sections` → movie and show sections only (§2 exclusions). |
| `page` (top level) | `GET /library/sections/{key}/all?type=1|2&sort=...` with `X-Plex-Container-Start/Size`; `q` → `title=` filter (or `/hubs/search?sectionId=`); sort map: title, added, year, release date; `total` from `totalSize`. |
| `page` (children) | `GET /library/metadata/{ratingKey}/children` (seasons, episodes) with paging headers (Plex returns 20 without them). |
| `item` | `GET /library/metadata/{ratingKey}?includeChapters=1&includeMarkers=1` → details, `Media[]/Part[]/Stream[]` → `SourcePlayableFile` (container, codecs, resolution, HDR/DV from `Stream` fields such as `DOVIPresent`/`DOVIProfile`, `colorTrc`; audio/subtitle streams; chapters; intro/credits markers → `skip_regions`). |
| `batch` | `GET /library/metadata/{k1,k2,...}` (comma-joined, ≤200). |
| `artwork` | `GET /photo/:/transcode?url={thumb}&width=&height=&minSize=1&upscale=0` with the token header. |
| `scope_current` | Local only: import active, connection set present, item's section ∈ assigned libraries (the section is recorded on each cached item). No PMS round trip, because PMS itself refuses anything the token cannot see on the next real read. |

- Every reply is re-filtered by the existing assignment check in
  `read_catalogue_inner`, exactly as for Cinema.
- Metadata `Guid` (`tmdb://`, `imdb://`) → `presentation.tmdb_id/imdb_id`.

### 6.3 Artwork tokens

The Cinema `SourceArtResource` is issued and MAC-signed by the source. A
Plex server cannot issue it, so for Plex imports **B issues it** with its own
receiver art key under a distinct domain (`plurx.sharing.plex-art.v1`),
binding import, library, item, kind, variant, a hash of the Plex `thumb`
path and an expiry. `ReceiverArtReference` gains a `source` variant for it;
`artwork_authority` and the disk cache key on it unchanged. The Plex `thumb`
path itself never reaches the client.

## 7. Playback adapter (`crates/plurxd/src/sharing/plex/playback.rs`)

### 7.1 Model

Matches the Shared Libraries playback contract ("A serves/transcodes; B
streams the response"): **the Plex server produces the delivery, Cinema
relays it.** Cinema's receiver session, ownership, control, progress and
retirement stay as they are; the Plex adapter is the source behind them.

**Rejected for v1 (reviewer to confirm, §13 Q2):** pulling Plex's original
file bytes and running Cinema's own transcoder on them. It would give
Cinema's HDR/Dolby Vision pipeline, but it moves full-bitrate originals
across the internet (unusable over relay and most remote links), duplicates
Plex's transcoder, and risks being a way around Plex's remote-streaming
entitlement, which §2 excludes.

### 7.2 Decision

`decision` runs Cinema's **own** decision planner over the Plex file facts
(container, codecs, HDR/DV, bitrate) and the client's capabilities, which
the receiver already sends. The result is the ordinary decision JSON, so
`DecodedDecision::parse` and `project_decoded_decision` are unchanged:

- `direct` when the client can play the file as-is and the connection's
  bandwidth allows it (relay never direct-plays above 2 Mbps);
- otherwise `transcode` via Plex's universal transcoder (§7.3), with the
  planner's target resolution/bitrate/codec translated into Plex
  parameters. `remux` maps to Plex direct-stream (copy video, convert
  container/audio).
- Profile 5 Dolby Vision and other Cinema-refused encodes keep their
  existing typed refusals.

### 7.3 Start, resources, control

- **Direct:** `start` returns a direct session; `direct(range)` range-proxies
  `GET {conn}{Part.key}` with the token header and returns Local's
  200/206/416 shape. Cinema never redirects the client to Plex (the URL
  would carry the token).
- **Transcode:** `start` calls
  `GET /video/:/transcode/universal/decision` then
  `/video/:/transcode/universal/start.m3u8` with `path=/library/metadata/{ratingKey}`,
  `mediaIndex`, `partIndex`, `protocol=hls`, `directPlay=0`,
  `directStream=0|1`, `videoResolution`, `maxVideoBitrate`, `offset`,
  `session=<fresh UUID>`, `X-Plex-Session-Identifier`, `X-Plex-Client-Profile-Extra`
  (codec limits from the plan), `subtitles=burn|none`, `audioStreamID`,
  `subtitleStreamID` (set first with `PUT /library/parts/{id}?audioStreamID=&subtitleStreamID=`).
- **Playlist normalisation:** `SharingHlsResource` is a closed grammar and
  playlists are not rewritten for Cinema sources. Plex playlists are
  normalised by a new `plex::hls` module into that grammar: the master
  maps to `Master`, Plex's `session/{id}/base/index.m3u8` to `Index`, and
  each Plex segment URI to `MediaSegment{n}` (Plex numbers segments
  sequentially), emitting the same engine-relative URIs Cinema sources emit
  and passing `validate_sharing_playlist`. The adapter keeps a per-session
  table from `n` to the Plex segment path. Plex `ts` segments are carried as
  MPEG-TS media segments; if the validator or a client requires fMP4, the
  adapter requests Plex's fMP4 HLS (`container=mp4` /
  `X-Plex-Client-Profile-Extra` `protocol=hls,container=mp4`) — to settle in
  T4 against a real server.
- **Status/control:** `status` from Plex `GET /transcode/sessions` (progress,
  speed) and the receiver's own position; seek, audio/subtitle/quality
  change = end the Plex transcode session and start a new one at the new
  offset/selection, presented through the existing successor/selection path
  (each successor is its own source session, as for Cinema).
- **End:** `GET /video/:/transcode/universal/stop?session=...` plus a final
  `/:/timeline state=stopped`; idempotent; `SourceEndReceipt` on success or
  on 404 (already gone).
- **Assets:** external/embedded text subtitles via
  `GET /library/streams/{streamId}` (converted to WebVTT by Cinema's existing
  subtitle converter); chapter thumbnails via `/photo/:/transcode` on the
  chapter `thumb`. Image subtitles are burned by Plex in v1.

## 8. Progress and watched state

- Cinema's per-viewer shared history (`sharing_watch`, `save_receiver_progress`,
  `set_remote_watched`) stays authoritative for Continue Watching and the
  watched badge, exactly as for Cinema imports. No schema change: the
  synthetic `source_server_id`/`catalogue_epoch` keys it.
- **Plex session reporting (always):** while a session is live the adapter
  sends `GET /:/timeline?ratingKey=&key=&state=playing|paused|stopped&time=&duration=`
  under the **import's server token** at Plex's cadence (10 s). This is
  required for Plex to keep the transcode session alive and is visible in
  the Plex owner's dashboard. It is not a watched write.
- **Per-viewer write-back (opt-in by linking):** if the viewer has linked
  their own Plex account (§4.2) and that account can reach the same server
  (its resources include the `clientIdentifier`), timeline and
  `/:/scrobble` / `/:/unscrobble` are sent with **the viewer's** per-server
  access token instead, so the watch lands in that viewer's own Plex
  history. Without a linked account the import token is used for the
  session-keepalive timeline only and no scrobble is sent, so a household
  never pollutes the importing administrator's Plex history.
- Initial resume position: Cinema history first; if empty and the viewer is
  linked, Plex's `viewOffset` for that viewer.

## 9. Failures and entitlement

Typed `SourceError` reasons, each with user-facing copy, mapped to the
existing shared-library availability states (`online|busy|unavailable`)
plus a `reason` code:

| Reason | Detected by | Viewer sees |
|---|---|---|
| `plex_token_rejected` | 401 from PMS or plex.tv | "Plex sign-in for this server expired. Ask your administrator to refresh it." Admin sees *Refresh*. |
| `plex_server_unreachable` | every connection probe failed | "*Server* is offline or unreachable." with last-seen time. |
| `plex_library_unshared` | 403/404 on a section that was assigned | library hidden; admin sees which library disappeared. |
| `plex_remote_not_allowed` | PMS refuses a remote (non-local) playback start for entitlement reasons — exact status/body to be captured in T4 against a real server | "Plex only allows remote streaming when the server owner has Plex Pass or you have a Remote Watch Pass." No retry loop. |
| `plex_transcoder_busy` | PMS transcoder limit / 503 | existing `busy` state with retry. |
| `plex_protocol` | unexpected shape | "*Server* returned something Cinema doesn't understand"; logged with the endpoint (token redacted). |

Entitlement rule: Cinema **never** routes around a Plex refusal — no forcing
relay, no switching to original bytes, no rewriting connection class. The
plex.tv `subscription`/entitlement fields are used only to explain the
refusal in advance on the server list ("remote playback needs Plex Pass or a
Remote Watch Pass"); Plex's own answer decides.

## 10. Documentation and requirements

- `docs/REQUIREMENTS.md` §8: add `REQ-PLEX-4 — Plex source connector`
  (Cinema as a Plex *client* importing Plex servers via Shared Libraries) and
  scope `REQ-PLEX-3` to the compatibility façade explicitly.
- `docs/API.md`: new routes (§4.2), `source_kind` field, new error reasons.
- `docs/features/SHARED-LIBRARIES-IMPLEMENTATION.md` §1.3: point the "future
  adapter" sentence at this plan.
- `docs/FEATURES.md` and the operator guide: linking, importing, the
  entitlement limit, privacy (what Plex sees: the server owner sees the
  session in their dashboard).
- Backlog row P65.

## 11. Build sequence and file ownership

One effort branch `effort/plex-source`; each task is a PR into it
(AGENTS.md "Large efforts"). Tasks are sequential because T2 changes the
seam T3–T5 build on.

| Task | Scope | Owns (new or primary edits) | Focused regression |
|---|---|---|---|
| T1 | plex.tv client, account manager, sealed account store (both backends), account routes, settings card | `plurx-core/src/plex/{mod,tv}.rs`, `secrets.rs` (plex fns), `store/*` plex_accounts, `plurxd/src/plex_account.rs`, `http/plex_account.rs`, `web/pages/plex-settings.js` | `cargo test -p plurx-core --features hiqlite-store --lib plex::`; `cargo test -p plurxd --lib plex_account`; `node --test tests/web/plex-settings.test.js` |
| T2 | `SharedSource` trait + `CinemaSource` pure refactor; `kind` column + migrations; Cinema-only paths filter by kind | `plurxd/src/sharing/source.rs`, `sharing.rs` (dispatch), `shared_receiver_*.rs` (call sites only), `store/sharing_schema.sql` + hiqlite migration | existing `shared_library::tests`, `sharing_client` tests, `sharing_source_adapter_tests` unchanged and green |
| T3 | Plex imports + connections + catalogue + artwork tokens | `sharing/plex/{mod,connect,catalogue,art}.rs`, `http/sharing.rs` (plex import routes), `shared_artwork.rs` (art variant) | `cargo test -p plurxd --lib sharing::plex` against an in-process fake PMS (axum on 127.0.0.1:0, recorded fixtures) |
| T4 | Playback: decision, direct proxy, transcode start, HLS normalisation, control/successor, end, assets | `sharing/plex/{playback,hls}.rs` | fake-PMS playback tests incl. playlist normalisation round trip and `validate_sharing_playlist` |
| T5 | Timeline keepalive, per-viewer write-back, resume from `viewOffset` | `sharing/plex/progress.rs` | fake-PMS timeline/scrobble assertions |
| T6 | Errors/entitlement copy, web Plex badge, docs/requirements, API.md | `http/error.rs` reasons, `web/pages/shared-libraries.js` (badge/copy only), docs | `node --test tests/web/shared-libraries.test.js`; `make paperwork` |
| T7 | Live validation (§12) and final integration into `main` | receipts in the status section | — |

No native-client code changes are planned: Apple and Android already render
shared libraries and ignore unknown fields. T6 verifies that claim on both.

## 12. Validation

- **Unit / contract:** recorded plex.tv and PMS JSON fixtures (scrubbed of
  tokens and names) drive an in-process fake PMS; tests cover PIN lifecycle
  and expiry, token sealing/AAD binding, connection selection and identity
  mismatch, paging/cursor expiry, id/revision derivation, art token
  verification, decision mapping, playlist normalisation, direct range
  proxy, session end idempotency, and every §9 reason.
- **Token hygiene test:** run a full link → import → browse → play cycle on
  the fake PMS and assert the token string never appears in any response
  body, header sent to the client, or captured log line.
- **Seam refactor:** T2 must leave every existing Shared Libraries test
  green with no test edits.
- **Live (T7), against a real Plex server reachable from the lab:**
  1. link via PIN on web; 2. import an owned server and a server shared from
  a second Plex account; 3. browse, search, detail on web, Apple and
  Android; 4. direct play on LAN; 5. forced transcode (low quality) on LAN;
  6. remote connection playback with and without an entitlement, capturing
  Plex's actual refusal to finalise `plex_remote_not_allowed`;
  7. seek/audio/subtitle change; 8. progress, Continue Watching, and
  write-back to a linked viewer's Plex history; 9. unlink/refresh/expired
  token behavior.
- Fast lane via the requested lane; land with `scripts/land`.

## 13. Review brief — questions for Fable

Fable reviews this plan before T1 starts and performs the adversarial code
review before each merge into the effort and before the effort lands on
`main`. Please answer:

1. **Architecture:** Is Plex-as-a-second-`SourceKind` behind the Shared
   Libraries viewer contract the right fit, versus a separate Plex
   namespace? Is the `SharedSource` trait at the right altitude, or should
   the receiver actor's playback calls be abstracted differently (e.g. only
   catalogue through the trait and a separate Plex producer kind for
   sessions)?
2. **Playback model:** Plex-produced delivery relayed by Cinema (§7.1)
   versus Cinema's own engine fed by Plex original bytes. Which fits the
   system better, given bandwidth, HDR/DV quality, and the entitlement
   exclusion?
3. **Synthetic identity (§3.3, §6.1):** are UUIDv5 `server_id`/`catalogue_epoch`
   and integer Plex keys sound, or is an id-mapping table needed up front?
4. **Account model (§4, §8):** admin-linked import token plus optional
   per-viewer links for write-back — right split? Any privacy concern with
   the session keepalive under the import token?
5. **Entitlement (§9):** is "Plex's answer decides, Cinema never routes
   around it" specified tightly enough?
6. **Anything missing** for cluster deployments (which node runs the
   adapter, failover of a live Plex session), budgets (connection and
   transcode concurrency), or the `REQ-PLEX-3` amendment.

## 14. Review findings and dispositions

_Empty until Fable's review is recorded._
