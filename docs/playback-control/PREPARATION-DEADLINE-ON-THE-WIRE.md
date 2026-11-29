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

Revised after Astra review R-3B9AA7CB round 1 (findings F-1 to F-6).

### Wire (server)

- Add an optional `expires_in_ms: u64` to `ControlAction::Prepare`
  (`playback_control.rs:2049-2073`). It is relative, for the same reason
  `Hold.revisit_after_ms` is (`:1997-2000`): client and server clocks are not
  synchronised.
- **Render it per response, never cache it (F-2).** The value is computed from
  the preparation's immutable `deadline_ms` and the owner's clock at the moment
  each response is built. That includes re-announcements and exact replays: the
  action stored in the binding (`playback_control.rs:4362`) and `replay_exact`'s
  `prior_action` keep no duration, and the renderer adds it on the way out. An
  offer whose deadline has passed at render time is not announced at all, as
  `staged_successor_action` already does (`control.rs:2479`). A replay of an
  expired one carries `expires_in_ms: 0`, so the client withdraws at once.
- **Every projection carries it (F-6).** Three places build or rebuild `Prepare`
  and would otherwise drop the field:
  - The shared receiver's `compose_preparation`
    (`shared_receiver_successor.rs:804-830`) builds a new `Prepare` from its own
    `slot.deadline_ms`. It renders `expires_in_ms` from that slot deadline the same
    way.
  - Apple's `SharedPreparedOffer.controlAction` (`SharedPlaybackControl.swift:386`)
    copies selected fields; it copies this one too.
  - The cluster `validated_control_relay_response` parses and re-serialises
    `ControlResponseV1`. An upgraded relay carries the field.
- **Mixed versions.** An older relay re-serialises `Prepare` through its own typed
  struct and silently drops the field. That degrades to today's behaviour (no
  deadline, so the client relies on its existing bounds and the 410). It is never
  a wrong deadline, because a relay never invents one. Servers roll out before
  clients, and the field is advisory.
- **Compatibility.** `ControlAction` is internally tagged without
  `deny_unknown_fields`, and all three clients ignore unknown keys
  (`web/playback-control.js:95-133`, Apple `Codable`, Android
  `ignoreUnknownKeys`).

### Client deadline (all three)

- **Origin and clock (F-5).** When a response carries `expires_in_ms`, the local
  deadline is:

  `local_deadline = send_time(originating exchange) + expires_in_ms - commit_reserve`

  - `send_time` is the client's monotonic time when it sent the request this
    response answers, not when the response arrived. Using it charges transit,
    relay queueing and response processing to the client, never past the
    owner's deadline.
  - **The deadline clock must keep counting while the device sleeps** (review
    round 2). The server's deadline runs through a client's sleep, so a clock that
    pauses can still see budget after the offer is reaped. The clocks already used
    for control timing pause: Apple's `PlaybackControlSession.monotonicMs` uses
    `ProcessInfo.systemUptime`, and Android's `System.nanoTime` excludes deep
    sleep. So the deadline uses a sleep-inclusive monotonic clock:
    - **Apple:** Swift `ContinuousClock`, which continues through sleep. It is
      injected next to the existing clock (`PlayerController.swift:783`) so tests
      can drive it.
    - **Android:** `SystemClock.elapsedRealtime()` / `elapsedRealtimeNanos()`,
      which includes deep sleep.
    - **Web:** no browser guarantees that `performance.now()` advances through
      sleep. The client counts elapsed time as the larger of the
      `performance.now()` and `Date.now()` deltas, so a sleep or a frozen tab
      always shortens the budget and never extends it. After any suspension it
      cannot measure (`visibilitychange` to visible, `pageshow` from the cache, a
      `resume` event, or a timer firing late by more than a second), it treats
      elapsed time as unknown. It revalidates before resuming any reversible work:
      it either receives a fresh response for the same `action_id`, which renders a
      new remaining time, or it withdraws.
  - `commit_reserve` is a fixed, tunable bound on the commit's own round trip
    (initially 3 s). It is a heuristic, not a guarantee, and is named as such in
    code.
- **Shorten, never lengthen.** Each later response for the same `action_id`
  recomputes the deadline and keeps the earlier one. The clients' same-ID early
  returns run this before returning: web `prepared-replacement.js:316`, Android
  `PreparedReplacement.kt:645` onward. Otherwise a duplicate offer could return
  before it shortens a running timer.
- **Carry and recheck.** The deadline travels with the staging through every
  queue. It is checked when each staging step is dispatched, when the client
  resumes from suspension or backgrounding, and at the last reversible point
  before the switch. A budget already exhausted at any check means withdrawing
  immediately. A timer firing late after suspension does the same; it never starts
  a fresh relative timer. On every client, when elapsed time across a suspension
  cannot be trusted, the client revalidates with the server before any reversible
  work resumes. None of this changes the exposure and settlement fences below.

