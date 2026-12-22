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
  - **Shared receiver acknowledgement replays (review F-8).**
    - The receiver stores the whole response body for any acknowledgement
      (`shared_receiver_control.rs:773-777`). It serves those stored bytes again
      on a replay, without running `compose_preparation` (`:393-420`). Progress
      reports such as `metadata_ready` can carry `Prepare` (`:354-369`).
    - Fix: the stored body never contains `expires_in_ms`. The receiver adds it
      only to the response it is sending now, after storing. A replay therefore
      serves the stored bytes unchanged, with no TTL.
    - A response without the field never lengthens a deadline: the client keeps
      the earlier one it already holds, and with none it behaves as today. The
      durable commit answer carries no `Prepare`, so its byte-identical replay
      contract is untouched.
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
      sleep, and `Date.now()` can step backwards. The web client therefore keeps
      a **nondecreasing elapsed high-water mark** for each staging: on every check,
      `elapsed = max(previous elapsed, performance delta, wall delta)`, so neither
      clock can give time back.
      - **Discontinuities.** Any of these events counts as a clock discontinuity:
        - `visibilitychange` to visible, `pageshow` from the cache, or a `resume`
          event;
        - a timer firing more than a second late;
        - `Date.now()` stepping backwards;
        - the performance and wall deltas diverging by more than a second.

        The divergence check also runs at each frame callback during the
        reversible phase, so a paused performance clock on a tab that stayed
        visible is caught before the switch.
      - **Tracked per attachment, before any offer (review F-9).** The
        discontinuity epoch and the high-water mark belong to the control
        reporter for the attachment, and run from the attachment's start, not
        from the start of a staging.
        - Every control request records the epoch it was sent in.
        - A `Prepare`, the very first one included, may start or continue
          staging only if it answers a request sent in the current epoch.
        - Otherwise the client ignores the offer for staging and lets the next
          exchange, sent in the new epoch, re-render it. So a first offer that was
          buffered across a sleep never starts a successor.
        - The check runs where `directed-change.js:778-835` accepts the reply,
          before `prepared-replacement.js:305-320` can begin a successor.
      - **Revalidation after a discontinuity.** After a discontinuity, elapsed time
        is unknown. The client may continue reversible work only after
        revalidating, which takes a response to a control request **sent after the
        latest discontinuity**. That response must match the same attachment and
        the same reversible `action_id`, and carry a freshly rendered
        `expires_in_ms`. A reply to a request sent before the discontinuity never
        counts, even for the same action: `directed-change.js:778-835` matches
        replies by attachment and intent generation, which a sleep does not change,
        so the request's send epoch is checked as well.
      - Revalidation **withdraws** only when the matching response carries
        `expires_in_ms: 0`. A current reply that leaves the field out, or leaves
        the action out, does not complete revalidation and does not withdraw:
        the staging stays held and the client asks for another exchange.
        Absence is not evidence of withdrawal (F-4), and replies without the
        field are expected from an older relay or a replayed answer (F-8).
        Holding is safe because the high-water deadline keeps running and
        exposure withdraws a staging still revalidating. A second discontinuity
        before revalidation completes starts it again.
      - **Limits.** This is best-effort. A browser can still suspend a tab in a way
        no event or clock reveals. The server's own deadline, its refusal of a late
        commit and the 410 on reaped segments remain the backstop. These web checks
        apply only in the reversible phase.
- **Shorten, never lengthen.** Each later response for the same `action_id`
  recomputes the deadline and keeps the earlier one. The clients' same-ID early
  returns run this before returning: web `prepared-replacement.js:316`, Android
  `PreparedReplacement.kt:645` onward. Otherwise a duplicate offer could return
  before it shortens a running timer.
- **Apple Shared (review F-10).** `SharedPlayerController.swift:846` passes
  only the first offer to the reversible coordinator. The response to each
  progress acknowledgement is discarded (`:878-882`), even though
  `SharedPlaybackControl.swift:150-165` accepts a later offered action. Fix: each
  matched progress acknowledgement response is sent back to the coordinator
  together with its request's send time, so the same-action shortening rule
  applies there too.
- **Android Shared (review F-7).** The Shared owner hands only the first offer
  to the ledger, from `beginSuccessor`. Later accepted exchanges for the same
  handoff take a separate path, `SharedPlaybackOwner.exchange`
  (`SharedPlaybackOwner.kt:609-617`). That path also applies the earlier deadline
  while the same handoff is reversible, so readiness and cadence exchanges during
  priming can tighten the bound.
- **Suspensions before exposure (code review R-C0AC9A89).** Each of these
  rechecks the deadline after it suspends, before the next reversible step:
  - **Apple offer wait.** The answer carries its request's send instant, because
    the waiter can open the staging before the reporter's own callback runs.
  - **Apple hidden alignment.** A switch that has not exposed anything is still
    reversible. A matching reply tightens its deadline without disturbing the
    switch; from exposure on it changes nothing.
  - **Android Shared.** The owner rechecks after deciding the successor's plan
    and after the `metadata_ready` exchange.
  - **Web.** While revalidating, the metadata seek and play, the buffer chase,
    `buffer_ready` and the commit all wait. The metadata step is deferred and
    runs once when a fresh `expires_in_ms` arrives. Requests hls.js or the
    browser already has under way are not interrupted; the running deadline
    bounds them.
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
  - **Web revalidation:**
    - a response built before a sleep and delivered after the wake never counts
      as revalidation;
    - revalidation whose response has no `expires_in_ms`, or no offer, holds the
      staging and asks again; an explicit zero withdraws;
    - a frozen `performance.now()` plus a backwards `Date.now()` step never gives
      elapsed time back, and forces revalidation;
    - a second discontinuity during revalidation restarts it.
  - **Android Shared:** a same-action exchange carrying a smaller value during
    priming tightens the deadline. Priming or switch work after that bound
    withdraws.
  - **Web first offer:** a first `Prepare` that answers a request sent before a
    detected discontinuity, with no staging yet, starts no successor. The next
    exchange's offer does.
  - **Shared receiver replay:** a replayed progress acknowledgement serves the
    stored bytes unchanged, with no `expires_in_ms`, and the client keeps its
    earlier deadline. The commit answer still replays byte-identical.
  - **Apple Shared:** a progress acknowledgement response with a smaller value
    reaches the coordinator and tightens the deadline.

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
