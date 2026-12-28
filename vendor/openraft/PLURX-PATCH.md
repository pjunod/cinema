# Vendored OpenRaft 0.9.25

This directory is the crates.io `openraft` 0.9.25 package, the exact release `Cargo.lock` resolved
before vendoring (checksum `a97014fb78acb77be3a40ac2da305f6dd3a6b243f3a908ace87d29b3972eaafd`, kept in
`registry-provenance.lock` for the weekly advisory scan). It is licensed MIT OR Apache-2.0. The
published package ships no license file, so `LICENSE-APACHE` carries the Apache-2.0 text it is
redistributed under. `Cargo.lock` is the package's own lock, kept so the crate's unit tests build
offline. The first commit that added this directory is the unmodified package, so `git diff` against
it shows exactly this patch.

**Owner:** Paul Junod (repository owner).

| # | Patch | Kind | Upstream | Drop condition |
|---:|---|---|---|---|
| 1 | Pre-vote before a timer-driven election | plurx policy | — | Never as a Plurx requirement; retire this implementation once the OpenRaft 0.10 port (C5, `docs/cluster/OPENRAFT-010-EVALUATION.md`) enables native pre-vote over an authenticated, negotiated RPC and the mixed-version case passes. |
| 2 | Queue committed entries as log ranges, not in memory | generic bug | pending M6 | Upstream release bounds what waits for a state machine that cannot apply, and keeps a queued entry readable until it is applied. |
| 3 | Added delay before this node's own election | plurx policy | — | Never; Plurx makes a voter whose storage refuses entries campaign last, and OpenRaft 0.9 offers only an on/off switch. |

## Row 1: pre-vote

- **What it fixes.** In 0.9.25 an expired election timer calls `Engine::elect`, which raises the
  term at once. A voter whose runtime was stalled sees an expired timer on resume even though the
  leader stayed healthy. Its higher vote reaches the leader on an append response, and the leader
  steps down. The fleet measured this on 2026-11-23: an 84 s voter stall deposed a healthy leader,
  and two terms followed (`docs/cluster/C4-PREVOTE-BUILD.md`).
- **The mechanism.**
  - In a multi-voter membership the tick now calls `Engine::handle_election_timeout`. That starts a
    pre-vote round (`engine/pre_vote.rs`) and emits `Command::SendPreVote`. The local vote, term and
    server state do not change.
  - Peers answer through `Raft::pre_vote` → `RaftMsg::RequestPreVote` → `Engine::handle_pre_vote_req`,
    which applies the vote request's lease, log and vote checks without updating anything. A leader
    always refuses.
  - Only a joint quorum of grants leads to the unchanged `elect()`.
  - A round is discarded once the local vote, its modification time or the effective membership
    changes, for example when a live leader's heartbeat arrives mid-round.
  - A failed round cannot reset the vote timer, so rounds are paced by one election timeout from
    the previous round's start.
  - A refusal at a higher term is adopted, non-committed, as a refused real vote is, so two
    survivors behind a lost campaign cannot refuse each other forever.
  - A round in flight ends without electing once elections are disabled or the node stops being a
    voter.
- **What stays the same:**
  - a single voter elects at once;
  - `Trigger::elect` (Hiqlite patch 4, the C2 shutdown handoff) still calls `elect()` directly;
  - the vote and append RPCs, leader lease, timers and storage format are unchanged.
- **Network.** `RaftNetwork::pre_vote` returns `Ok(None)` by default, meaning the target cannot
  answer pre-vote, and that counts as a grant so an older peer never blocks an election, except
  from the committed leader this node last followed. A timeout or transport error is no grant. Hiqlite patch 37 negotiates the RPC per Raft stream.
- Unit tests: `engine::tests::pre_vote_test` (the measured stall, stale rounds, peer checks, quorum
  and joint quorum, unsupported peers, pacing, triggered elections, higher-term adoption, the
  greater-log delay, and source checks that the tick and the response handler are wired).

Files: `src/engine/pre_vote.rs`, `src/engine/tests/pre_vote_test.rs`, `src/engine/mod.rs`,
`src/engine/engine_impl.rs`, `src/engine/command.rs`, `src/engine/engine_output.rs`,
`src/core/raft_core.rs`, `src/core/raft_msg/mod.rs`, `src/core/notify.rs`, `src/raft/mod.rs`,
`src/network/network.rs`.

## Row 2: bounded apply queue

- **What it fixes.** `Command::Commit` read its entries at once and put them on the unbounded
  channel to the state machine worker. While Hiqlite row 43 holds an entry its storage refuses,
  that channel kept every later committed entry in memory.
- **The mechanism.** `ApplyQueue` keeps index ranges. One range is with the worker, plus one for
  each other state machine command queued behind it. Everything committed meanwhile is one pending
  range. The worker reads the log itself, at most 64 entries at a time through
  `limited_get_log_entries`, which the Hiqlite WAL also ends at 4 MiB (its row 8). So at most one
  chunk is in memory; a single larger entry is read alone.
- **A range must be readable in full.** A missing or short read is fatal, never skipped. Installing
  a snapshot purges the log it covers, so that purge now waits until the install is done, and with
  it every entry queued before it. This matters when a hold starts during a snapshot transfer; a
  transfer cannot begin during one, because it goes through the same worker. No other purge waits:
  that would stop heartbeats and votes for as long as an entry is held.
- **Not covered:** the re-apply at startup reads 64 entries at a time with no byte limit, as before.
- **Answers.** Each chunk answers its callers (`Response::ApplyPart`); only the last one finishes
  the command. `finished_sm_seq` never moves back when a snapshot build ends late.
- **What stays the same:** the order of state machine commands, and what counts as applied.
- Tests: `core::sm::apply_queue::tests`, `core::sm::worker_test` (needs `--features storage-v2`).
  The `snapshot` case of `plurx-cluster-check held-leader` shows that a held voter recovers after
  the leader compacts past it. A hold that starts during a transfer has only the unit test.

Files: `src/core/sm/apply_queue.rs`, `src/core/sm/worker.rs`, `src/core/sm/worker_test.rs`,
`src/core/sm/mod.rs`, `src/core/sm/command.rs`, `src/core/sm/response.rs`, `src/core/raft_core.rs`,
`src/raft/mod.rs`.

## Row 3: election delay

- `RuntimeConfigHandle::elect_delay` adds a duration to the election timeout checked by the tick.
  It is separate from `elect`, so ending a hold never re-enables a node that is stopping.
- A sole voter still elects at once, and `Trigger::elect` ignores the delay.
- Hiqlite row 44 sets it. The `last-resort` case of `plurx-cluster-check held-leader` shows that a
  delayed voter waits out the delay and still wins when no other can.

Files: `src/config/config.rs`, `src/raft/runtime_config_handle.rs`, `src/core/raft_core.rs`.

Cargo records this package as path-sourced, which means cargo-audit skips it. `scripts/vendor-audit-lock`
restores its registry source and checksum from `registry-provenance.lock` before the second advisory
scan. That must remain until this directory is removed.

Source: <https://crates.io/crates/openraft/0.9.25>
