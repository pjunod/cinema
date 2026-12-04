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
  cascade without settling `plex_source_enabled`. The switch stays on until
  the next unlink or restore; Plex imports still need their own token.
