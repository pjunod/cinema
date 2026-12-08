# Plex source connector: measured findings

**Status:** measurements, kept current as captures land.

Moved from [PLEX-SOURCE-CONNECTOR-PLAN.md](PLEX-SOURCE-CONNECTOR-PLAN.md) §14,
which links here. A section number (§) in the Settles column is the plan's
unless it names another document. F16-F19 (T3b) are in
[PLEX-SOURCE-CONNECTOR-PLAYBACK.md](PLEX-SOURCE-CONNECTOR-PLAYBACK.md) §2.

## T0 findings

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

## T6 findings: Plex's watched state (2026-12-08)

Captured on the disposable spike server with shared viewer B's server token
(owner-approved). Scrubbed fixtures: `crates/plurx-plex/tests/fixtures/pms/t4d-*-Bs.*`.
They settle the rule in
[PLEX-SOURCE-CONNECTOR-WATCHED-STATE.md](PLEX-SOURCE-CONNECTOR-WATCHED-STATE.md)
(Fable's T6 design consult, section A).

| # | Question | Observed | Settles |
|---|---|---|---|
| F20 | View fields | `viewOffset` in ms, `lastViewedAt` in Unix seconds; `viewCount` is absent, not 0, when unwatched. A 30 % stopped timeline sets `viewOffset` and `lastViewedAt` and no `viewCount`. | A missing count reads as 0. `lastViewedAt` cannot tell a partial stop from a view. |
| F21 | Scrobble | `/:/scrobble?key=..&identifier=com.plexapp.plugins.library` → 200, empty body. It sets `viewCount` 1, clears `viewOffset` and updates `lastViewedAt`. | Any 2xx is done; the body is never read. |
| F22 | Repeat and unscrobble | A second scrobble increments `viewCount` (1 → 2). `/:/unscrobble` → 200, empty body, and clears `viewCount`, `viewOffset` and `lastViewedAt` entirely. | A mark is never sent blind: Cinema reads the count first. Unwatching a resume point alone would erase it, so it sends nothing. |
| F23 | Double count | A 97 % stopped timeline auto-scrobbles (`viewCount` 1; the timeline answers `complete`); T4d's explicit End scrobble then made it 2. | End compares the count with the Start's baseline and sends nothing once it rose. |
| F24 | Unknown key | A scrobble on a key the token cannot see → 404 with an HTML body. | Counted `refused`, never parsed. |
