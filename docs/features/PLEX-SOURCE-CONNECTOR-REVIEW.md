# Plex source connector: review log

**Status:** open — Fable re-review r3 approve-with-changes; every finding dispositioned below; owner decision D3 settled PF-25.
**Updated:** 2026-12-03 · **Owner:** Claude (effort `E-F9EFF0DDC0`) · **Plan:** [PLEX-SOURCE-CONNECTOR-PLAN.md](PLEX-SOURCE-CONNECTOR-PLAN.md)

## Round 1 — revision 1

Fable reviewed revision 1 (83dbacf86): **rework** (§3.2, §3.3, §7, §8, §9,
§11); T1 may start.

| ID | Sev | Finding | Disposition |
|---|---|---|---|
| PF-1 | blocking | Playback trait at wrong altitude; T2 not a pure refactor (sealed capsules, durable upstream rows, orphan semantics) | Accepted: §3.3 `Upstream` enum, capsule v2, Plex End confirmation, new tests, fallback producer kind |
| PF-2 | blocking | Clients strictly validate Start/control/status; plan never said who produces them | Accepted: §7.3, B is control authority; T3b field table tested against all three validators |
| PF-3 | blocking | Plex HLS shape unverified; TS/fMP4 deferred | Accepted: T0 spike gates T2+; unknown tags refused (§7.3) |
| PF-4 | blocking | Account model is itself one login among many | Owner decided D1 (§2.1): owned servers play under the admin's account, shared servers need the viewer's own link |
| PF-5 | blocking | Direct play bypassed Plex's decision | Accepted: §7.2 decision gates every start; test asserts it |
| PF-6 | important | Cinema on Plex's LAN masks remote viewers | Owner decided D2 (§2.1): forward the viewer's address; refuse masked remote viewers if Plex ignores it |
| PF-7 | important | Account in epoch orphans history; renumbered DB misattaches | Accepted: §6.1 library-identity epoch from T0 |
| PF-8 | important | No durable item cache; art hash irreversible | Accepted: §6.2 live scope proof; §6.3 reconstructible art token |
| PF-9 | important | Import-token timeline likely moves the admin's Plex history | Accepted: T0 measures; §8 documents per D1, never hides sessions |
| PF-10 | important | Synthetic Cinema columns + old binaries could dial Plex rows | Accepted: §3.4 side table, typed `ImportKind`, schema floor |
| PF-11 | important | Hidden dependency on `SHARING_ENABLED` | Accepted: §11 per-kind switch |
| PF-12 | important | Plain-HTTP/LAN identity spoofing could leak the token | Accepted: §5 HTTPS only, address filters, tokenless probes |
| PF-13 | important | Per-user route is new surface; broad tokens | Accepted: §4.2 caps, AAD, cascade, self-only use, restore disable |
| PF-14 | important | No cluster/budget section | Accepted: §11 |
| PF-15 | important | Missing T0, Start task, copy, merge-policy items, overlap | Accepted: §12 |
| PF-16 | nit | plex.tv client in `plurx-core` | Accepted: `crates/plurx-plex` |
| PF-17 | nit | `plex_library_unshared` on item 403/404 | Accepted: keyed on section list (§10) |

## Round 3 — revision 3 (ab51e1a56)

Fable re-reviewed revision 3: **approve-with-changes**. T2 may start once
PF-18 and PF-19 are in §3.3 (done in revision 4); T3b and T4 wait for
PF-20..PF-24 (written into revision 4). Of the round-1 findings, PF-3, 5, 8,
10, 12, 13, 15, 16 and 17 were confirmed resolved; PF-1, 2, 4, 6, 7, 9, 11
and 14 were partial and are carried by the rows below.

