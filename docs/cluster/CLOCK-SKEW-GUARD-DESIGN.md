# Clock-skew guard — measure the offset, bound it, and refuse the dangerous side

**Status:** open — original design accepted; measurement and enforcement
on `main` since 2026-10-04 (#793), enforcement behind a Developer switch this
design does not allow (see the §3.8 note); runtime evidence open ·
**Executes:** S9 / F-sc-10 from
[ARCHITECTURE-REVIEW-2026-09-20.md](../reviews/ARCHITECTURE-REVIEW-2026-09-20.md)
· **Written:** 2026-09-20 · **Revised:** 2026-09-21 against `main` @
`9deb58a2`

**Board:** row on the [work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) — claim there before starting; record model and session id there and in the Execution log below.

**September 30 handoff:** original M0–M4 design acceptance is verified; the
K-06 architecture issue remains open. Section 5's required separately owned
[measurement](CLOCK-SKEW-MEASUREMENT-IMPLEMENTATION.md) and
[enforcement](CLOCK-SKEW-ENFORCEMENT-IMPLEMENTATION.md) implementation plans
retain the release/evidence boundaries. Measurement is assigned to
`gpt-6.1-sol`, session `agent:/root/k06_runtime_sol61`; enforcement remains
unclaimed pending measurement fleet evidence. Paul clarified on 2026-09-30
that switches apply only where manual on/off is meaningful, rather than to
every unfinished feature. K-06 therefore retains the accepted no-switch
design, read-only Developer facts and separate releases. (Since 2026-10-04
`main` has the switch anyway — Settings → Cluster *Cluster clock guard* (moved out of Developer by the 2026-10-10 graduation pass),
`cluster.clock_guard_enforced`, default off, with advisory readiness rows;
see the §3.8 note.) Runtime work is now
authorized; production rollout and clock-step drills remain separate actions.

Read §2 first: every wall-clock comparison that decides ownership is listed
there with its current line. Then §3, which is a design, not a diff — it
fixes the measurement, the uncertainty, the three states an observation can
be in, and exactly which decisions consult it. This plan PR ends at that
design boundary. Section 5 is the executable contract for later runtime work,
not permission to implement it here. If a later step seems to require putting
a clock inside a replicated statement, deriving an offset from
`cluster_nodes.last_seen_at`, terminating the process on a bad clock, adding
an enablement switch, or making `/readyz` do a Store round trip, stop and flag
it — each is explicitly refused in §4 and each has a reason.

**Correction to the review:** five, all in plurx's favour.

1. The line numbers moved. S9 cites `media_sessions.rs:3888-3899, 4384-4388`;
   on `0f02b7ea` the renewal clock is
   [media_sessions.rs:3895-3906](../../crates/plurxd/src/media_sessions.rs)
   and the takeover clock is
   [media_sessions.rs:4390-4396](../../crates/plurxd/src/media_sessions.rs).
   Same code, shifted. Re-verify at build time.
2. **Half of the timestamp exchange already exists on the wire.** Every
   signed peer request carries `x-plurx-cluster-time-ms`
   ([peer_transport.rs:15](../../crates/plurxd/src/http/peer_transport.rs)),
   signed into the authentication message
   ([membership.rs:10307-10335](../../crates/plurx-core/src/cluster/membership.rs)).
   That is `t1`, authenticated, today, but `PeerTransport::request` does not
   return the value to its caller. The response proof already authenticates
   `(status, body)` and binds it to the request nonce and route
   ([peer_transport.rs:156-217](../../crates/plurxd/src/http/peer_transport.rs));
   putting `t2` and `t3` in the JSON body therefore needs no new signature
   format. The missing pieces are a clock route and a transport result that
   exposes the exact signed `t1` and the receive-side `t4`.
3. **The code already assumes a two-second bound and never checks it.**
   `RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE = 2 s`
   ([media_sessions.rs:112-116](../../crates/plurxd/src/media_sessions.rs))
   is a one-sided allowance added to a relayed deadline. The number S9 asks
   us to enforce is therefore already load-bearing in one place and
   unverified in all of them.
4. **The wire has two freshness windows, and the five-second one is already
   load-bearing.** General exact peer requests use
   `ACTIVITY_AUTH_WINDOW_MS = 30_000`
   ([membership.rs:961, 6355](../../crates/plurx-core/src/cluster/membership.rs));
   high-volume idempotent internal reads use the narrower
   `INTERNAL_READ_AUTH_WINDOW_MS = 5_000`
   ([membership.rs:1009, 6564](../../crates/plurx-core/src/cluster/membership.rs)).
   A node five seconds out already loses exact peer reads, while the 30-second
   control path can still carry the probe. The clock route deliberately uses
   the existing 30-second exact-request authorizer, never widens either
   window, and reports a failed/expired exchange as `Unknown` rather than
   pretending it measured zero skew.
5. **Relative offset is necessary but cannot detect a common-mode wall-clock
   step.** The local process therefore keeps a wall/monotonic continuity
   generation as a second, independent input. Every dangerous acquisition
   checks it before reading wall time and rechecks that generation immediately
   before its irreversible CAS or Raft proposal. Target removal is classified
   separately: it preserves the existing durable-fence and surviving-quorum
   recovery path instead of treating removal as new authority acquisition.

## 1. Objective

**2026-10-01 sequencing decision — preparatory policy is not enforcement.**
Under Paul's delegated routine-decision authority and the newer workflow that
promotes the effort to main only at its end, the coordinator permits E0 pure
policy source preparation now. This dated ruling supersedes the earlier
before-claim prohibition only for preparation: active production refusal
consumers still require successful identified measurement evidence before
effort integration. A separately identified, measurement-only current-effort
artifact observed in an owned isolated four-node LAN lab can supply that
safety evidence; it is not a main release or production-fleet qualification.
Keep §5.5's one-hour idle and 60-second actual network-load observation,
complete roster/uncertainty/continuity/authority-cost facts, 250 ms local and
2,000 ms relative bounds, and original failed/missing receipts unchanged.
The later 24-hour enforcing observation and explicitly approved disposable
clock-step drill remain final acceptance. There was no enablement switch or
gate at this ruling (one exists now; §3.8 note), and this ruling authorizes
no deployment, lab launch or clock step.

**2026-10-01 private preparation extension:** coordinator `agent:/root`
prepares E1 consumer source on `codex/k06-consumer-preparation-20261001`,
as recorded in the [enforcement plan](CLOCK-SKEW-ENFORCEMENT-IMPLEMENTATION.md).
This extends preparatory source beyond E0 only; successful identified
measurement evidence remains mandatory before enforcement effort integration.
There is no new switch, reduced acceptance or deployment authorization.

**2026-10-02 private applied-membership binding:** the same preparatory
branch now binds clock coverage to the address-free local Raft watch's applied
membership log identity, complete member set and joint voter set. UUID mapping
and fanout compare this identity before/after awaits; acquisition and final
revalidation consult the in-process watch synchronously, so raw-membership
ABA cannot borrow the prior probe's proof. Unknown/unapplied/stopped watches
never establish empty-remote coverage. The new vendor-watch and core binding
regressions passed once; this is private source preparation, not E1 integration
or replicated-fleet acceptance. Startup/leader and fenced-target work and the
identified measurement prerequisites remain unchanged.

Board id **K-06**. A node that steps its clock must not be able to steal
every session in the fleet, and an operator must be able to see the offset
before it does. Concretely: each node continuously measures its clock offset
against each committed peer with an explicit uncertainty; exports it; and
refuses session takeover, expiry-based recovery and membership admission when
the measurement — or the absence of one — cannot rule out an offset above a
stated bound. Membership removal retains the existing safe-reduction path only
after its durable fence and quorum rules hold. Renewals, self-fencing and
serving are untouched, because a node with a bad clock must fail closed on
what it *takes*, not on what it already owns or safely relinquishes.

## 2. Contract today

Re-verify every line below at build time.

### 2.1 The three wall clocks that decide ownership

```rust
// crates/plurxd/src/media_sessions.rs:3150
pub(crate) fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}
```

**Renewal** — the owner decides whether its own lease still has room, on its
own clock:

```rust
// crates/plurxd/src/media_sessions.rs:3895-3906
let renewal_now_ms = unix_ms();
let renewals = chunk
    .iter()
    .filter(|route| {
        route.lease_expires_at_ms
            > renewal_now_ms.saturating_add(LEASE_RENEWAL_MIN_REMAINING_MS)
    })
```

**Takeover** — the *acting* node decides which of somebody else's leases has
expired, on its own clock:

```rust
// crates/plurxd/src/media_sessions.rs:4390-4396
let now_ms = unix_ms();
let routes = match tokio::time::timeout(
    Duration::from_secs(3),
    state.store.expired_media_sessions(now_ms, scan_cursor.clone(), TAKEOVER_BATCH),
)
```

**Atomic publication** — the SQLite backend compares the replacement lease
against the executing process's clock:

```rust
// crates/plurx-core/src/store/sqlite/mod.rs:1607-1619
let execution_time_ms = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_err(|error| {
        StoreError::Task(format!("system clock precedes unix epoch: {error}"))
    })?
    .as_millis()
    .min(i64::MAX as u128) as i64;
let replacement_valid = replacement.resource == lease.resource
    && …
    && replacement.expires_at_unix_ms > execution_time_ms;
```

The relevant constants ([media_sessions.rs:89-95, 116, 133-134](../../crates/plurxd/src/media_sessions.rs)):
`LEASE_INTERVAL = 3 s`, `LEASE_TTL_MS = 12_000`,
`TAKEOVER_CLAIM_LEASE_TTL_MS = 24_000`,
`RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE = 2 s`,
`LEASE_RENEWAL_DEADLINE = 4 s`, `LEASE_RENEWAL_MIN_REMAINING_MS = 4_000`.

### 2.2 Why heartbeat age cannot see a two-second offset

```rust
// crates/plurx-core/src/cluster/membership.rs:72
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
// :57
const NODE_REACHABLE_WINDOW_MS: i64 = 30_000;
```

`commit_heartbeat` takes `let now = unix_ms()?`
([membership.rs:4307](../../crates/plurx-core/src/cluster/membership.rs))
and binds it as `$5` of

```sql
-- crates/plurx-core/src/cluster/membership.rs:83-91
INSERT INTO cluster_nodes
  (node_id, raft_id, raft_address, api_address, last_seen_at, removed_at, role)
  VALUES ($1, $2, $3, $4, $5, NULL, $6) …
```

A reader computing `local_now − peer.last_seen_at` measures

```
  age = (true offset)  +  (time since that peer last wrote)  +  (apply lag)
                          \__________________________________________/
                                    0 … 10 s, unobservable
```

The second term is uniform over a ten-second cadence and is not separable
from the first from a single sample. A two-second threshold on that quantity
rejects every healthy node whose last heartbeat is more than two seconds old
— which, at a ten-second cadence, is most of them, most of the time. This is
assessment correction 3 and it is why the review's first remedy was
withdrawn. Nothing in this plan reads `last_seen_at` as a clock signal.

### 2.3 Why a clock inside replicated SQL is replayed per voter

```rust
// crates/plurx-core/src/store/replicated.rs:1-5
//! Guardrails shared by every replicated-store slice.
//!
//! hiqlite replays SQL and bound parameters on each voter. Values that depend
//! on the executing connection, wall clock, or random generator therefore do
//! not belong in that dialect: the leader computes them once and binds them.
```

`FORBIDDEN_IDENTIFIERS`
([replicated.rs:879-897](../../crates/plurx-core/src/store/replicated.rs))
already contains `now`, `unixepoch`, `strftime`, `datetime`, `julianday`,
`random` and nine more, and `validate_sql`
([hiqlite.rs:4140-4145](../../crates/plurx-core/src/store/hiqlite.rs)) runs
it before every replicated statement. The review's second withdrawn remedy —
`unixepoch('subsec')` as a column default in the state machine — is refused
by the code that already exists. This is assessment correction 12. The rule
this plan adds is only the positive half: a leader-assigned time is computed
once and bound as a parameter (§3.7).

### 2.4 What is already on the wire, and what is not

```rust
// crates/plurxd/src/http/peer_transport.rs:13-18
pub(crate) const NODE_HEADER: &str = "x-plurx-cluster-node";
pub(crate) const TARGET_HEADER: &str = "x-plurx-cluster-target";
pub(crate) const TIMESTAMP_HEADER: &str = "x-plurx-cluster-time-ms";
pub(crate) const NONCE_HEADER: &str = "x-plurx-cluster-nonce";
pub(crate) const SIGNATURE_HEADER: &str = "x-plurx-cluster-signature";
pub(crate) const RESPONSE_SIGNATURE_HEADER: &str = "x-plurx-response-signature";

// :303-308
pub(crate) fn signed_response_payload(status: u16, body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(2 + body.len());
    payload.extend_from_slice(&status.to_be_bytes());
    payload.extend_from_slice(body);
    payload
}
```

Request timestamps are signed
([membership.rs:6320-6338](../../crates/plurx-core/src/cluster/membership.rs)).
`authorize_internal_peer_request` accepts them for 30 seconds and keeps each
nonce for that whole monotonic replay window; the separate
`authorize_internal_peer_read_request` accepts high-volume reads for five
seconds and has its own larger replay cache. The same header therefore has
different freshness semantics according to the route's authorizer. The clock
probe uses the 30-second exact-request path because a five-second authorizer
would become unavailable only three seconds beyond the guard's proposed
two-second refusal threshold.

The response proof already covers the body and is additionally bound to the
request nonce and path by `sign_internal_peer_response`; timestamps in that
body are authenticated without changing `signed_response_payload`. What the
transport lacks is timing metadata in its return value: it currently captures
the signed request time internally and returns only status and bytes.

### 2.5 The only defence today

```
docs/OPERATIONS.md:2141-2150 — "Synchronize clocks before cluster work.
All voters and the external load generator must run NTP/chrony … Treat an
absolute offset above 250 ms, loss of synchronization, or an offset outside
the bound recorded in the benchmark artifact as a go/no-go failure for
membership changes, failure drills, or performance runs."
```

Prose, addressed to an operator, for benchmark runs. Nothing in the daemon
reads it.

### 2.6 Readiness, as it stands

```rust
// crates/plurxd/src/http/mod.rs:1026-1049 (elided)
pub(crate) async fn evaluate_readiness(state: &AppState) -> ReadinessEvaluation {
    if state.membership.local_maintenance_active() { … Maintenance … }
    // A fresh quorum watermark is already a recent replicated-store proof.
    // Do not turn readiness into another multi-second Store request exactly
    // when an isolated node needs to self-fence promptly.
    if state.serving.is_quorum_managed() { … QuorumUnavailable … }
    match state.store.ping().await { … }
}
```

Readiness is deliberately cheap. Any clock input to it must be a local read
of an already-taken observation.

## 3. Change

### 3.1 The measurement

One bounded round trip per peer, on the existing signed transport, with four
timestamps. `t1`/`t4` are read on the prober, `t2`/`t3` on the responder.

```
prober (node A)                               responder (node B)
     |                                              |
 t1  |  GET /_internal/v1/clock  (t1 in the         |
     |      signed x-plurx-cluster-time-ms)         |
     | -------------------------------------------> |  t2 = B's clock on
     |                                              |       receipt
     |                                              |  t3 = B's clock just
     |  200 { t2, t3 }, signature over               |       before writing
     |  (status, body, request nonce)               |
     | <------------------------------------------- |
 t4  |  captured immediately after the bounded      |
     |  response bytes arrive, before signature     |
     |  verification or membership lookup           |
     v                                              v

 offset      = ((t2 - t1) + (t3 - t4)) / 2       // B's clock minus A's
 round_trip  =  (t4 - t1) - (t3 - t2)            // network time only
 uncertainty = round_trip / 2 + 1 ms             // exact half-ms + quantization
```

The uncertainty term is the whole point and is the part the review's first
remedy lacked. One-way delays are non-negative, so the true offset lies in
`[offset − uncertainty, offset + uncertainty]` whatever the asymmetry.
The extra millisecond covers integer division and the four millisecond-grained
wall-clock samples. This is a conservative interval, not a confidence band.
A half-millisecond result is representable: subtract timestamps before
scaling, then store `offset_us = numerator * 500` and
`uncertainty_us = round_trip_ms * 500 + 1_000`. Saturating checked arithmetic
turns overflow into `Unknown`; it never wraps an epoch-sized input into a safe
offset.
A sample with `t3 < t2`, `round_trip < 0`, or
`round_trip > CLOCK_PROBE_MAX_RTT_MS` (2 000, the existing peer deadline in
[internal_activity.rs:29](../../crates/plurxd/src/http/internal_activity.rs))
is unusable and makes that peer `Unknown` for the current round.

`PeerTransport` must return the exact `timestamp_ms` it put in
`x-plurx-cluster-time-ms`; taking another wall-clock reading outside the
transport is not `t1`. It also captures `t4` immediately after the bounded
body is read and before it awaits response-signature or live-membership
verification, because local verification latency is not network delay. A
failed signature or membership proof discards all four timestamps. The
specialized return value is transport metadata, not a second timestamp header
or a new signature format.

NTP's clock filter is adopted for the same reason NTP has it: the minimum-
delay sample in a window is the least contaminated by queueing. Keep the last
`CLOCK_FILTER_DEPTH = 8` usable samples per peer (80 s at a 10 s cadence) and
report the one with the smallest `round_trip`, together with its uncertainty.
The delay-ratio comparison uses
`max(round_trip_us, CLOCK_RTT_QUANTIZATION_FLOOR_US)` with a
`CLOCK_RTT_QUANTIZATION_FLOOR_US = 1_000` floor. The floor is comparison-only:
the recorded point and uncertainty still use the measured round trip. It
prevents a valid zero-millisecond sample from making every later positive
sample fail `candidate > 4 * minimum`; a `0 ms` then `1 ms` LAN observation is
accepted. A candidate whose floored `round_trip` exceeds four times the
floored window minimum never enters the window and never leaves an old
sample authoritative: if its interval intersects the selected sample's, the
round publishes the candidate's own (wider) interval, because the four
timestamps bound the true offset whatever the queueing delay; if it does not
intersect, the step reset below applies. (Amended 2026-10-10: publishing
`Unknown` here made every round with a CPU-loaded peer Unknown, so enforced
expiry scans on every voter refused although each exchange bounded the
offset.)

Before every comparison, discard entries whose monotonic `observed_at` age is
greater than `CLOCK_OBSERVATION_MAX_AGE = 25 s`, even if every candidate since
the selected sample was rejected. Expiry is time-based, not accepted-sample-
count-based: a zero-delay minimum cannot remain in an eight-entry window
forever by rejecting the observations that would evict it. If pruning empties
the window, the current otherwise-usable candidate starts a new one. A
rejected current round (no usable exchange) still publishes `Unknown`;
expiry prevents poisoning later rounds rather than converting a rejected
sample into success.

A minimum-delay window must not hide a clock step for 80 seconds. Before a
usable candidate enters the window, compare its conservative interval with
the selected sample's interval. If the intervals do not intersect, clear the
window and make the candidate its first sample. Stable clocks under asymmetric
delay still intersect because both intervals contain the true offset; a
disjoint interval is evidence that the offset moved (or that the observation
model stopped holding). M4 tests this reset directly.

`t2` and `t3` are distinct on purpose: `t3 − t2` is the responder's own
service time and must be excluded from the network term, or a busy peer looks
like a skewed one. The route captures `t2` before awaiting authorization and
`t3` after authorization immediately before serializing the body, so signature
verification and a cold live-membership check are service time, not apparent
clock skew.

Relative probes cannot detect a simultaneous jump from a shared time source.
`ClusterClockGuard` therefore owns a second invariant, independent of every
peer sample: a local wall/monotonic continuity anchor and monotonically
increasing `clock_generation`. A continuity check reads `Instant` immediately
before and after `SystemTime`; the wall reading must fall inside the elapsed
monotonic interval from the fixed anchor, expanded by
`CLOCK_LOCAL_DISCONTINUITY_TOLERANCE_MS = 250`. The fixed anchor is not moved
after each successful check, because doing so would let a slow sequence of
same-direction corrections disappear one interval at a time. The 250 ms
tolerance matches the existing absolute fleet go/no-go bound and is eight
times stricter than the 2 s relative refusal bound; the measurement release's
M4 record must show the discontinuity counter stays flat during healthy load
before runtime enforcement is proposed.

The anchor is a bracket too: the `Instant` before its wall read and the one
after. Elapsed time runs from the anchor's end to the check's start at the
least, and from the anchor's start to the check's end at the most, so a pause
between the anchor's reads is not mistaken for a step. An anchor keeps its
bracket for as long as it lives and a step up to that width could hide in it,
so only a reading settled within a tenth of the tolerance becomes one. Every
reading is retried up to five times to settle. If it never does, there is no
anchor, and the next check refuses, counts one more discontinuity and tries
again. The largest backward step that can pass is therefore 275 ms.

An out-of-range or unrepresentable wall reading increments `clock_generation`,
clears every peer sample, publishes `Incomplete`, and installs the new
wall/monotonic pair, if it settled, only as a recovery anchor. It cannot itself restore
`Bounded`: a complete later authenticated probe round must do that. Each
dangerous decision obtains a `ClockDecisionTicket { clock_generation,
state_generation, now_ms }` from one serialized continuity-and-state read.
That `now_ms`, not another `SystemTime` read, feeds the expiry query. After any
await and immediately before each irreversible lease CAS, durable membership
intent or Raft proposal, the caller repeats the continuity check and verifies
both generations and the policy state. A mismatch refuses and discards the
work. `state_generation` advances for a roster change, explicit failed round,
sample expiry or safe/unsafe transition, so a peer becoming `Unknown` during
the awaited work also closes the decision-time race.

The probe uses the same rule at both ends: capture the ticket before `t1`,
check continuity immediately after `t4`, then reject the exchange unless both
generations still match. This detects a local step during the request even if
all peers share that step and the four-timestamp offset is near zero. Reading
the continuity state only on the ten-second probe cadence is expressly
insufficient; takeover and membership call it synchronously at their own
decision boundaries.

### 3.2 The route

A new peer route, `GET /_internal/v1/clock`, answered by
`crates/plurxd/src/http/internal_clock.rs`. The handler itself reads no Store
and holds no application lock, but its existing live-member authorization may
perform the same consistent authority check as any other exact peer request;
M0 measures that cost rather than claiming it is free. It returns

```json
{ "node_id": "lab2", "received_unix_ms": 1789..., "sent_unix_ms": 1789... }
```

It uses `PeerAuthMode::ExactRequestAndMemberResponse` (nonce + method + path +
body digest on the request, then status + exact body + request nonce + path on
the response) and the responder's existing
`authorize_internal_peer_request`. That is the 30-second exact-request window,
not the five-second high-volume read window. No freshness window is widened
and no second clock-specific authorizer is introduced. The two-second guard
threshold is therefore observable before the five-second internal-read
assumption fails, while a gross skew above 30 seconds fails closed as
`Unknown`.

An authentication refusal, unsigned error, unsupported `404`, timeout,
invalid body, or invalid response proof yields `Unknown`, never a one-sided
offset estimate. A timestamp from an unauthenticated refusal is attacker input
and cannot become safety evidence. The metrics distinguish `unknown` from a
zero offset so the operator can still see the failure mode even when the exact
offset is outside the authentication envelope.

Cadence: `CLOCK_PROBE_INTERVAL = 10 s`, aligned with `HEARTBEAT_INTERVAL`,
fan-out bounded by the existing activity-peer budget
(`MAX_ACTIVITY_PEERS = MAX_COMMITTED_ROSTER_MEMBERS = 64`,
[membership.rs:969-970](../../crates/plurx-core/src/cluster/membership.rs))
with `PEER_CONCURRENCY = 8` as
[internal_activity.rs:45](../../crates/plurxd/src/http/internal_activity.rs)
already uses. Cost per node per day: 8 640 requests × peers and no consensus
entry from the clock route itself. Existing exact authorization can add one
authority read per accepted inbound probe; the M0 readout must report that
rate, and a later implementation must not hide it behind the phrase
"no Store".

### 3.3 The state, which has three values and not two

```rust
// crates/plurx-core/src/cluster/clock.rs (new shared policy state)
pub(crate) enum PeerClockOffset {
    /// A filtered sample exists and is fresh.
    Bounded { offset_us: i64, uncertainty_us: i64, observed_at: Instant },
    /// A peer exists but this round produced no usable authenticated sample,
    /// or the probe loop has not completed a round recently enough.
    Unknown,
}

pub(crate) enum ClusterClockState {
    /// No committed peer to measure against: standalone SQLite, a sole
    /// voter, or a node whose roster is only itself.
    NoPeers,
    /// Every peer has a fresh bounded sample.
    Bounded { worst_abs_upper_us: i64 },
    /// At least one peer is Unknown.
    Incomplete { unknown_peers: usize, worst_abs_upper_us: i64 },
}
```

**Learners (amended 2026-10-04, Paul's "fix them" on the K-06 findings).**
"Peer" in `Incomplete` means a *voting* peer. A committed non-voting learner
is still probed, still has its per-peer `observation_state`, and is counted
separately (`ClockSnapshot::unobserved_learners`,
`plurx_cluster_clock_unobserved_learners`), but an unobserved learner does
not make the state `Incomplete`: it holds no vote, so a stopped learner must
not refuse takeover, the expiry scan and every membership change on every
node. The role is proved only from the exact applied peer directory bound to
the membership watch; a roster without one treats every peer as a voter. A
*measured* learner's `|offset| + uncertainty` is likewise not part of the
cluster-wide worst bound, which is over voters only: above 2 s it refuses
the routes that learner owns (below) and its own promotion, nothing else.
(Amended 2026-10-10, reversing the 2026-10-04 wording that counted it: a
~9.7 s learner step made every voter's enforced expiry scan refuse for
~16 minutes, so no node could fail a session over.) Promoting a learner
makes its clock a voter's clock, so promotion additionally requires that
learner's own fresh bounded observation (§3.5). A node that is itself a
learner applies the same rule: every voter is its peer and must be bounded.
The leader answers a committed learner's clock probe whatever its own
acquisition state — a probe response is timing evidence, not an authority
grant — so a skewed learner measures its own offset instead of seeing the
leader as `Unknown`.

The excuse is about votes, so it covers membership changes and the surviving
set of a fenced removal, never a lease. In a fenced removal only surviving
voters' bounds gate it: a surviving learner is excused whether unobserved or
measured out of bound, so a stepped learner never blocks removing a dead voter
(amended 2026-10-10); removing that learner itself is unaffected. A learner owns delegated media
sessions, and their lease expiry was written by its clock, so takeover and the
expiry scan also require the route's **owner** to be bounded
(`ClusterClockGuard::owner_policy`, through `acquire_owned_for_owner` for a
takeover and `admit_owner_for` per route of an admitted expiry page). An
unobserved or out-of-bound learner's routes are skipped — not expired, not
taken over — until it is measured within the bound or leaves the committed
roster (a removed node's renewals are refused by its removal fence). The
takeover ticket re-checks the owner at every revalidation; the scan's keyset
cursor still advances past a skipped route. An unproved roster refuses the
owner check outright, because absence from it then proves nothing.
Advisory mode contests such routes as before and counts the refusal.

The policy types and one `Arc<ClusterClockGuard>` live in `plurx-core` so
`MembershipManager`, media-session recovery and HTTP readiness consult the
same local snapshot. The daemon owns transport and filtering and publishes one
complete roster snapshot into that handle; `plurx-core` never performs HTTP.
Putting the state only in `plurxd` would force membership mutation either to
bypass the guard or to depend upward on the daemon crate.

The same handle owns `clock_generation`, `state_generation`, the fixed local
continuity anchor and the serialized ticket operation from §3.1. Publication
is one snapshot: readers cannot observe a new generation with the old peer
states or vice versa. The later implementation may use a short mutex for the
three clock reads and publication; it must not compose independently loaded
atomics into a ticket, because that recreates the decision-time race this
contract closes.

Initialization fails closed. A standalone SQLite process starts `NoPeers`; a
replicated process starts `Incomplete { unknown_peers: 1, ... }` until it has
read the committed roster. It publishes `NoPeers` only after that roster proves
there is no remote member. A newly committed peer enters as `Unknown` before
its first probe, and a removed peer disappears only after the committed roster
no longer contains it. Startup must never transiently publish `NoPeers` merely
because discovery has not finished.

`worst_abs_upper_us` is `max over peers of |offset| + uncertainty` — the
largest offset magnitude the authenticated interval cannot rule out. A
decision allows only when that upper bound is at or below the configured
limit. Comparing `|offset| − uncertainty` would answer a different question
("is violation certain?") and would allow an interval that crosses the safety
bound, contradicting the objective. A congested link therefore produces
`Unknown` or a conservative refusal, not false evidence of synchrony.

`Unknown` is not zero. A node that has just started, whose current probe
failed, or whose peers all run an older binary has no current evidence of
synchrony and must be treated as such by each decision in §3.5 — but
"treated as such" differs per decision, which is the point of separating
them. One failed round makes that peer `Unknown` immediately; retaining a
previous sample for six failed rounds would spend another node's lease using
evidence known to be stale.

`CLOCK_OBSERVATION_MAX_AGE = 25 s` is only a watchdog for a stalled probe
loop: two complete 10-second intervals plus five seconds of scheduler margin.
It is not a grace period after an explicit probe failure. The filter prunes
entries against the same monotonic age before every delay comparison, so
sample selection and the published state cannot disagree about freshness.

### 3.4 The bound, and where it comes from

`CLOCK_OFFSET_REFUSAL_MS = 2_000`. It is a source constant, not a setting or
an enablement gate. Not chosen: derived.
`RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE` is already 2 s
([media_sessions.rs:116](../../crates/plurxd/src/media_sessions.rs)), and
`LEASE_INTERVAL` is 3 s — an offset that consumes a whole renewal interval
is past the point where an owner can defend its lease. Two seconds is below
that and equal to the allowance the relay path already grants. If the fleet's
measured offsets make 2 s noisy, the number moves by measurement (M0), not
by argument.

This is the *relative* bound the protocols actually need. If M0 shows the
authenticated interval's upper bound routinely approaches 2 seconds on a
healthy fleet, implementation stops: changing the constant requires a new
protocol argument against the 3-second renewal interval, not a dashboard
toggle. OPERATIONS.md's
250 ms is an *absolute* bound to UTC and stays where it is: a
go/no-go rule for benchmark and drill runs. M4 adds one sentence there
pointing at the metric, and does not change the number.

### 3.5 Where the guard fires — and where it does not

| Decision | `NoPeers` | bounded upper ≤ 2 s | bounded upper > 2 s | `Incomplete` |
|---|---|---|---|---|
| Session takeover (initiate) | allow | allow | **refuse** | **refuse** |
| `expired_media_sessions` scan | allow | allow | **refuse** | **refuse** |
| Membership admission/acquisition | allow | allow | **refuse** | **refuse** |
| Remove the fenced target | n/a | allow | target-excluded proof | target-excluded proof |
| `/readyz` | ready | ready | **not ready** | ready |
| Own lease renewal | allow | allow | allow | allow |
| Serving an admitted body | allow | allow | allow | allow |
| Self-fence on lost lease | allow | allow | allow | allow |

Reasons, each row:

- **Takeover and the expiry scan refuse on `Incomplete`.** These are the two
  decisions where one node's clock spends *another* node's lease. Failing
  closed costs a delayed recovery; failing open costs a fleet-wide playback
  restart, which is the F-sc-10 scenario. Refusal here means `continue` on
  the existing takeover tick — the loop already tolerates a skipped tick
  ([media_sessions.rs:4384-4390](../../crates/plurxd/src/media_sessions.rs)).
- **Membership admission and authority acquisition refuse.** `redeem`,
  `finalize`, voter join, learner admission, learner promotion and protocol
  activation require a complete bounded survivor set. Each checks a ticket at
  entry and revalidates it immediately before writing an intent or proposing a
  Raft membership change. Token issuance alone is not membership admission.
- **Target removal is safe reduction, not acquisition.** `remove_node` and
  `leave_node` retain the shipped durable route/job-owner fence, target-applied
  barrier, tombstone, leader and surviving-quorum rules. They may exclude only
  the node being removed from clock coverage, and only after the removal fence
  exists and either the target has applied its barrier or the existing
  authoritative unreachable-target rule has fired. Local wall continuity and
  every *surviving* peer must still be bounded; an unrelated `Unknown` peer is
  not excused. A lost follower therefore remains removable by a healthy
  quorum, and an interrupted unreachable learner cannot deadlock learner-
  protocol rollback. The exception never skips a fence, manufactures quorum,
  permits self-promotion, or turns a missing clock probe alone into proof that
  the target is unreachable.
- **An unobserved or out-of-bound learner refuses nothing but its own
  promotion and its own leases.** The amended §3.3 rule applies to every row:
  coverage, takeover, the expiry scan, membership acquisition and the
  surviving set of a fenced removal excuse an unobserved learner and never an
  unobserved voter, and the cluster-wide bound counts voters only. Takeover
  and the expiry scan still never contest a route that learner OWNS: its
  lease expiry is its own clock's, so the owner must be bounded too. Learner promotion (the
  application `promote_learner` and the leader-side Raft `Promote`
  admission) also requires the promoted learner's own bounded observation, so
  startup promotion still waits for the leader to have measured the learner.
- **A post-step removal waits for stable reachability evidence.** After a local
  discontinuity, target exclusion cannot use a `last_seen_at` comparison from
  the new wall-clock generation until `NODE_REACHABLE_WINDOW_MS = 30_000` has
  elapsed monotonically or the target has written a post-generation heartbeat.
  This prevents the very forward step being guarded from making a healthy
  target look stale. An actually lost target becomes removable after the
  bounded 30-second stabilization interval; recovery is delayed, not stranded.
  That wall-age use is a guard decision like every other, never a raw read of
  the capture: with enforcement off it admits (one advisory refusal is
  counted at `admit_fenced_removal`); with enforcement on the removal keeps
  polling for target-applied evidence within its original 15-second budget and,
  if that budget ends with only unusable wall evidence, returns the typed
  `LocalDiscontinuity` refusal (counted) rather than a bare deadline.
- **`/readyz` stays ready on `Incomplete`.** A rolling deploy makes every
  peer temporarily `Unknown`; taking the whole fleet out of rotation because
  a probe route is new would be the upgrade turning itself off. Only a
  *positive* measurement above the bound, sustained across two consecutive
  probe rounds, reports `ReadinessFailure::ClockUnbounded`. Readiness is a
  single local read of the cached state — no Store call, honouring the
  comment at [mod.rs:1034-1037](../../crates/plurxd/src/http/mod.rs).
- **Renewal, serving and self-fencing are untouched.** A node with a wrong
  clock still owns what it owns; dropping it would convert a clock fault into
  the outage the guard exists to prevent. Its renewals fail or succeed
  against the authoritative row exactly as today.
- **The process never exits.** CockroachDB's `--max-offset` self-terminates;
  that is right for a database whose clients retry elsewhere and wrong for a
  media server whose every in-flight playback dies with the process. The
  review cites CockroachDB's behaviour; this plan takes its *measurement* and
  refuses its *remedy*, and says so here so the divergence is deliberate.

Every bold `allow` in the table assumes the synchronous local continuity check
passes. A local discontinuity or a generation mismatch refuses takeover,
expiry and membership acquisition even when the cached peer state says
`Bounded`; the table describes the peer-state half of a two-part decision.

### 3.6 Metrics

Hand-written into the existing Prometheus text in
[system.rs:4645-4660](../../crates/plurxd/src/http/system.rs), scraped
without taking the Store or the Activity gate (the contract
`cluster.page-reads` already requires that of the neighbouring families).

```
# HELP plurx_cluster_clock_offset_seconds Measured clock offset to a committed peer.
# TYPE plurx_cluster_clock_offset_seconds gauge
plurx_cluster_clock_offset_seconds{peer="lab2"} 0.031

# HELP plurx_cluster_clock_offset_uncertainty_seconds Half the filtered round trip for that sample.
# TYPE plurx_cluster_clock_offset_uncertainty_seconds gauge
plurx_cluster_clock_offset_uncertainty_seconds{peer="lab2"} 0.0004

# HELP plurx_cluster_clock_observation_state Per-peer offset observation state.
# TYPE plurx_cluster_clock_observation_state gauge
plurx_cluster_clock_observation_state{peer="lab2",state="bounded"} 1
plurx_cluster_clock_observation_state{peer="lab2",state="unknown"} 0

# HELP plurx_cluster_clock_refusals_total Decisions refused because the clock could not be bounded.
# TYPE plurx_cluster_clock_refusals_total counter
plurx_cluster_clock_refusals_total{decision="takeover",cause="offset"} 0
plurx_cluster_clock_refusals_total{decision="takeover",cause="unknown"} 0
plurx_cluster_clock_refusals_total{decision="membership_change",cause="offset"} 0
plurx_cluster_clock_refusals_total{decision="membership_change",cause="unknown"} 0
plurx_cluster_clock_refusals_total{decision="expiry_scan",cause="offset"} 0
plurx_cluster_clock_refusals_total{decision="expiry_scan",cause="unknown"} 0

# HELP plurx_cluster_clock_discontinuities_total Local wall/monotonic discontinuities observed.
# TYPE plurx_cluster_clock_discontinuities_total counter
plurx_cluster_clock_discontinuities_total 0
```

Label bounds, stated because an unbounded label set is a cardinality bug:
`peer` takes values from the committed roster, capped at 64
([membership.rs:969](../../crates/plurx-core/src/cluster/membership.rs)),
and a node that leaves the roster loses its series on the next scrape;
`state` ∈ {`bounded`, `unknown`}; `decision` ∈ {`takeover`,
`membership_change`, `expiry_scan`}; `cause` ∈ {`offset`, `unknown`,
`local_discontinuity`, `generation_changed`}. The
offset gauge is a signed value in seconds so `abs()` and a symmetric alert
work in PromQL; it is absent for a peer in `Unknown`, which is why the
separate state gauge exists — a missing series and a zero offset must not
look alike.

Removal uses the same `membership_change` decision rather than adding a target
id label. The unlabelled discontinuity counter makes a common-mode step visible
without turning the generation number into a time series.

### 3.7 Leader-assigned times

This plan does **not** move lease stamping to the leader. The client binds
`now` today ([media_sessions.rs:3895](../../crates/plurxd/src/media_sessions.rs),
[membership.rs:4307](../../crates/plurx-core/src/cluster/membership.rs)) and
continues to; the guard makes that clock trustworthy instead of relocating
it. Moving it would need a leader round trip per lease tick, which is exactly
the cost S3 is removing elsewhere.

What this plan fixes is the *rule* for any value that is later made
leader-assigned, because the review's withdrawn remedy shows how it goes
wrong:

> A leader-assigned time is read once, on the leader, into a Rust value, and
> bound as a parameter of the replicated statement. It never appears as SQL.
> `ReplicatedSql::new` already refuses `unixepoch`, `now`, `datetime`,
> `strftime`, `julianday` and `random`
> ([replicated.rs:879-897](../../crates/plurx-core/src/store/replicated.rs));
> M3 adds the corresponding *positive* test — a statement that binds a
> caller-computed `now` and a fixture that proves two voters replaying the
> same entry write the same value.

The existing test named in the appendix,
`replicated_auth_schema_and_writes_bind_every_clock_value`, is that rule for
the auth schema; M3 extends the same assertion shape to the session and
membership statements.

### 3.8 Developer readiness is advisory, not an enablement switch

K-06 adds no setting, cargo feature, environment variable, hidden query
parameter or per-node enable button. M0 is a measurement-only binary by
construction. The later enforcement change is a separate reviewed change
that lands only after M0 evidence confirms the fixed 2-second contract; once
that change lands, every clustered node enforces it. A mixed deployment is
handled by `Unknown`, not by an operator coordinating a switch across voters.

Settings → Developer may display these read-only facts:

| Field | Meaning |
|---|---|
| Clock contract | `measurement-only` or `enforcing`, reported by the binary |
| Observation coverage | bounded peers / committed remote peers |
| Worst upper bound | `max(|offset| + uncertainty)` in milliseconds |
| Refusal bound | the compiled `CLOCK_OFFSET_REFUSAL_MS` (`2 000`) |
| Readiness consequence | advisory text naming `Incomplete` or the decision that would refuse |

The panel never mutates these values and never blocks saving unrelated
Developer settings. `/readyz` remains the machine-facing signal described in
§3.5; the page only explains it. Rollback of enforcement is a reviewed binary
rollback or corrective release, not a setting flip that can leave voters on
different safety policies.

**2026-10-04 note — what `main` carries, contrary to this section.** The
design above is unchanged; this note records the code on `main` since
`4cfd1bdd1` (#793). `main` has a Developer switch, *Enforce the cluster clock
guard* on the *Cluster clock guard* card, stored as the replicated setting `cluster.clock_guard_enforced`
(`crates/plurx-core/src/store/mod.rs`, read with `stored_switch(.., false)`,
so missing is off). Each node applies it to its own guard: one consistent
read at start, then a look every 10 seconds that costs a consistent read only
when this node's replica has applied an entry and its own copy of the row
then disagrees with the value held (`CLOCK_ENFORCEMENT_REFRESH` and
`follow_stored_enforcement` in `crates/plurxd/src/clock_offset.rs`; since
2026-10-10, before which every look was a consistent read). Apply lag has no
upper bound, so a held "off" is also proved again once it is two minutes old
(`CLOCK_ADVISORY_MAX_HOLD`, since 2026-10-11): a node slow to apply an enable
saved elsewhere stays advisory for at most two minutes and one look after
the save commits, which is the direction that lets a skewed node act. A node
slow to apply a disable keeps enforcing until it applies it, which refuses
more, never less. A node whose read fails keeps its current mode, so voters
can run different policies for up to those bounds, or longer while the read
keeps failing — the state this section rules out. While it is off, every guarded
decision is admitted and what would have been refused is counted in
`plurx_cluster_clock_advisory_refusals_total`; while it is on, the guard
refuses takeover, the expired-session scan and membership changes when the
roster is not fully observed or an offset exceeds the bound. Whether the switch stays, or
enforcement is removed until the measurement evidence exists, awaits Paul's
ruling (see the 2026-10-04 relevance pass §2.2).

No recipe identity, cache digest or manifest changes: nothing here enters a
transcode recipe or a cache key.

## 4. Guardrails (non-goals)

Each is an assessment disposition; each says how this plan honours it.

- **No clock evaluated inside replicated SQL** (assessment correction 12,
  F-sc-10 row). Honoured by §3.7: no SQL is added at all, and M3 pins the
  rule with a test. `validate_sql` already refuses the identifiers.
- **No offset derived from `last_seen_at`** (assessment correction 3).
  Honoured by §2.2 and §3.1: the measurement is a four-timestamp exchange on
  its own route. `cluster_nodes` is not read by the guard.
- **Unknown state is handled separately from zero** (correction 3, "separate
  handling of missing observations"). Honoured by §3.3's three-valued state
  and the per-decision table in §3.5, where `Incomplete` and `Bounded ≤ 2 s`
  have different answers for takeover and the same answer for readiness.
- **Explicit delay/uncertainty bounds** (correction 3). Honoured by §3.1:
  every sample carries `uncertainty = round_trip/2 + quantization`, retained
  in microseconds so half-millisecond results are exact; decisions
  compare `|offset| + uncertainty`, and a sample whose round trip exceeds the
  transport deadline becomes `Unknown`. The delay ratio has a 1 ms
  quantization floor; a slow intersecting sample is published with its own
  interval but kept out of the window; and selected entries expire by
  monotonic age even when later candidates are kept out.
- **Relative agreement is not local-clock continuity.** A fixed
  wall/monotonic anchor detects local and common-mode steps synchronously at
  dangerous decisions. Generation revalidation closes awaits between the
  decision and its CAS/proposal; the ten-second probe loop is not the fence.
- **Removal must remain recoverable.** Clock evidence is mandatory for new
  authority, but the node being durably fenced and removed may be excluded
  after the existing target-applied or authoritative-unreachable proof. Every
  surviving peer, quorum and tombstone rule remains mandatory.
- **Do not weaken the peer authentication fence.** The nonce, target
  binding, body digest, signature length, replay window and redirect refusal
  are unchanged. The route uses the existing 30-second exact-request
  authorizer; it neither borrows nor changes the five-second internal-read
  authorizer.
- **Do not make readiness a Store round trip** ([mod.rs:1034-1037](../../crates/plurxd/src/http/mod.rs)).
  Honoured: readiness reads an `ArcSwap` of the cached state.
- **Do not fence a sole voter or a standalone SQLite node.** `NoPeers` allows
  everything; M2's test covers a one-node cluster and the SQLite backend
  explicitly, because a guard that bricks the single-node install is worse
  than no guard.
- **Do not terminate the process.** §3.5, last bullet, with the reason.
- **No feature or enablement gate.** No cargo feature, setting, environment
  variable or UI control switches enforcement. Measurement and enforcement
  are separate reviewed releases, and Developer readiness is read-only.
- **Do not change `LEASE_TTL_MS`, `LEASE_INTERVAL` or
  `RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE`** in this work. The guard measures
  the assumption those constants already make; changing them is a separate
  decision with its own evidence.

## 5. Design milestones — this PR stops before runtime behaviour

K-06 is one design plan and one draft PR. These milestones complete the
decision artifact; they do not authorize Rust changes. After adversarial
review, the work board must create separately owned implementation plans for
the measurement release and the enforcement release. That split is required
because fleet evidence from the merged measurement release is an input to the
enforcement release, not evidence a single unmerged branch can manufacture.

### 5.1 M0 — inventory the actual wire and clock assumptions

The inventory in §2 records the existing signed request timestamp, response
proof, 30-second exact-request window, five-second internal-read window,
two-second relay allowance, and every ownership decision that uses wall time.

Acceptance:

```bash
rg -n "TIMESTAMP_HEADER|signed_response_payload|PeerAuthMode" \
  crates/plurxd/src/http/peer_transport.rs
rg -n "ACTIVITY_AUTH_WINDOW_MS|INTERNAL_READ_AUTH_WINDOW_MS" \
  crates/plurx-core/src/cluster/membership.rs
rg -n "RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE|expired_media_sessions" \
  crates/plurxd/src/media_sessions.rs
```

### 5.2 M1 — make the measurement arithmetic executable

The later `clock_offset` unit test uses these exact fixtures. Arithmetic keeps
half-millisecond results exactly (store signed microseconds or doubled
milliseconds; do not truncate the point estimate before constructing the
interval).

| Case | `t1,t2,t3,t4` (ms) | Expected offset | Expected uncertainty | Result |
|---|---:|---:|---:|---|
| symmetric | `1000,1011,1013,1024` | `0 ms` | `12 ms` | bounded, contains 0 |
| asymmetric | `1000,1050,1052,1053` | `+24.5 ms` | `26.5 ms` | bounded, contains 0 |
| above bound | `1000,3510,3512,1022` | `+2500 ms` | `11 ms` | upper `2511 ms`, refuse |
| crosses bound | `1000,3100,3102,2202` | `+1500 ms` | `601 ms` | upper `2101 ms`, refuse |
| quantized LAN | `1000,1000,1000,1000`, then `2000,2000,2000,2001` | `0 ms`, then `-0.5 ms` | `1 ms`, then `1.5 ms` | both bounded; `0 ms` minimum accepts `1 ms` RTT |
| slow, intersecting | `1000,1000,1000,1000`, then `2000,2005,2005,2010` | `0 ms`, then `0 ms` | `1 ms`, then `6 ms` | both bounded; the 10 ms sample publishes its own interval and stays out of the window |
| responder step | any `t3 < t2` | n/a | n/a | `Unknown` |
| excessive RTT | network RTT `2001 ms` | n/a | n/a | `Unknown` |

Acceptance for the later measurement PR:

```bash
cargo test -p plurxd clock_offset::tests::four_timestamp_contract
cargo test -p plurxd clock_offset::tests::step_resets_minimum_delay_window
cargo test -p plurxd clock_offset::tests::zero_then_one_ms_recovers
cargo test -p plurxd clock_offset::tests::expired_minimum_cannot_poison_window
cargo test -p plurx-core --features hiqlite-store \
  cluster::clock::tests::local_discontinuity_invalidates_generation
```

The second test seeds a low-delay sample, advances the peer by 15 seconds,
then supplies another low-delay sample. The conservative intervals are
disjoint, so the old eight-sample window is cleared and the new sample is
selected in that round.

The local-discontinuity test has four deterministic schedules: a forward step
after a bounded observation but before the next probe; a step between `t1` and
`t4`; a step after membership obtains its ticket but before its proposal; and
the same step applied to every peer so relative offsets remain zero. All four
must invalidate the ticket generation before an irreversible operation.

### 5.3 M2 — fix the refusal and rollout decisions

The decisions are final for follow-on planning:

1. **Compare the upper bound.** Allow only when
   `abs(offset) + uncertainty <= 2_000 ms`; an interval crossing the bound is
   not evidence of safety.
2. **Fail dangerous acquisition closed on `Unknown`.** Takeover, expiry scan,
   join, admission and promotion refuse; renewal, serving, self-fencing and
   target removal under §3.5's target-excluded proof remain available.
   `/readyz` remains ready on `Incomplete` so a mixed deployment does not drain
   the fleet.
3. **Keep the refusal node-local.** The Store primitive accepts a caller-bound
   `now_ms` as today; it does not receive or reinterpret clock evidence.
   `ClusterClockGuard` lives in `plurx-core`, so membership entry points can
   refuse before writing lifecycle intent while the daemon remains the only
   component that performs probes.
4. **Do not widen authentication.** The probe uses the existing 30-second
   exact-request path. The five-second internal-read path is evidence that the
   guard must act earlier, not a window to change.
5. **Use no enablement gate.** Measurement and enforcement are separate
   reviewed releases. Developer readiness explains state but cannot change it.

Acceptance for the later enforcement plan:

```bash
cargo test -p plurxd media_sessions::tests::takeover_clock_guard
cargo test -p plurxd http::tests::readiness_clock_guard
cargo test -p plurx-core --features hiqlite-store \
  cluster::membership::tests::change_refuses_unbounded_clock
cargo test -p plurx-core --features hiqlite-store \
  cluster::membership::tests::unreachable_learner_removal_preserves_fence
cargo test -p plurx-core --features hiqlite-store \
  cluster::membership::tests::lost_follower_removal_preserves_quorum
```

The takeover test covers `NoPeers`, a safe upper bound, an interval crossing
2 seconds, a certain violation, and `Incomplete`. The readiness test requires
two consecutive violating rounds for `503` but stays `200` through
`Incomplete`. The membership test asserts one stable typed refusal code.
The two removal tests seed an `Unknown` target and bounded survivors. They
prove the target exception occurs only after the durable fence and existing
unreachable/target-applied proof, while an unrelated unknown survivor, lost
quorum or generation change still refuses.

### 5.4 M3 — pin the replicated-clock rule

Later runtime work extends the existing SQL guard; it does not move time into
SQLite. A source census covers session and membership statements, and a
two-voter fixture proves that one caller-bound timestamp replays identically.

Acceptance for that implementation plan:

```bash
cargo test -p plurx-core --features hiqlite-store store::replicated
cargo test -p plurx-core --features hiqlite-contract-tests \
  replicated_auth_schema_and_writes_bind_every_clock_value
```

Replacing one bound timestamp with `unixepoch('subsec')` must make the first
command fail.

### 5.5 M4 — record the evidence gate

The measurement release contains the route, prober, filter, metrics, advisory
Developer fields and no refusal call site. Its fleet evidence must exist before
an enforcement plan is claimed.

```text
GPT prompt (fleet): With <measurement-sha> on lab1-lab3, leave the fleet idle
for one hour. From each node provide `curl -s localhost:32400/metrics | grep
plurx_cluster_clock_`, `chronyc tracking`, and `chronyc sources -v`. Report
the distribution of abs(offset), uncertainty, abs(offset)+uncertainty,
Unknown rounds, and authority reads attributable to the clock route. Then
load lab3's network path for 60 seconds with an ordinary media encode and
repeat the readout. Do not step any host clock in this measurement phase.
The enforcement plan may proceed only if every healthy upper bound remains
below 2,000 ms and the probe's authority-read rate matches the design.
```

After enforcement exists in a disposable lab deployment, its acceptance is
24 hours with healthy refusals flat, followed by an approved 15-second clock
step proving that no session changes owner, takeover/expiry/membership refuse,
readiness drops after two violating rounds, and recovery occurs after clock
discipline returns. The drill includes one single-node step and one common-mode
step on all three lab voters; the latter must be caught by local continuity
even though every relative offset remains near zero. That destructive drill is
not authorized by this design PR and must name its operator and recovery
procedure before execution.

## 6. Verification and rollout

This design PR changes documentation and a Python design-contract test only,
so it does not establish a Rust compile loop or run a broad unit suite. Its
local acceptance is the docs index, link contracts, formatting, the static
source checks in §5.1, and the executable arithmetic/lifecycle model added for
the sole-review disposition:

```bash
python3 -m unittest tests.operations.test_clock_skew_guard_design
```

That Python model is a design contract, not the runtime implementation. The
later Rust tests in §5 must consume the same fixtures before either release is
eligible to merge.

The eventual rollout has two release boundaries:

1. **Measurement release.** Older peers return `404`; the prober records
   `Unknown`. No production decision consults the observation, so mixed
   versions do not change behaviour.
2. **Enforcement release.** It is proposed only after the M4 fleet record is
   attached to its own plan. Mixed versions make observation `Incomplete`,
   which refuses new ownership/membership actions but does not make readiness
   fail. Rollback is a reviewed binary rollback, not a per-node switch.

Silence is not evidence of synchrony: a missing, expired, rejected or invalid
probe is always represented as `Unknown`.

## 7. Decisions made and evidence still missing

There are no unresolved protocol decisions in this design boundary.

1. **Host type is evidence, not a branch in the protocol.** Record whether
   lab1-lab6 are bare metal or can receive a hypervisor resume step in the M4
   fleet artifact. The four-timestamp exchange and interval-reset rule are the
   same either way.
2. **The filter is eight samples at ten seconds, with discontinuity reset.**
   A step does not wait 80 seconds because disjoint intervals clear the old
   window. M0 may show this cadence is too expensive, but it does not silently
   change the safety rule.
3. **Expiry refusal is node-local.** The Store does not accept clock evidence
   and does not evaluate a second clock. Passing evidence into replicated SQL
   would widen the state-machine contract without improving the caller's
   proof.
4. **Authentication windows stay 30 seconds and five seconds.** The probe
   uses the former; it does not create a 120-second exception or trust an
   unsigned rejection timestamp.
5. **Chrony is corroborating fleet evidence only.** The daemon does not spawn
   `chronyc`, parse its output, or enforce the runbook's absolute 250 ms UTC
   rule. Relative peer offset is the ownership protocol's input.
6. **Dangerous decisions use a two-generation ticket.** The local
   wall/monotonic generation detects a process clock discontinuity; the state
   generation detects roster and peer-evidence changes. Both are checked at
   decision time and immediately before CAS/proposal, because a safe snapshot
   taken before an await is not authority afterward.
7. **Removal excludes only its fenced target.** Admission and promotion need
   complete clock coverage. Removal may ignore the target after the shipped
   target-applied or authoritative-unreachable proof, but never ignores an
   unknown survivor, a lost quorum, a missing fence or a generation change.

The remaining blockers are observations: M4's per-voter offset, uncertainty,
Unknown-rate and authorization-cost readout; confirmation of the lab hosts'
clock-discipline environment; and an explicitly approved disposable-lab clock
step after enforcement exists. None has been performed or implied by this
design PR.

---

## Execution log

Executing sessions append one row per logical milestone in the one K-06 plan
PR (see the
[work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) for the
claim protocol). **Model** is the runtime's exact model identifier;
**Session** is the session id or URL; the same two values are commit trailers
`Agent-Model:` / `Agent-Session:` on every commit of the branch.

| Date | Model | Session | Milestone | PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-10-01 | gpt-6.1-sol | agent:/root/s14_resume_sol61 | E0 preparatory pure policy | `codex/k06-pure-clock-policy` | Coordinator's dated sequencing ruling above permits source preparation, not active consumers. Core-only typed acquisition/revalidation and completed-positive-round readiness facts; measurement remains automatic and measurement-only. Identified observation, active consumers and final qualification remain open. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/p01_builder | M0-M4 design | [#430](http://forge.lan:3000/noirr/plurx/pulls/430) · `1ddfe0c26` | Reconciled the existing signed request timestamp, distinct 30 s/5 s auth windows, authenticated response body, conservative upper-bound decision, discontinuity reset, no-gate rollout split and executable follow-on evidence. No runtime behaviour or fleet result is claimed. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/p01_builder | sole-review disposition | [#430](http://forge.lan:3000/noirr/plurx/pulls/430) · `1318972bb` | Added synchronous wall/monotonic continuity plus decision/state generations; split acquisition from fenced target removal; floored and time-expired the delay filter; and added executable common-mode, decision-race, removal and 0→1 ms fixtures. Runtime and fleet evidence remain unclaimed. |
| 2026-09-30 | gpt-6.1-sol | agent:/root/dashboard_remaining_count_sol61 | original-design receipt and required runtime handoffs | `codex/k06-runtime-handoffs`, docs-only continuation | [#430](http://forge.lan:3000/noirr/plurx/pulls/430) final head `1fffa4dbafccc1f7ee06b0a807d482df13afb588` and landing `02c7760e2486e09e84d390e0b40b35f64449d53d` share tree `28f1ee1eda8e8f23f0d8ff4af2698f0865011aa9`; both design and Python model are unchanged at effort `f319fa779`. Sole review [3360](http://forge.lan:3000/noirr/plurx/pulls/430#issuecomment-3360), disposition [3368](http://forge.lan:3000/noirr/plurx/pulls/430#issuecomment-3368) and final CI-only timeout correction [3405](http://forge.lan:3000/noirr/plurx/pulls/430#issuecomment-3405) are retained. Final-head [gate UI 2533](http://forge.lan:3000/noirr/plurx/actions/runs/2533) / API 2551 passed scope, preflight, Rust, Windows and Main promotion; irrelevant web/mobile jobs skipped. Current baseline's design/index/status checks passed 12 tests. Section 5's two separately owned runtime handoffs are now documented; owners remain unclaimed, enabling-policy conflict awaits a human ruling, and no runtime, fleet, drill or final effort qualification is claimed. |
