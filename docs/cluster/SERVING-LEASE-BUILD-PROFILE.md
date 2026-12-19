# Serving-lease expiries on lab builds: the build profile, not the lease

**Status:** decided. Lab arms that judge serving authority run release
builds. Recording the quorum confirmation before the leader's apply is
deferred to its own slice. · **Companion to:**
[PLAYBACK-QUORUM-GAPS-RCA.md](PLAYBACK-QUORUM-GAPS-RCA.md) §3.1 (C1b) and §6 ·
**Written:** 2026-12-18

## 1. What was seen

On lab3, a daemon with no partition and no voter loss lost serving
authority 1–11 times in each 70 s playback run. Each lapse that overlapped a
new playback's create made it answer HLS 503 (`the local worker lost
authority before shared-cache pinning`). Running sessions survived inside
`SERVING_FENCE_SESSION_GRACE`.

## 2. Why

The serving lease (`QUORUM_WATERMARK_LEASE`, 1 s) is refreshed every 500 ms
by a quorum-watermark sample (`QUORUM_WATERMARK_TIMEOUT`, 750 ms). hiqlite
records the confirmation only after the leader has applied the read index.
A slow leader apply therefore delays every sample, and one sample slower than
about 500 ms lets the lease lapse while it is still in flight (C1b).

The lab daemon was a development build. Development builds compile SQLite,
hiqlite and openraft at `-O0`; the workspace only optimises argon2, blake2
and sha2 in the dev profile. Lab3 applies took 200–1226 ms, even for single
executes on an idle node. Disk is ruled out: the state machine runs with
`synchronous=OFF`.

## 3. Evidence

| Arm | Build | Cold-start trials passed | HLS create 503s | Authority expiries per run |
|---|---|---|---|---|
| Baseline, before #2353 | dev | 10/10 | 9 trials with one | 1–5 |
| #2353 at 152fad731f | dev | 7/10 | 4 trials with 1–3 | 4–11 |
| #2353 (two arms) | release | 10/10 each | 0 | — (three internal recoveries each) |
| A production voter | release | — | — | 0; at most one slow apply a minute |

The dev arm of #2353 ran on a host that was flapping about twice as often as
in the baseline, so the comparison between dev arms is confounded. The
release arms are not.

## 4. Decision

- **Judge serving authority on release builds.** A lab arm that measures
  authority expiries, fence 503s or create admission runs a release
  `plurxd`, as production does. A `-O0` storage engine produces slow applies
  that production never has. Optimising those crates in the dev profile was
  considered and not taken: it would still differ from what ships, and it
  would slow every development build.
- **Do not size the lease from apply time** (RCA §6). The lease stays below
  the election floor whatever the apply latency is.

## 5. Deferred: confirm before the leader's apply

hiqlite could return the read index as soon as the leader has confirmed it
with a quorum, before its own apply. That is the Raft ReadIndex rule
evaluated locally. Each node still checks its own applied index before it
serves, and a new leader's read index is at or above its blank entry.

The preferred form is a leader-local hiqlite entry point used only by the
leader's own sampler. The wire handler and `DB_LOCAL_READ_PROTOCOL_VERSION`
stay as they are. A protocol bump would disable the ring, retention and
bounded reads during a mixed-version window.

It narrows C1b on a slow leader, but it would not have removed the lab3
expiries: a 1226 ms apply still fences. It is its own slice and needs:

- an audit of the gates that require zero apply lag, because a leader's
  newest watermark will then briefly show a non-zero lag under writes. They
  are in `membership.rs` (`bounded_read_ready` and its siblings) and
  `membership_api.rs`;
- tests showing that the leader is eligible only after its own apply, and
  that a new leader holding unapplied entries from an earlier term is not
  eligible.