| ID | Sev | Finding | Disposition |
|---|---|---|---|
| PF-18 | blocking (T2) | Two capsules, both v1-checked; "v2 with a kind tag" ambiguous; fields unnamed; dispatch sealing order unstated | Accepted: §3.3 Capsules — Cinema stays byte-identical v1; Plex v2 tagged `upstream`; fields enumerated; dispatch sealed before the decision |
| PF-19 | blocking (T2) | Seam named no call sites; receipts (`SourceEndReceipt`, `SourceStatusReceipt`, `SourcePeerResource` length, `ReceivedStart`) unaddressed | Accepted: §3.3 Boundary — pseudo-Source at the Source exchange, operation table |
| PF-20 | blocking (T3b) | Forwarding private viewer addresses can mask remote viewers; capture point and cluster carriage unspecified | Accepted: §9 Viewer address — global only, every request, subnet rule for local, trusted-proxy XFF, sealed with the dispatch |
| PF-21 | important | Shared-server catalogue read with the admin's token can show sections the viewer's account cannot see | Accepted: §6.2 — intersect with the viewer token's sections |
| PF-22 | important | Control and status envelopes unspecified | Accepted: §7.3 — field tables for Start, `ControlResponseV1`, `SharedVodStatus` in T3b; B's timeline clock; lease stop |
| PF-23 | important | Epoch rotation detected only at refresh; record owner unclear | Accepted: §6.1 — checked on every Libraries/Item read; suspend and retire; T3a owns the record |
| PF-24 | important | Offset stubs could break backward seek; HEVC in TS; master filtering | Accepted: §7.3 — offset 0, H.264/AAC TS targets, generated master, validator on every output; F12 measured |
| PF-25 | important | Owned servers pool every viewer's progress in the admin's Plex history | Accepted: §8 — `viewOffset` and explicit scrobble only for the viewer's own link; owner decision D3 (§2.1) plays linked viewers under their own account on owned servers; F15 measured |
| PF-26 | important | Make-before-break successors vs "one at a time" | Accepted: §7.3 Concurrency — F13 measured two concurrent transcodes; budget 2 per viewer session |
| PF-27 | nit | Citation paths; F11 note; viewer-resource TTL | Accepted: paths corrected in §7.3 and T3b; F11 is measured; 60 s TTL in §6.2 |
| PF-11 (r3) | partial | Missing `SHARING_ENABLED` sites: `shared_receiver_ingress.rs` 244, `shared_library.rs` 50/721/1154/1190 | Accepted: T2's inventory covers them under the per-kind switch (§11) |

## T2 design consult (2026-12-04)

The plan left one choice to T2's inventory: run Plex playback through the
Cinema receiver actor, or use the fallback (a separate Plex producer). Fable
recommended the **fallback**, and plan revision 5 adopts it.

Fable's decisive reason is that PF-19's crate-private receipt constructors
would let in-crate code create a `SourceEndReceipt` with no physical End.
"Confirmed by expiry" would then weaken the invariants guarded by
`receiver_orphan_sweeper_never_retires_without_end_receipt` and
`sharing_receiver_end_never_acknowledges_retired_metadata_without_physical_receipt`.
Fable withdrew its r3 PF-19 position. The receiver actor's state is also
Source-shaped throughout, and an abandoned Plex transcode expires within
about 3 minutes (F11).

| ID | Disposition |
|---|---|
| PF-18 | Superseded. There is no capsule v2. The `sharing_plex_sessions` row is written in the activation transaction, before the decision, and holds no token (§3.3). |
| PF-19 | Superseded. The boundary is the client wire types, and no Cinema receipt gains a constructor (§3.3). |
| PF-23 | Unchanged: `SCOPE`'s epoch equality fences Plex writes. |
| PF-26 | Make-before-break moves into the Plex actor. |
| PF-11 (r3) | Answered by `kind_enabled` at the receiving-side gates. Source-side gates and Cinema loops stay on `sharing_enabled` (§11). |

Two consequences go to the owner for review rather than as blocking
questions:

