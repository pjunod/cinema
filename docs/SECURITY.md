# Security — what Cinema protects, and what it leaves to the network

> Companion to [OPERATIONS.md](OPERATIONS.md) (running it day to day) and
> [ARCHITECTURE.md](ARCHITECTURE.md) (how it's built and why) — this is the
> trust model: who can reach what, which classes of attack are handled
> in-process, and what Cinema deliberately hands to the reverse proxy in front
> of it.

Cinema is built for a home LAN: one binary, token auth and plain HTTP by
default, with optional native HTTPS. The server hardens what it owns — login,
credentials, query building, file-path resolution, subprocess arguments and
browser output.
Traffic crossing an untrusted network needs verified TLS, either the native
HTTPS listener with appropriate client trust or a TLS-terminating reverse
proxy. If you're about to expose the port to the internet, read [Non-goals](#non-goals--what-cinema-does-not-defend-against)
first: several protections you'd expect at that boundary are the proxy's job,
not Cinema's, by design.

Originally audited 2026-09-09 and reconciled against the code on 2026-12-18
(credential kinds, sharing, native HTTPS, Jellyfin and the remote-control
rendezvous). Where a claim below is exhaustive, the test that keeps it honest
is named inline. Source paths are given by crate: `plurx-core` (stores,
secrets, auth primitives), `plurxd-http` (routes and extractors),
`plurxd-media-core` (transcode and HLS), `plurxd` (startup and the web app).

## Shared libraries — private peer authority and local viewer authority

Shared libraries (see [the status page](features/SHARED-LIBRARIES-STATUS.md))
use a separate pinned-TLS peer listener. It does not expose the ordinary
administration or viewer API through Tailscale Serve. The supported deployment
contract is raw TCP Serve to the sharing-only loopback listener; real Tailscale,
Docker egress and two-home qualification remain open. The ordinary LAN service
keeps its own boundary.

Sharing management (`/api/v1/sharing/*`) is a local-owner surface: every route
requires an administrator login (`AdminUser`), never a scoped API key or a
sharing credential, and every response, including errors, is `no-store`.
Invitations are single-use and expire. An invitation can carry single-use
Tailscale device shares; the optional Tailscale API key that issues them is
sealed in the Store, never returned by any API, and its use is node-local.
Saving the sharing switch never depends on readiness: the switch is an explicit
choice, and the status page reports readiness as advice.

An exporting Source grants selected libraries to a recipient server. The
recipient separately assigns its own viewers. Matching account names do not
link accounts, and the Source does not impersonate a local user to produce
media. The Source trusts the authorized recipient administrator with the
granted bytes; this is access control, not copy prevention.

The recipient retains the peer credential and relays playback. Clients see
recipient URLs and opaque compound references, not a Source bearer, Source
filesystem path or numeric Local file identity. Outbound credentials and
cleanup capsules are purpose-bound ciphertext in the Store. Dialing requires
the approved endpoint's SPKI pin and certificate validity before sending a
credential; redirects, proxy inheritance and public-DNS fallback are refused.
Endpoint additions and pin changes require the authenticated manifest or an
explicit administrator confirmation. An address hint is not new identity
authority.

Playback has both durable authorization and physical resource ownership: Source
preparation retains its processes, descriptors and artifacts through actual
join, and recipient retirement retains its Source obligation until confirmed
End. A durable assignment, expired lease, missing actor or failed HTTP request
alone cannot prove media production stopped. Restore and clone handling disable
sharing and require re-pairing, so old database state cannot silently restore a
revoked relationship.

Within each cluster, non-owner forwarding uses a current member's signed
request bound to the target, method, path and body. It carries the exact
sharing principal and invocation identity, never the raw peer bearer or a
filesystem path. The owner independently checks current playback authority;
cleanup uses the retained original obligation. File-location observations are
bounded, signed metadata and cannot authorize producer creation. Actual ingress
closure receipts are also signed for the requesting member and exact request.
Neither a forwarded header nor a database-only owner change grants physical
ownership. See the [ingress custody design](features/SHARED-LIBRARIES-INGRESS-CUSTODY.md)
for registration, lost-reply and retirement boundaries.

The contract requires new Source and recipient delivery to stop within 30
seconds of revocation, excluding bytes a player already buffered. That is an
acceptance requirement, not yet a live-topology measurement; see the
[current status](features/SHARED-LIBRARIES-STATUS.md).

## Authentication — one token bar, no anonymous back doors

Passwords are hashed with **Argon2id** (`plurx-core/src/auth.rs`), so a leaked
database is not a leaked password. Login mints an opaque **256-bit random
token**; the database stores only its **SHA-256 hash**, so a database leak
never yields a usable token either. Every bearer credential travels through one
function, `token_from_parts`, which takes the first of three carriers:
`Authorization: Bearer <t>`, then `X-Api-Key: <t>` (the header the \*arr
applications already send), then `?token=<t>`. There is no cookie path. The
diagram shows the login-token case:

```
 request
   │
   ▼
 Authorization: Bearer <t>   ──or──   ?token=<t>      (an <img>/<video> tag
   │                                                   can't set a header, so
   │                                                   image + stream URLs
   ▼                                                   carry the token inline)
 SHA-256(t) ── lookup ──▶ tokens table ── miss ──▶ 401 Unauthorized
   │ hit
   ▼
 AuthUser(user)
   │
   ├─ handler requires admin?  ── no ──▶  run handler
   │                             yes
   ▼
 user.is_admin?  ── no ──▶  403 Forbidden
   │ yes
   ▼
 AdminUser(user) ──▶ run handler
```

The guards live in one place — the `AuthUser` / `AdminUser` / `ScopedKey`
extractors in `plurxd-http/src/http/extract.rs` — so a handler's argument list
*is* its access level; there is no imperative "check the token here" a handler
can forget. Admin status is re-read from the store on every request, so a
demotion takes effect on the account's next request without revoking anything.
Login also verifies an unknown username against a **dummy Argon2 hash**
(`plurxd-http/src/http/auth.rs`) so a wrong-user and a wrong-password response
take the same time — a timing side channel can't enumerate who has an account.
Login, setup, creation, and reset all reject encoded passwords above 1 KiB.
Argon2 creation and verification run on the blocking pool behind two active
slots, sixteen total admitted callers, and a two-second queue deadline; a
cancelled request keeps its active permit until the blocking hash actually
finishes.

Failed login verification is also bounded in process memory by independent
`(lowercase username, client IP)` and client-IP buckets. Five failures in ten
minutes are free, then the retry delay doubles from one second to a sixty-second
cap. Refused attempts do not extend it. There is deliberately no username-only
bucket, so a botnet cannot lock out one named account. Forwarding headers affect
this security key only when the socket peer is inside node-local
`server.trusted_proxies`; the server then walks `X-Forwarded-For` from the right
(every header line, last line first) and selects the first untrusted hop. The
default trusts no proxy.

The devices APIs disclose only an eight-hex digest prefix plus the client's
device label and timestamps, never a bearer or full digest. A prefix must match
exactly one token for that user, and deletion runs inside the same Begin/Store/
End cache-proof fence as logout. The current token is refused there so its
client-visible lifecycle stays owned by `/auth/logout`.

Sign Out attempts the authenticated server revocation for five seconds on web,
Apple, and Android, then clears the local bearer on every outcome. Each request
captures its origin, bearer, and credential generation, so its late completion
cannot borrow or erase a newer login. The login screen distinguishes confirmed
revocation from unconfirmed local cleanup without retaining the bearer. Only a
successful response or this endpoint's `401` counts as confirmation; a `403`
can be introduced by an intermediary while the bearer remains valid.

**Why `?token=` is not a step down.** It carries the same token as the header
and is checked identically; it exists only because browsers won't attach
headers to `<img>`/`<video>` requests. Treat a URL with `?token=` as a
credential — it grants exactly what the bearer does. The one exception runs the
other way: a personal access token (below) is refused in `?token=`, because a
URL ends up in histories, logs and shared links.

### Credential kinds

The prefix of a secret decides which store it is checked against, so a key and a
token never meet each other's table. Only a hash is persisted for any of them.

| Kind | Shape | What it is |
|---|---|---|
| Login token | 64 hex | A sign-in for a person on a device. Acts as that user. Slides out after **90 idle days** by default (Settings → Users → Sign-ins expire; adjustable, can be turned off), answering a typed `session_expired` 401 |
| Personal access token | `plt_` + 64 hex | A named, dated sign-in for a script or development session. See below |
| API key | `plx_` + 32 hex | A machine credential with scopes and no user. See [API keys](#api-keys--a-credential-for-machines-not-a-token-for-robots) |
| Playback handoff token | 64 hex, own table | One title for another local app (the Linux player). See below |
| Jellyfin compatibility login | 64 hex with a marker | Authenticates only `/jellyfin`. See [Jellyfin compatibility](#jellyfin-compatibility--mapped-artwork-and-one-title-media-links) |
| Application connection grant | opaque, own table | Curator household sign-in; cannot call Cinema routes. See below |
| Capabilities | opaque path segment | HLS session, offline lease, publication session, Live TV session. Each is its own section |

A login-shaped bearer authenticates for exactly one audience. A Jellyfin login or
a handoff token presented to the native API is simply unknown (401), exactly as a
token that was never minted.

**Personal access tokens** (`plt_`, Settings → Integrations → Access tokens) are
sign-ins with a name and an end date, for scripts and the `plurxd` command line.
They act as the account that made them, with that account's current role, and are
not an API-key scope. The rules that make a long-lived bearer acceptable:
a person mints tokens only for their own account (an administrator cannot mint
one that acts as someone else); minting and replacing a secret re-enter the
account password under the login throttle; a token cannot create another
credential, replace a secret, extend an end date or start a playback handoff
(403 `interactive_sign_in_required`); the end date defaults to 90 days, is at most
ten years, and "never" must be chosen explicitly; an account holds at most 50.
A token ends with its end date, its revocation, its account's deletion or any
password change (it stores a digest of the password hash it was minted under).
It is accepted only in the `Authorization` and `X-Api-Key` headers — never as
`?token=` and never by the Plex façade — and is never cached as an admin proof.

**Playback handoff.** A signed-in client mints a one-time code (120 seconds,
single use); another local app redeems the code alone for a token limited to
one file's decision, HLS, direct play, text subtitles, progress and client-log
reports. The token lives in its own table, so no native lookup (including an
older node during a rolling upgrade) can find it. It expires six hours after
redemption and ends with the token that minted it.

**Application connections (Curator household login).** An administrator can
register an application by exact HTTPS callback (`/api/v1/auth/cinema/callback`;
no query, fragment or userinfo). A person consents on Cinema's own origin, and
the application's backend exchanges a one-use, 120-second, S256-bound code plus
its client secret for an opaque grant (30 days). The scope is one fixed
household scope; a grant is not a Cinema bearer, introspection never returns
administrator authority, and disconnecting the application invalidates every
code and grant at once. The client secret is shown once and can be replaced.
Registration, secret replacement and consent are interactive-sign-in actions.

**The credential inventory.** `GET /api/v1/access-tokens` (administrator) lists
every credential that can call the API — personal access tokens, API keys, app
connections, outstanding node join tokens and every account's sign-ins — with
fingerprints only, never a secret or a full digest. Settings → Integrations →
Access tokens is its UI, and the per-account devices APIs remain as described
above.

**Revocation is cluster-wide.** Logout, device and token revocation, password
reset and deletion run inside the Begin/Store/End cache-revocation fence, so no
node keeps answering recovery reads from a cached admin proof of a credential
that is gone. A lost fence is a 503 to retry, never a silent success.

## Network priors — credential generations, never reusable user ids

Node-local network priors are keyed by a lowercase SHA-256 credential-generation
digest (domain `plurx/network-prior-user/v1`; inputs `user.id`, `user.created_at`
and the full Argon2 PHC hash), not by the reusable numeric user id.
Authentication captures it once, so an in-flight event cannot switch identities
after a reset or delete/recreate. Password reset, rehash and delete/recreate
start cold; an admin-role change preserves the generation. The digest never
appears in APIs, logs, metrics, telemetry or client diagnostics. A non-lookup
numeric id is kept beside each row only to enforce the 64-network bound; lookups
are scoped by the digest alone. Priors are node-local and never replicated.

## Offline media leases — one package, one narrow capability

The signed-in JSON API owns package creation, status, lease issue, and
deletion. Once a package is ready, the phone generates a 256-bit random lease
token and presents it over the authenticated package route. The server stores
only its SHA-256 hash. A lease opens only that package's HLS manifest,
segments, and selected subtitle; it cannot browse the library, call a JSON
API, read another title, or mint another lease.

Native background download frameworks cannot reliably attach the account
header to nested HLS requests, so the capability lives in the media path
(`/api/v1/offline/media/<lease>/master.m3u8`). The path is a bearer credential
with a rolling seven-day expiry; reads keep it alive, with renewal writes
persisted at most once a minute. A package accepts only one value, so a retry
cannot rotate a transfer in progress, and deletion or expiry removes it. HTTP
trace spans omit query strings and replace lease and live HLS session segments
with `[REDACTED]`.

Offline viewing is **not DRM**. Media on the phone is protected by the
platform application sandbox and device-at-rest controls, is kept out of
ordinary cloud backups, and is not exported to shared storage. Revoking a
user or login token prevents new server access but cannot erase bytes already
downloaded to a device. Uninstalling the app removes those local downloads;
a rooted or jailbroken device can read them.

## EPUB publication sessions — one revision, no account bearer

An EPUB is hostile archive and markup input, not trusted web UI. The signed-in
client opens it through `POST /api/v1/files/<id>/publication`; that request
checks the authenticated book request and exact file size/mtime, parses only
bounded OCF, package, and navigation metadata, then returns a random two-hour
sliding session. Publication markup receives URLs under:

```text
/api/v1/publication/<session>/<normalized resource>
```

The session can read only resources declared by that one EPUB manifest. It
cannot browse the library or call authenticated JSON routes, and a changed
source revision invalidates resource reads even before the session expires.
The owner may close it early; node-local storage is capped at 64 live
sessions. HTTP traces redact the session path just as they redact HLS and
offline-media capabilities.

Archive validation rejects unsafe or duplicate names, escaping links, encryption,
more than 20,000 entries, more than 1 GiB declared expanded data, a ratio above
1,000:1, package/navigation markup above 8 MiB, and any served child above
128 MiB. Resource responses use `nosniff`, no referrer, same-origin resource
policy, and a CSP that blocks scripts, connections, forms, frames, objects, base
changes and non-local images/fonts/media. Children decompress through a small
bounded channel with at most eight readers per node, so concurrent requests
cannot become concurrent whole-file allocations.

The web reader supplies the other half. Its iframe grants only
`allow-same-origin`: trusted Cinema code needs DOM inspection for pagination
and locators, but publication markup gets no script, form, popup, download, or
top-navigation grant. The resource CSP independently denies scripts and
connections. A deterministic hostile-EPUB browser test proves inline script
and event handlers stay inert, remote style/image/form targets make no probe
request, and the account bearer never appears in a publication URL. The two
locks are intentional—neither the sandbox nor the headers substitute for the
other.

Native phone/tablet readers load `?native-reader=1` in a `WKWebView`/Android
`WebView` and receive the account bearer through one native-to-JavaScript call,
so it is absent from the URL and web storage. Native navigation accepts only the
Cinema origin's root, bundled assets and publication resources; popups,
file/content access and mixed content are refused, and the bridge is outbound
only with a small event allowlist. Dismissal destroys the reader and releases
its publication session. Offline EPUBs remove network authority entirely: Apple
serves the stored book through `cinema-book://offline/` behind a content rule
list that blocks all HTTP(S) loads, and Android resolves every request from
app-private storage under a synthetic `https://offline.cinema.invalid` origin,
denying everything else locally. Neither offline surface receives a bearer.

## Cluster voter disks — outbound credentials are encrypted at rest

Passwords, login tokens, API keys, and offline lease capabilities are stored
as hashes, because Cinema only ever needs to *verify* them. Trakt is the
exception: Cinema must **replay** the upstream OAuth access and refresh tokens
to make outbound calls, so a hash is not an option. Stored in the clear, those
two columns would be copied into every voter database, raft WAL, snapshot, and
backup on a clustered install — and deleting the row afterwards cannot erase the
historical log entries.

So the bearer pair is **envelope-encrypted before it reaches the `Store`**.
`TraktAuth.access_token` and `.refresh_token` are `SealedSecret`, not `String`,
and outside `plurx-core` the only way to obtain one is to seal with the key —
so a caller cannot hand a store a string it invented. Inside the crate the type
alone is not the guarantee, because a pre-encryption row must still be readable
to be upgraded; there, the **durable write itself refuses** an unsealed value.
Raft carries ciphertext, key id, expiry, username, and sync metadata. A copied
voter disk is not enough to use a household's Trakt account.

The [shared-library foundation](features/SHARED-LIBRARIES-IMPLEMENTATION.md)
uses the same wrapping key for outbound peer credentials, pending claims,
rotations and upstream capabilities. Sharing AEAD binds secret purpose,
local server UUID and import UUID; ciphertext substitution across any of
those contexts fails. The startup census includes both Trakt and sharing,
including disabled imports. Missing or mismatched keys preserve whole-server
startup refusal. The isolated peer listener and shared playback described above
are implemented; topology and device qualification remain open.

| Property | How |
|---|---|
| Algorithm | XChaCha20-Poly1305, 24-byte random nonce per seal. Two seals of the same token differ, and voters need no nonce coordination |
| Envelope | `plxenc:v1:<key id>:<hex nonce‖ciphertext‖tag>` — the key id says which key opens it, and is a one-way function of that key |
| Binding | The row's `user_id` is authenticated additional data. Repointing a sealed row at another `user_id` makes it fail to open rather than handing one household member another's account |
| Key at rest | A 32-byte key in a mode-`0600` file beside `node.id` — `<data_dir>/credentials.key`, or `cluster.credential_key_file` / `PLURX_CREDENTIAL_KEY_FILE`. Node-local configuration, never a durable row, never replicated, and never returned by a settings or status API. Cluster admission is the one narrower transport exception: the admin-only token-issuance response wraps the key inside the opaque encrypted one-time token described below |
| Unwrapping | Only at the point of an outbound call, via `TraktAuth::reveal_access_token`. The cleartext is a `Secret`: `Debug`/`Display` redact, there is no `Serialize`, and it is zeroized on drop |
| Upgrade | A boot with cleartext rows seals them in place and logs the row count and key id — never the credential. Columns are sealed one at a time, so a boot killed mid-migration is finished by the next one instead of double-wrapping what already made it |
| Durable write | **Refusal.** Every backend funnels its bearer columns through one check that the value really is an envelope, so "a durable Trakt row holds ciphertext" is enforced at the write rather than assumed of each caller |
| SQLite→Hiqlite import | **Refusal.** Import is the one production path that does not go through a durable writer — it copies source columns straight into the target — so it audits the backup's credential columns *before* submitting any row, and refuses a backup whose bearer pair is not a parseable envelope. Checked up front because a half-imported database can be discarded and a committed raft entry on three voters cannot. The node-local key is not part of this boundary, so authenticated decryption remains the outbound-call check; startup separately refuses envelopes that name a different key. The remedy is the upgrade path: boot this build on the SQLite install so it seals the rows, then take a fresh backup. A structurally damaged envelope is refused with the cleartext, since replicating a credential nobody can open makes the source install's problem permanent rather than fixing it |
| Missing key | **Refusal.** A key file that is absent while sealed rows exist stops startup with the path it wants. Minting a replacement would lock the household out of Trakt with no error to search for; reading the rows as cleartext would undo the encryption. There is no third path — `open_trakt` returns an error for an unwrapped value, it never returns the value |
| Wrong key | **Refusal.** Startup compares the key ids the sealed rows name against the key it loaded, and stops naming both when they disagree — a database restored beside a replaced key file does not boot. A key that opens nothing is the missing-key failure in a disguise: it would reach `listening`, fail every Trakt call as "not linked", and leave no error to search for. Key ids are one-way functions of their keys, so the message names which key is wanted without narrowing a search for it. A row too damaged to name any key id is one bad row, not a verdict on the key file, so it fails at use instead of stopping the server |
| Key file mode | **Refusal.** A key file that is group- or world-readable is rejected on every load with `chmod 600` as the fix — including a key restored from a backup, copied to a second voter, or written by hand, which are exactly the ones that arrive mode `0644`. A key anyone on the box can read is not the node-local key this table promises |

Kept honest by `plurx-core cluster::tests` (sealing, idempotent re-boot,
missing key, wrong key, key-file mode), the `secrets` unit tests (tamper, wrong
key, cross-user reuse), `a_store_call_cannot_persist_an_unsealed_credential`, the
shared `store_contract` assertion that no durable row holds a cleartext bearer,
and `a_cleartext_trakt_row_is_refused_before_any_row_reaches_raft`, which imports
a legacy backup through three real voters and asserts nothing was committed.

Two limits stated plainly. The key sits beside the database, so this protects a
copied voter disk, a snapshot, and a backup — not an attacker who already has
read access to the whole data directory as the Cinema user. And every voter that
must open a credential needs the same key. The first voter creates it; a
cluster join token carries it with `secret_raft` and `secret_api` inside one
encrypted, single-use envelope. Raft and the redemption/finalization HTTP bodies never
carry the key or that envelope.

## Cluster admission — one bearer, one member, one use

The voter `/api/v1/cluster/join-tokens` endpoint and the learner
`/api/v1/cluster/learner-join-tokens` endpoint require an admin login token and
return a join token once. The joining node opens that token locally, then sends
only its SHA-256 digest to the matching narrow redeem/finalize endpoints. That
digest proves possession against the coordinator's stored digest without
putting the self-contained cluster secrets on the public HTTP wire. Requiring
a user login there would make a fresh node impossible to admit, while accepting
an admin token as a node credential would give it much broader authority than
it needs.

Voter tokens are `plxjoin:v1:<key>:<nonce+ciphertext+tag>`; learner tokens use
the wire-distinct `plxjoin:v2` prefix, AAD, payload, and endpoints.
XChaCha20-Poly1305
authenticates and hides cluster id · assigned Raft id · bootstrap addresses ·
expiry · schema/protocol versions · activation proof · Raft/API secrets · the
credential-wrapping key. The self-contained key makes this an opaque bearer,
not protection from its holder: anyone who steals the complete token can use
its authority until redemption or expiry. Encryption prevents casual payload
disclosure and tampering; single-use state and a short lifetime limit replay.

| Boundary | Rule and reason |
|---|---|
| Issuance | Admin-only, 10 minutes by default, clamped to 60–3,600 seconds. A typo must not mint a near-permanent cluster credential |
| Replicated record | SHA-256 token digest · expiry · assigned Raft id · state · admitted node id. The token and cluster secrets never enter replicated SQL |
| Redemption | The fresh node sends the token digest, assigned Raft id, compatibility versions, node id, and peer addresses — never the full token. The stored digest changes atomically from `issued` to `redeeming` and is reserved to one generated `node.id`. Another node gets `join_token_reserved` rather than sharing authority |
| Finalization | Only after Hiqlite reports the assigned Raft id in the token's committed role does state become `redeemed`: voter in the voter set, learner present but non-voting. Later redemption gets `join_token_reused`; an expired token gets `join_token_expired` |
| Local material | Put the token in an owner-only file named by `cluster.join_token_file`, never in TOML or a command transcript. Successful finalization deletes that file; interrupted startup retains it only to resume the same staged identity. Local membership stores its digest, so an unrelated or copied token file warns and is ignored rather than bricking a healthy voter |
| Public status | Node id · Raft id · role · reachability · last-seen and the existing replication projection. It omits token material, peer addresses, media paths, and library data |

A joining data directory must be fresh: the presence of `plurx.db` refuses the
join instead of overwriting an installation. Schema and auth-protocol versions
are checked against the existing cluster before the process enters membership.
The join path is LAN-only and contacts only addresses carried by the token; it
has no discovery service or cloud dependency.

All admitted nodes are trusted cluster principals. Voters and learners receive
the same Hiqlite Raft/API secrets because replication requires them, so a
learner host can reach private membership-mutation routes directly. Public API
role checks and the learner job matrix are safety boundaries against accidental
work, not a defence against a compromised cluster host. Protect learner hosts
and their data directories to the same standard as voters.

Removal is also fail-closed. It refuses the current leader, a change that would
leave fewer than two voters, and any target owning offline work. A replicated
path does not prove another node mounts the same bytes, so silently moving a
package would turn a membership operation into data loss.

## API keys — a credential for machines, not a token for robots

A login token **is a user**: it carries that user's privileges wholesale, and
an admin's token can read the TMDB, OMDb and Trakt secrets straight out of
`GET /api/v1/settings`. So the obvious way to let a neighbouring application
trigger a scan — "make it an admin account and give it a token" — also hands
that application every secret Cinema holds. That is the hole API keys close.

A key is deliberately **not** a user. It has no account, no `is_admin`, no
identity to attribute a watch state to; it has a list of scopes and nothing
else, and it cannot widen itself.

| Property | How |
|---|---|
| Presentation | `Authorization: Bearer plx_<32 hex>` or `X-Api-Key: plx_<32 hex>` — the `plx_` prefix routes verification to the key table instead of the token table, so a key and a token are never tried against each other's store |
| At rest | SHA-256 of the secret, same discipline as login tokens (`api_keys.key_hash`); the plaintext is shown **once**, in the create or replace response, and is unrecoverable afterwards |
| Scopes | `scan:trigger` · `status:read` · `playback:read`. A key holds exactly the scopes it was created with; the list is closed and matched by exact string. Unknown scopes are rejected at creation rather than stored, so a typo cannot produce a key that looks right and authorizes nothing |
| What each scope opens | `scan:trigger`: `POST /api/v1/scan` and the status of requests that key created. `status:read`: `GET /api/v1/scan/requests/{id}`. `playback:read`: `GET /api/v1/playback/devices` across every account — a device label, client family and decode-capability summary, no secrets (a signed-in user sees only their own) |
| Revocation | `disabled` (or delete) takes away every scope at once, checked in one place — a revocation that depends on each call site remembering to check is not a revocation |
| End date | Optional, at most ten years, stored beside the key. A key past it answers the same 401 as a revoked one |
| Maintenance | Rename, re-scope, disable, re-date, or replace the secret (`PATCH /keys/{id}`, `POST /keys/{id}/replace`); a replaced secret stops working in the same write |
| Audit | Successful checks refresh `last_used_at` when it is more than 60 seconds old; the activity signal remains useful without a Raft write per request. Changes are logged under the `plurxd::integrate` target |
| Management | admin only — `/api/v1/keys`. Creating a key or replacing a secret needs an interactive sign-in, so neither a key nor a personal access token can mint another credential |

**Two credential kinds, two doors**, and the wall runs in both directions. A
login token does not open a key-scoped route: if it did, "Curator can trigger
scans" would still be satisfiable by handing over an admin token, and the
narrow credential would buy nothing. A key does not open a user route: there
is no "who" behind it, and inventing one would be worse than refusing. Only
the three routes above take a key; `/api/v1/coming-soon` and
`/api/v1/monarr/status` call *out* to Curator and hold Curator's key
server-side, so a Cinema key does not open them.

Kept honest by
`plurxd-http http::tests::a_key_cannot_read_the_settings_that_hold_every_secret`,
which asserts a scan key gets 401/403 from `/settings`, `/users` and `/me` —
and by `only_an_admin_manages_keys`, which asserts a key cannot mint another.

## Jellyfin compatibility — mapped artwork and one-title media links

Two parts of the `/jellyfin` surface answer without a login, both approved by
the operator on 2026-10-03 and both off whenever *Allow Jellyfin clients* (Settings → Integrations) is off:

- **Mapped artwork.** Posters and backdrops of mapped movie/TV items are served
  to anyone who has the artwork URL. The item's random wire ID limits
  enumeration but is not access control. There is no listing route, no user
  avatar, no arbitrary path or size: widths quantize to the existing
  derivative set, a miss enqueues bounded deduplicated work for the existing
  artwork owner, and each client (an IPv4 address or an IPv6 /64) admits at
  most 20 misses a minute from a fixed 4,096-entry table that refuses rather
  than evicts. Warm images do no work and are not counted.
- **One-title media links.** A direct-play negotiation, made with a login,
  returns one 256-bit secret as the source `ETag`. It is the token of a native
  one-file grant (only its SHA-256 is stored) for that title and that play.
  It expires within 24 hours of the negotiation, and new requests stop
  working on `Stop`, on replacement by a newer play, when the switch is saved
  off, or when its login is revoked or idle-expires (each request
  re-authenticates that login's digest, which also counts as activity). A
  response already streaming finishes. The native open-in grant route
  refuses it. It opens only that item's direct bytes. Treat a URL carrying it as
  a credential for one title for at most a day; it grants nothing else.

Streams for HLS and every subtitle still require the compatibility login on
each request. Because Jellyfin for Android TV sends no header on media, HLS or
subtitle requests, the URLs the facade returns (`TranscodingUrl`,
`DirectStreamUrl`, subtitle `DeliveryUrl`, and every child URI in a manifest)
carry that login as `ApiKey`, exactly as Jellyfin's own do. The value is only
ever the compatibility login the same request presented, returned only to that
authenticated caller, and request logs omit the query. Treat such a URL as that
login: it reaches `/jellyfin` until sign-out, revocation or idle expiry, and
nothing else. A per-play capability would be tighter and remains open hardening.

A compatibility login is not a native bearer. The token Infuse or Jellyfin
Android TV receives authenticates only `/jellyfin`; the native API, the Plex
facade and the cached admin proof all refuse it, so a token copied off a shared
TV cannot reach settings or mint keys. It still appears in the account's device
list, where it can be revoked. Signing out of the facade revokes the token
before any media cleanup, so a busy release cannot leave it valid.

The facade also answers on Jellyfin's standard port (`server.jellyfin_port`,
default 8096) on the main listener's address, so a client given only a host
connects. Every request there is mapped under `/jellyfin` before routing:
nothing native, no web app and no Plex route is reachable on it, and while the
switch is off it answers a JSON 404 to everything. Set `jellyfin_port = 0` to
close that listener.

## Live TV capabilities — one tuner, one URL, no account bearer

A live session is not a library read, and its URLs end up in places library
URLs do not: a player's network panel, a `<video>` element's `src`, a Media3
log. So a Live TV session is a capability in exactly the sense the offline and
EPUB sections use, with the tuner as the thing being protected.

- **Starting a channel is an authenticated, ordinary request.** The account
  bearer is required to list the lineup and to POST a session, and configuring
  the device or flipping `live_tv.enabled` additionally requires administrator
  access and an exact settings generation.
- **Reading the stream is not.** The playlist, its segments, the status poll,
  the keepalive, and the release all authenticate with the opaque capability
  and nothing else. No account bearer travels on those routes, which is what
  makes a leaked live URL worth one live session — it cannot read a library,
  write progress, mint a key, or reach an account.
- **A capability is bound, not just random.** It carries the node that issued
  it and the settings generation it was issued under. It is refused by any
  other node, and by the same node after the generation moves — so a
  reconfiguration or a change of owner invalidates outstanding capabilities
  rather than leaving them addressing a device that is no longer the device.
- **Relay between voters is signed, and bounded.** When a non-owner serves a
  live resource it fetches it over the authenticated internal cluster API; the
  owner's responses — playlists included — are authenticated, and every
  relayed read is size-bounded. A voter cannot be talked into streaming an
  arbitrary URL by asking it nicely.
- **The device is pinned to an address, not to a name.** Only the configured
  private IPv4 is contacted (port 80 for `discover.json`, 5004 for the stream);
  loopback and public addresses are refused. The hostname the device advertises
  is never followed. From the advertised `LineupURL` only the port is taken,
  only if it is 80 or 5004, and only for the exact path `/lineup.json`; userinfo,
  query, fragment, another scheme, path or port, or more than 2048 bytes is
  refused. Redirects are refused, no proxy is honoured, and documents are
  bounded, so a compromised tuner cannot redirect the server or exhaust it.
- **The lineup is sanitized before it is stored or rendered.** Channel names and
  numbers come from the device, which is untrusted input; they are sanitized on
  the way in, and a DRM marker that is missing, unknown, or null fails
  *closed* — the channel is treated as protected rather than as playable.
- **Transport logs carry no capability.** Live TV diagnostics are redacted, so a
  log shipped for support does not hand over a live session.
- **The programme guide is the one outbound internet call, and it is opt-in.**
  Until an administrator selects a source, Cinema makes no off-LAN request for
  Live TV. With `live_tv.guide_source = hdhomerun`, only the **owner node**
  reads `DeviceAuth` from the device's own `discover.json` at each refresh, sends
  it to an allowlisted host (`api.hdhomerun.com` or `my.hdhomerun.com`, `https`,
  443, no userinfo, redirects refused) and forgets it: never stored, logged,
  relayed to another node or returned by an API. With `xmltv` the only host
  contacted is the administrator's `http`/`https` URL (no userinfo, at most
  1 KiB). Documents are bounded at 4 MiB (again after gzip inflation), every
  string is length-capped, parsing runs off the async executor, and refreshes
  share one slot and a 25-second deadline with generation fences against stale
  publication.
- **Programme artwork is passed through, never fetched.** A guide's image URLs
  are handed to clients as `https` links after validation; the server does not
  retrieve them, so the guide adds no image-proxy surface and no new artwork
  allowlist host.

**Not defended against.** A capability holder on the LAN can watch the channel
for the life of that session; the boundary here is between "a live stream" and
"an account", not between two people who both have the URL. And Cinema cannot
stop another HDHomeRun client on the network from taking a tuner out from under
it — the device arbitrates its own hardware, and a `503` is the honest report.

## Who can reach what

Every route sits in one of three tiers. The public tier is small and holds no
user data; everything that touches a library or a file requires a signed-in
user; management and diagnostics require admin.

| Surface | Bar | What it exposes, and why it sits here |
|---|---|---|
| `/healthz` · `/readyz` | none | liveness/readiness for the proxy and orchestrators; no data |
| `/metrics` | none | Prometheus counters and gauges — version, uptime, active-stream/user/library counts, plus offline state/bytes/timing/quality/failure totals with fixed labels. It exposes no user, title, file, package, recipe, or device label; counts still reveal deployment shape, so firewall it to your scrape host if that shape is sensitive |
| `/server` | none | setup-required flag + feature flags, so the web app can pick first-run vs login before anyone has a token |
| `/manifest.webmanifest` · `/icons/*` · `/assets/hls.min.js` | none | static PWA assets |
| `/download/plurx-android.apk` | none | the client app *binary*, not user data — and a TV's Downloader/browser can't attach a token. Intentional; see [CLIENTS.md](CLIENTS.md) |
| Plex `/identity`, root capabilities | none | server discovery, so a Plex/Kodi/HA client can find Cinema *before* it authenticates |
| Browse · playback (`/files/{id}/*`) · images · watch progress · `/client-log` | signed-in user | your library, your streams, your progress — a valid token maps to a user |
| Offline package JSON routes | signed-in owner | package creation, status, lease issue, and deletion are scoped to the user that created the package |
| `/offline/media/{lease}/*` | package lease | only the prepared HLS package named by the hashed, expiring capability; native background transfer cannot attach the account header to nested media reads |
| Users · library & settings mutations · `/system` · `/system/logs` · Trakt link · stop-session · sharing and cluster administration | admin | management and diagnostics — `AdminUser` is a token whose user carries `is_admin` |
| Credential management (`/keys`, `/access-tokens`, `/delegation/clients`) · personal tokens (`/me/access-tokens`) | admin · own account | issuing a credential is a management action; using one is not (above) |
| `/delegation/info` | none | consent metadata for a registered application; no secret |
| `/delegation/exchange` · `/introspect` · `/revoke` | application client secret | a confidential backend, never a browser |
| `/api/remote/v1/*` | native bearer or pairing proof | the optional companion rendezvous (below) |
| `/jellyfin/*` (also port 8096) | Jellyfin compatibility login | only while *Allow Jellyfin clients* is on |
| `/scan` · `/scan/requests/{id}` · `/playback/devices` | scoped key (`playback/devices` also any user) | the only routes that accept an API key |
| Plex façade (`/library/*`, `/:/timeline`, …) | signed-in user | media bytes, metadata, and watch-state writes — requires a valid `X-Plex-Token` (a native login token) since 2026-07-23 |

**The Plex façade is a full mirror, not a side door.** It once served a
*tokenless* request as the admin ("unclaimed LAN server" convenience), which
made `GET /library/parts/...` an unauthenticated download of any file and
`/:/timeline` an unauthenticated watch-state write. That fallback is gone:
missing or unknown token → 401, the same bar as the native API. Only discovery
(`identity`, root) stays public, because a client must reach it to learn where
to send its token. Kept honest by
`plurxd-http http::tests::plex_facade_requires_a_valid_token`.

## Injection surfaces — audited, with the guard named

| Class | Status | The guard |
|---|---|---|
| SQL injection | safe | every request value is a bound parameter; `format!` builds query strings from compile-time constants only |
| Path traversal | safe | request→path is `file_name()`-collapsed and exact-matched, or an allow-listed segment name, or a numeric DB id |
| Subprocess / arg injection | safe | ffmpeg/ffprobe run as argument vectors (no shell); request-derived args are numeric and range-clamped; Live TV restores only a small loader/GPU environment allowlist |
| Browser XSS | safe | all data into HTML is escaped; inline handlers get the two-layer `esc(JSON.stringify())` |

**SQL — parameters, never string-built values.** Request-derived values go in
as bound `?N` parameters throughout `plurx-core/src/store/sqlite/`. The
`format!`-assembled query text interpolates only constants: fixed column lists
and an `ORDER BY` fragment chosen by an `ItemSort` enum `match`, never a raw
sort string. Free-text search is tokenized on non-alphanumeric boundaries — so
tokens are alphanumeric — then passed to FTS5 as a **bound** `MATCH`
parameter, so neither SQL nor an FTS operator can break out.

**Paths — a request never names a file directly.** The only endpoint that maps
a request string onto a path is artwork, and it collapses the input with
`Path::file_name()` and rejects it unless it exactly equals the original
(`plurxd-http/src/http/images.rs`) — `../x`, `/etc/passwd`, and `a/b` all fail. HLS
segment names are allow-listed by `is_safe_segment` to `init.mp4` or
`seg<digits>.{ts,m4s}` (`plurxd-media-core`, `is_safe_segment`), and the session directory
comes from the in-memory session map, not the URL. Everything under
`/files/{id}` and the Plex `/library/parts/...` mirror resolves its path from
the database by **numeric id** — scanner-populated, never user-supplied. Kept
honest by `plurxd-media-core transcode::tests::safe_segment_names`.

**Subprocess — vectors, not a shell, and every number clamped.** ffmpeg and
ffprobe are always spawned as argument vectors; there is no `sh -c` in the
tree, so classic shell injection has no surface. The request-derived arguments
are numeric and bounded before they reach the command: transcode height is
clamped to a bounded range (`hls/create.rs`), start offset is `max(0.0)` formatted `{:.3}`,
the audio-track index is `max(0)` and only ever embedded mid-token as
`{input}:a:{i}?`, and a manual A/V sync offset is `clamp(-15_000, 15_000)` ms
(`stream.rs`). None can present to ffmpeg as a standalone `-option`. The binary
names themselves come from operator-set env vars, not from any request. Short
startup and decoder-identity probes additionally cap retained output and wall
time, reap their child process group after normal leader exit, timeout, or
cancellation, and refuse decoder artifacts above 512 MiB both from open-handle
metadata and from the counted hash stream, or hashing beyond ten seconds.

## The browser client — output escaping

The web app is one file that builds HTML with template strings and assigns
them to `innerHTML`, so output escaping is the whole game. `esc()`
escapes `& < > " '` — **both** quote characters,
because inline `on*` handlers are single-quoted and an unescaped apostrophe in
interpolated data would close the attribute early. Strings handed to an inline
handler get two layers, `esc(JSON.stringify(x))`: `JSON.stringify` makes a
valid JS string literal, `esc` makes it safe inside the HTML attribute. Every
free-text field the server can influence — titles, overviews, filenames,
usernames, error text, track labels — is `esc()`'d, and image URLs
interpolated into `src`/`style` are too.

**The scar.** A movie titled *Daniel Sloss: Can't* would not play in any
browser: the raw apostrophe closed the single-quoted `onclick` attribute.
`JSON.stringify` had escaped the JS layer but not the HTML layer, and `esc()` did
not yet cover `'`. A string in an inline handler needs both layers, always.

## Windows filesystem and subprocess boundary

Windows keeps the same capability-first intent with different kernel tools.
Cinema opens each path component relative to an already-held parent using
`NtCreateFile`, asks to observe rather than follow reparse points, and refuses
symlinks, junctions, and mount-point traversal. File identity is the volume
serial plus the complete 128-bit `FileIdInfo` identifier. Mutable managed roots
must be NTFS or ReFS; libraries remain read-only and may live on SMB or another
filesystem.

The one deliberate platform difference is stock ffmpeg input handoff. Unix
passes held descriptors; stock Windows ffmpeg has no equivalent pathname-free,
seekable interface. Windows therefore keeps the validated source handle open,
resolves its canonical DOS path, reopens that path without following a reparse
point immediately before spawn, and requires the exact file identity to match.
There remains a narrow pathname race after that final check and before ffmpeg's
own open. Do not describe Windows input handoff as descriptor-equivalent.

Scratch claims require the current process to own the directory and replace
its inherited ACL with a protected owner-and-SYSTEM full-control ACL, so
transcode scratch cannot be a shared or hand-managed library directory. Other
data/cache roots keep their operator-provided NTFS ACLs; do not grant ordinary
users write access. A sharing violation during cleanup means "still in use" and
is retried by a later sweep. Every ffmpeg/ffprobe child joins a kill-on-close
Job Object while suspended, before it can execute; Ctrl-C and service stop share
one graceful cancellation path, with the job as the final backstop.

<a id="transport--public-http-internal-cluster-tls"></a>

## Transport — optional public HTTPS and separate internal cluster TLS

The public HTTP/API listener remains available on its existing port. Optional
native HTTPS serves the identical authorized router on a separate port
(default `32443`), disabled by default and activated at restart. While it is
active, plaintext requests for the web app and API get a temporary `307` to the
HTTPS address; health, discovery, cluster RPC and compatibility traffic keep
their HTTP paths. It adds no HSTS, and the Android client's cleartext permission
remains: enabling HTTPS does not force clients onto it.

Node-local HTTPS intent is admin-only, guarded by node identity and persistent
revision, and never replicated. Generated self-signed identity is retained
across restart and off/on in a private bundle; supplied chain/key paths are
server-side files loaded at startup. Generated identities never silently rotate
or renew. The public-certificate download derives only CERTIFICATE blocks from
the active loaded chain, not the managed bundle or subsequently changed file.
Verify its fingerprint and establish client trust explicitly; Apple clients
remember a self-signed identity the user selected. A displayed URL or downloaded
chain is not trust qualification. Browser/native and physical playback
acceptance remain open in [the HTTPS ledger](server/HTTPS-BUILD.md).
The [operations guide](OPERATIONS.md#optional-https-and-persistent-identity)
covers permissions, explicit replacement, env overrides and recovery.

Hiqlite's Raft and internal cluster-API listeners use automatic rustls TLS and
their separate shared secrets. They may bind a reachable LAN address for voter
membership; startup refuses any public cleartext form of either listener. Those
internal listeners do not make the public API or the join redemption URL HTTPS.
Peer addresses are internal membership data and are omitted from the public
node-status payload. The automatic certificates encrypt traffic but are
self-signed and accepted without certificate verification; the shared secrets,
not a certificate authority, authenticate membership requests.

The read-only activity snapshot is the narrow application-level peer call. An
explicit per-node `artwork_url` origin is retained behind membership (never
projected in public status), and requests to
`/_internal/v1/activity-snapshot` carry a 30-second Ed25519 proof from the
calling node's owner-only private key. Only the public key is replicated. The
proof names the current sender and intended target; the receiver verifies that
key and also requires both ends to remain committed, non-removed voters. A
removed machine therefore cannot use retained cluster-wide secrets to
impersonate a survivor. Calls refuse redirects and validate the returned node
identity. They never forward a login, admin, Plex, scoped API-key bearer, or
HLS session capability. Missing, stale, cross-target, removed-sender, or
invalid proofs receive 401. The producer enforces the same exact 256 KiB JSON
budget as the consumer and returns only node identity and bounded
active-delivery fields: no media paths, peer addresses, credentials, library
rows, or settings.

Artwork recovery predates that activity route and keeps its v4 shared-HMAC wire
during rolling upgrades; the activity key is not substituted into it without a
negotiated protocol transition.

Over plain HTTP the bearer token crosses the wire in the clear, so on an
untrusted segment a passive listener can lift it and gain the holder's access.
Use verified native HTTPS or a TLS-terminating reverse proxy for that traffic.
A reverse proxy also supplies perimeter controls such as request rate limiting
that encryption alone does not provide. Deploy recipes:
[deploy/README.md](../deploy/README.md).

Cluster admission narrows that exposure but does not erase it. The
redeem/finalize bodies carry only the join-token digest, never its embedded
secrets. The admin issuance response still returns the complete bearer once,
so mint it over a trusted LAN or verified HTTPS URL and put it directly
into the owner-only file.

## Non-goals — what Cinema does not defend against

Listing these is the point, not an apology — an honest boundary is what makes
the protections above believable. Cinema does **not**:

- **Encrypt every service or install client trust.** Health, discovery,
  cluster RPC and compatibility traffic keep their HTTP paths while HTTPS is
  active. There is no HSTS, public CA certificate or automatic browser trust;
  Hiqlite and sharing TLS identities do not confer public trust.
- **Authenticate cluster peers with a certificate authority.** Hiqlite's
  automatic self-signed certificates are accepted without verification. The
  shared Raft/API secrets authenticate requests, but an active LAN attacker who
  can impersonate an internal listener can capture those bearer secrets. Keep
  the cluster listeners on a trusted network; this milestone does not deliver
  managed peer certificates or pinning.
- **Rate-limit cluster admission, or fully stop a distributed guesser.** Login
  has the in-process throttle described above, keyed by client IP (so it is only
  as good as `server.trusted_proxies` makes that IP), and it never locks a named
  account. The voter and learner join endpoints have no throttle: they accept
  only a 256-bit token digest already in replicated state, but an invalid
  attempt still costs one leader lookup. If either surface is reachable from an
  untrusted network, rate-limit at the proxy.
- **Recover a forgotten last-admin password from the console.** The legacy
  `plurxd reset-password` sidecar Store writer is refused because it cannot
  invalidate cache-only admin proofs inside every running daemon. A
  still-authenticated admin can reset other accounts; last-admin recovery needs
  a future authenticated daemon-owned local control path. Direct database edits
  are not a supported substitute.
- **Authenticate `/metrics` or the APK download.** Both are public by design
  (a scrape endpoint and a client binary). `/metrics` leaks deployment shape,
  not user data; firewall it if that matters to you.
- **Encrypt media at rest.** Files live on disk as-is; Cinema assumes the host
  filesystem is the security boundary for the media itself.
- **OS-sandbox ffmpeg.** The transcoder runs with the server's privileges. Live
  TV clears inherited environment variables and unnecessary standard
  descriptors, but this is containment hygiene rather than a syscall,
  namespace, or user boundary. Inputs
  are scanner-discovered files under admin-configured roots, not arbitrary
  uploads, so the exposure is the media you chose to host — but run Cinema as a
  low-privilege user regardless.
- **Protect a stolen token.** Auth is a bearer token, not a cookie, so
  cross-site request forgery is not the exposure — but a token that leaks
  (shared URL with `?token=`, cleartext HTTP, a compromised client) is full
  access until it's revoked or ends (idle sign-out, a personal access token's
  end date). Rotate by signing out or revoking it in Settings → Integrations;
  an admin password reset revokes that user's sign-ins and personal tokens.

## How this document stays honest

The trust model is enforced by tests, and the tests are named here so a reader
knows the guarantee is checked, not asserted:

- **Access tiers** — `plex_facade_requires_a_valid_token`,
  `client_log_requires_auth_and_accepts_reports`, `system_info_is_admin_only`,
  and `logs_endpoint_is_admin_only` (`plurxd-http/src/http/tests.rs`) assert the
  public/user/admin boundaries above hold at the router.
- **Path safety** — `safe_segment_names` (`plurxd-media-core`) pins
  the HLS segment allow-list.
- **Credential handling** — the `auth` tests (`plurx-core/src/auth.rs`) assert
  passwords hash as Argon2id and tokens hash stably to a stored form.
- **Cluster admission** — `cluster::membership::tests` pins opaque token
  round-trip, tamper rejection, and stable error codes; the migration test
  `daemon_join_refuses_occupied_and_expired_targets_then_resumes_finalization`
  drives the production token-file and HTTP join path; and
  `plurx-cluster-check membership` drives expiry, reuse, 1→3 voter growth,
  tombstone preservation, offline-work refusal, 3→2 removal, readable status
  during quorum loss, and quorum-loss refusal through real processes.

Per the project rule, **security-relevant behavior and this doc change in the
same commit**. Dates here are absolute ("since 2026-07-23"), so a stale line is
a visible one.