### Who owns cleanup when (F-1)

The client's deadline governs only the **reversible** phase: from the offer until
just before the successor's surface becomes visible.

- **Reversible phase.** Staging, buffering and overlap proof run while the
  incumbent is still on screen. On deadline: stop fetching, free the successor,
  and send the existing `failed` acknowledgement. The incumbent keeps playing,
  with no new UI.
- **Exposure phase.** From the visible switch, the deadline no longer applies:
  web `prepared-replacement.js:1508-1552` changes the surface and runs first-frame
  proof before `committed` is queued, and Android `SharedPlaybackOwner.kt:500`
  records the switch before the exchange. From that point cleanup belongs to the
  existing reveal and rollback owner.
- **Settlement phase.** Once `committed` is queued, sent, in flight, or lost and
  retried, cleanup belongs to commit settlement. The server's `Committing` slot
  bounds it (`playback_control.rs:4444-4450`), and the commit compare-and-swap
  rejects an expired preparation (`sessions.rs:2981`).
- **Stale timers.** A timer callback that was already queued re-checks the phase
  when it runs, and does nothing unless the staging is still reversible and still
  the same `action_id`. So the client's timer never tears down a visible successor,
  and never sends `failed` for an action that is committing.

### Acknowledgement (F-3)

`ActionAcknowledgement` rejects unknown fields and has no reason member
(`playback_control.rs:860-899`). The client therefore sends the ordinary
`failed` acknowledgement, unchanged on the wire, and records `expired` only in
its own client log and telemetry. A failure-reason field would need its own
capability negotiation; it is out of scope here.

### Withdrawal by absence: deferred (F-4)

Inferring withdrawal when an offer is missing and `delivery.preparation` reads
`none` is **not** part of this change. `none` is computed for the current
exchange's desired digest (`hls/control.rs:3620-3667`). A delayed reply for a
different selection can report `none` after the player has staged a newer offer,
and treating that as withdrawal would destroy the current successor. Android's
Shared owner is safe only because it checks a specific handoff and `!isSwitched`
(`SharedPlaybackOwner.kt:615`). A general rule needs replies matched to the
staged generation, selection, sequence and pre-switch phase, and is a separate
change.

### Server observability

- Expiry writes no info log today (`preparation.rs:591-656`). Add one info line
  naming the session, the preparation and how long it was staged.
- The server already counts reaps as
  `plurx_playback_preparation_cancelled_total{reason="expired"}`
  (`playback_control.rs:15401-15408`). Client-side withdrawals arrive as ordinary
  `failed`, so they are counted where `failed` acknowledgements already are. The
  expiry log line and the client log let the two be told apart.

## Tests

- **Server:**
  - `expires_in_ms` is rendered per response from the stamped deadline. It
    decreases across re-announcements.
  - A lost first response, retried exactly, carries the remaining time, not the
    original. A replay at or after the deadline carries no offer, or
    `expires_in_ms: 0`.
  - The shared receiver's `compose_preparation` renders it from its slot.
  - An upgraded cluster relay round-trips it.
  - A fixture standing in for an old typed relay drops it, and the client then
    behaves as today.
  - A test drives `arm_preparation_deadline`, which nothing does today.
- **Each client** (web, Apple, Android, with their injected monotonic clocks):
  - The deadline lapses in the reversible phase: `failed` is sent, fetching stops,
    the incumbent stays.
  - It lapses in the exposure phase, or with `committed` queued, in flight, or
    with its response lost: no withdrawal, and settlement decides.
  - A duplicate offer with a smaller value shortens the running timer.
  - A response that arrives late, or a resume after suspension, withdraws
    immediately when the budget is exhausted.
  - The server's elapsed time advances while the client's uptime clock stands
    still (simulated sleep): Apple `ContinuousClock` and Android
    `elapsedRealtime` still expire the budget. Web, with `performance.now()`
    frozen and `Date.now()` advanced, withdraws or revalidates before resuming.
  - A timer callback already queued does nothing after the phase moves on.
  - Apple's shared projection carries the field.

## Rollout

- Server first. Old clients ignore the field.
- Then the clients. A new client talking to an old server sees no field and
  behaves as today.

## Docs

- Update `docs/playback-control/CLIENT-PREPARED-SWITCH-CONTRACT.md` §"The offer
  expires" (`:168-170`) with the field and the client rule.
- Fix the stale `hls.rs:6446` citation in `M6-CLIENT-REPLACEMENT-CONTRACT.md:187`.

## Resolved review questions

1. The margin is a client-side commit reserve on a deadline that starts from the
   send time; the server subtracts nothing (F-5).
2. Withdrawal inferred from absence is deferred (F-4).
3. The projections are the shared receiver, Apple's shared offer and the cluster
   relay (F-6).
