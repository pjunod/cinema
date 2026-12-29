# A voter that cannot start: why it exits instead of staying to vote

**Status:** decided · **Written:** 2026-12-26

A voter whose startup fails after its Raft node is running exits, and its
supervisor starts it again. It does not stay up as a member that votes and
replicates but serves nothing. This page records why, after two voters doing
exactly that cost a cluster its quorum on 2026-12-25.

## The alternative

A "parked" voter would keep Raft running, keep serving fenced, answer `/readyz`
with the reason, and try the failed step again. For Raft itself this is sound
when the failure is a wait, a lag or a fault local to the node. It would still
have to exit on a dead core, a wrong or fenced identity, or absence from the
committed membership.

## Why it is not built

1. **One process gets one admission.** The startup deadline is installed once
   and never replenished, and activation refuses to replace it
   (`migration.rs`, `finish_clock_observation` in `membership.rs`). A retry
   inside the process needs a second admission, which that rule exists to
   prevent. A new process is the retry that already obeys it.
2. **No model covers it.** The specs under `formal/` describe durable jobs,
   operation progress and worker refinement. None has a voter, a startup or the
   serving fence. A voter's behaviour on failed startup may not change without
   that check, so the first cost is a new specification.
3. **The incident's class is now stopped earlier.** A build that fails on every
   start stops at the first voter: the [replacement check](DOCKER-REPLACEMENT-CHECK.md)
   refuses the second. One voter of three restarting leaves a quorum.
4. **The same choice was made for a dead core.**
   [DEAD-RAFT-CORE-EXIT-BUILD.md](DEAD-RAFT-CORE-EXIT-BUILD.md) accepts a visible
   restart loop that ends when its cause does.

A parked voter would also have to stop campaigning, or it could be elected and
then run no leader-only work. That is not a reason against it: Plurx patch 30
(`disable_local_db_elections`) already does it.

## What this leaves open

- Rollouts that bypass the check: `docker compose up -d` by hand, systemd, the
  override, and the first rollout from builds older than the check.
- A failure that depends on data, passes the rollout, and later meets two
  voters restarting together, such as a power cut.

## What would change the decision

- Evidence that one restarting voter unsettles two healthy ones, through
  repeated elections or a lost leader. This was not measured.
- A second loss of quorum from the open cases above.
- A specification of voter startup written for another reason, which removes
  most of the cost.
