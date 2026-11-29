# The preparation deadline on the wire

**Status:** proposed; design for review, not implemented (2026-11-29).
**Effort:** E-3E6673B4C7, AC-5.

## Problem

A prepared successor (a processed FEL upgrade or a quality change staged beside
the playing incumbent) lives for `PREPARATION_DEADLINE_MS` = 330 s from staging
(`crates/plurxd/src/http/hls/preparation.rs:2527`, stamped at `:3327`). It is
never renewed (`:2517-2519`). When it expires, `arm_preparation_deadline` cancels
it (`:3682-3691`), its session ends, and its segments and control route answer
410 (`segment.rs:415-421`, `control.rs:2191-2198`).

No client learns the deadline. `PreparedSuccessorAction.deadline_ms` is dropped
in `into_action` (`playback_control.rs:2088-2113`). Each client keeps staging
until a fetch fails with 410 or a local bound fires:
- **Web:** first frame 8 s, four re-aims (`web/player/prepared-replacement.js`).
  `prepared-replacement.js:828-830` records a Safari successor that played unseen
  until the server reaped it.
- **Apple:** readiness and overlap bounds of 6–12 s; a reap is noticed only as an
  item failure (`PlayerController.swift:10339-10367`).
- **Android:** readiness 20 s; a reap is noticed as an ExoPlayer error
  (`Controller.kt:5376-5391`).

So a client can spend work and bandwidth on a successor the server has already
reaped, or will reap before the client can commit. It then fails noisily (410)
instead of withdrawing cleanly.

## Design

### Wire

- Add an optional `expires_in_ms: u64` to `ControlAction::Prepare`
  (`playback_control.rs:2049-2073`). It is the deadline minus the server's clock
  at the moment it builds the response, and is omitted when the deadline is
  unknown.
- It is relative, for the same reason `Hold.revisit_after_ms` is (`:1997-2000`):
  client and server clocks are not synchronised.
- Re-announcing the same `action_id` carries a fresh, smaller value. The
  deadline never moves, because `may_announce` pins it (`playback_control.rs:6491-6511`).
- **Compatibility:** `ControlAction` is internally tagged without
  `deny_unknown_fields`, and all three clients ignore unknown keys
  (`web/playback-control.js:95-133`, Apple `Codable`, Android
  `ignoreUnknownKeys`). Old clients and relays are therefore unaffected. Relays
  that re-serialise `Prepare` must carry the field through; check every relay
  type that holds a `Prepare` (shared receiver, cluster relay).

### Client rule (all three)

- **On a `prepare` action:** compute a local abandon instant on the client's
  monotonic clock: `local_deadline = received_at + expires_in_ms - margin`.
  - `margin` covers the response's transit and the client's commit round trip:
    2 s, or 1.5× the last control RTT if that is larger.
  - Refresh `local_deadline` from each re-announcement of the same `action_id`,
    keeping the earlier of the two values.
- **Before commit:** if `local_deadline` passes while staging (not yet
  committed), abandon the staging. Stop fetching, free the successor, and send
  the existing `failed` acknowledgement with reason `expired`. The incumbent keeps
  playing; no new UI.
- **Commit custody is unchanged.** Once the client has sent the commit, the
  local deadline no longer applies. The server's `Committing` slot already bounds
  that window (`playback_control.rs:4444-4450`), and the commit CAS rejects an
  expired preparation (`sessions.rs:2981`). The client's existing
  commit-acknowledgement path decides the outcome. So an uncertain commit is never
  abandoned by the client's timer.
- **Withdrawn offers:** a previously offered `action_id` that disappears while
  `delivery.preparation` reads `none` counts as withdrawn and is abandoned the same
  way. Android's Shared owner already does this (`SharedPlaybackOwner.kt:615-616`);
  extend the rule to the ordinary path on all three clients.

### Server observability

- Expiry today writes no info log (`preparation.rs:591-656`). Add one info line
  naming the session, the preparation and how long it was staged, so a reap can be
  correlated with a client's `expired` acknowledgement.
- Count client-reported `expired` withdrawals under the existing preparation
  acknowledgement metrics, with no new metric family.

## Tests

- **Server:**
  - `Prepare` carries `expires_in_ms`; it decreases across re-announcements and
    never exceeds the stamped deadline.
  - It is absent when no deadline is known.
  - Serialisation round-trips through every relay type.
  - A test that drives `arm_preparation_deadline`, which no test does today.
- **Web:** a staging whose `expires_in_ms` elapses sends `failed`/`expired`, stops
  fetching, and keeps the incumbent; an already-committed staging ignores the
  deadline.
- **Apple and Android:** the same two cases, using their injected monotonic
  clocks.

## Rollout

- Server first. Old clients ignore the field.
- Then the clients. A new client talking to an old server sees no field and
  behaves as today.

## Docs

- Update `docs/playback-control/CLIENT-PREPARED-SWITCH-CONTRACT.md` §"The offer
  expires" (`:168-170`) with the field and the client rule.
- Fix the stale `hls.rs:6446` citation in `M6-CLIENT-REPLACEMENT-CONTRACT.md:187`.

## Questions for review

1. Is 2 s / 1.5× RTT the right margin, or should the server subtract its own
   commit-processing allowance before sending?
2. Should the withdrawn-offer rule (a missing `action_id` plus `none`) ship in this
   change or separately?
3. Are there relay types beyond the shared receiver that rebuild `Prepare`
   field-by-field?