- Plex imports share Cinema's 32-active/64-total import capacity.
- A cluster restore turns Plex off until it is re-enabled.
- Floor scope (decided in T2 step 3): `plex_accounts` writes are not
  floor-gated. An older member never reads that table, so a link made during
  a rolling upgrade is inert until the floor holds; gating it would only delay
  linking. The floor gates the Plex import insert and Plex sessions.
- Sequencing (T2): the `plex_source` session store (activate, renew,
  retire) and the Plex media middleware move to T3b, beside the Plex actor
  that calls them, so their API is shaped by its one caller. T2 ships the
  recipe kind's local-session exclusions and a typed refusal at ingress.
- Known gap for T3a: deleting a user removes their `plex_accounts` row by
  cascade without settling `plex_source_enabled`. Fixed in T3a (014157da6):
  the user delete settles the switch in the same transaction.

## T3a decisions consult (2026-12-04)

Fable reviewed three decisions taken in T3a while the owner was away
(code at 6263b0335). All three stay, **pending owner review** (asks below);
the plan text in §6.1 describes them as implemented, not as settled.

| ID | Decision | Fable | Disposition |
|---|---|---|---|
| D-T3a-1 | A rebuilt Plex server (section UUID changed) disables the import instead of suspending assignments until re-confirmed. | Keep. Section keys renumber too, so kept assignments are untrustworthy; an automatic in-place epoch change would let PMS data move a fenced identity. | Kept. The admin import route revives the hidden disabled row under the new epoch, as Cinema re-accept does, so re-import needs no dismiss and rows do not leak. The admin is told why (durable reason). |
| D-T3a-2 | Plex page cursors are issued by this receiver, bound to the query and a section stamp, and not signed. | Keep unsigned; a cursor grants nothing while it carries only an offset and bindings. Section `updatedAt` likely does not move on scans. | Kept. The stamp now hashes `contentChangedAt` (a change counter in T0 captures), `scannedAt` and `updatedAt`; the sort is hashed as an explicit tag. Any future cursor field with meaning must be a request field or the cursor must be signed. Live-PMS check in T6. |
| D-T3a-3 | Shared (not owned) servers are read only by the linking account until viewer links (T4). | Keep (the PF-21 intersection is empty without a viewer link), but the scope proof is not gated and admins can assign libraries nobody can read. | Kept. T3a's assignment route refuses shared-import assignments to other users until T4; T3b gates Plex session start on the same rule. |

Code fixes from the same review, in T3a: batch reads always fold the
sections (they carry no per-item UUID), an answer without a section UUID
falls back to the section check instead of passing, and failed disable or
epoch writes are logged.

Requirements recorded for T3b:
- An import disabled by rotation stops its live Plex sessions (the
  generations fence them; nothing else stops the Plex transcode).
- Shared-server rule on session start (D-T3a-3).
- Sharing purpose keys (the receiver file-locator key, which signs Plex art
  and locators) are installed only while `sharing_enabled` is on
  (`coordinate_purpose_keys`). A Plex-only install has none, so its items
  list no art and could issue no locators. T3b installs them when
  `plex_source_enabled` is on too.
- Check that the end outbox skips Plex rows (`disable_share_import` keeps
  `remote_grant_id`).
- Plex art (§6.3): the inner resource binds import identity, library, item,
  kind, variant and expiry. It does not bind the image stamp; the art read
  fetches the item again and serves its current image, which also re-checks
  that the item is still in that library.

## T3b design review (2026-12-04)

Fable reviewed the T3b implementation design against the code, the client
validators and the T0 captures. Verdict: approve-with-changes. Every finding
was accepted, and the design was rewritten as
[PLEX-SOURCE-CONNECTOR-PLAYBACK.md](PLEX-SOURCE-CONNECTOR-PLAYBACK.md).

| # | Severity | Finding | Disposition |
|---|---|---|---|
| 1 | blocker | `Terminal` for selection changes stops the web player with a blocking surface. | `action: none` with `preparation: none`, the declined-successor answer every client turns into a fresh Start. End answers match Cinema's (204, 200 `ended`, then 410). |
| 2 | blocker | `start_seconds` carrying the resume point misplaces web positions. | `start_seconds` 0 and `media_origin_ms` 0; clients seek. Plan §7.3 corrected. |
| 3 | blocker | Nothing re-proves authority after Start. | Renew and retire carry login, scope, Plex switch, floor, owner and epoch in SQL. Control and resource requests re-prove. |
| 4 | blocker | Orphan settlement used `/transcode/sessions` unmeasured for shared tokens. | Measured (F16). `token_refused` only on a 401 from `stop`. Progress comes from segments served. |
| 5 | blocker | The private-address rule trusts an unconfigured proxy. | Same-subnet rule with the dialled Local PMS address; forwarding headers from an untrusted peer refuse; later requests from outside end the session. |
| 6 | should-fix | Delivery in the recipe before the decision; refusal must retire the route too. | The proposal goes in the row; the final delivery is set by CAS; refusal retires everything in one transaction. |
| 7 | should-fix | The sweep's ownership and expiry; dialling stored text. | Ownership is the session lease; expiry is lease plus 5 minutes; re-select through the verified selection. |
| 8 | should-fix | Segment numbers let a client drive arbitrary transcoder seeks. | The index is cached before Start; only listed numbers are served. |
| 9 | should-fix | Subtitle and audio selection missing. | Explicit `subtitles` and stream ids (F17); refuse a decision that leaves a separate subtitle stream. |
| 10 | should-fix | The playing token outlives an unlink. | Re-resolved on renewal; unlink, delete and assignment removal end sessions. |
| 11 | should-fix | D2's "refuse if Plex ignores the address" has no mechanism. | Owned: `/status/sessions` check (F18). Shared: not checkable, ask A-3AC020F3. |
| 12 | should-fix | The per-node budget. | Counted in the activation transaction across the cluster. |
| 13 | should-fix | Decision mapping. | Only 2013 is remote-not-allowed; HLS also needs `transcodeDecisionCode` 1001. |
| 14–16 | nit | Playlist cap, index fixture, layer order. | 1 MiB; fixtures cover the exact tags; the Plex layer runs before `receiver_media`. |

Slicing: T3b-1 foundations, T3b-2 single-owner transcode, T3b-2b forwarding,
T3b-3 direct play, sidecar subtitles and successors.

## Open items for the effort review

- **Art on SQLite installs.** Plex art resources are signed with the receiver's file-locator key (plan §6.3). SQLite stores read `sharing_file_locator_keys` but never create it; only the hiqlite cluster migration installs purpose keys. A SQLite install with Plex on therefore lists items without art. Receiving Cinema shares is hiqlite-only today, so this matches existing behaviour, but Plex is the first source that a single-node SQLite install could use. To decide at the effort review: install the purpose keys on SQLite when Plex is on, or record SQLite as catalogue-without-art.
- **Superseding a live remote predecessor.** A fresh Start whose player's previous session is owned by another live node retires that route by its exact owner and stops Plex from the superseding node. The predecessor's own actor never reports a final position, and the sweep never touches a live owner's route. Follow-up: supersede a live remote predecessor with the T3b-2b forwarded DELETE, so it ends through its own actor with a final position.
- **Plex bodies on a Plex-only receiver.** The fix(plex) start-gaps PR made Source-scoped receiver bodies, such as the Plex decision, follow each import kind's own switch. Three paths still follow only the Cinema switch:
  - the shared art handler answers 404 when the Cinema switch is off (`http/shared_artwork.rs` ~275);
  - `receiver_art_content_current` (`http/shared_library.rs` ~1154) checks only the Cinema switch, so Plex art fails on a Plex-only receiver;
  - bodies with no Source scope (`viewer_continue_groups`, `shared_library.rs` ~1650, and `viewer_assigned_libraries`, ~2399).

  Follow-up: decide each by import kind.
