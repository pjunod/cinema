# Replacing a voter's container: the check before `docker compose up`

`make docker-up` and `make docker-image-up` ask the running server whether the
cluster can spare it before they replace its container. This page says what the
question refuses, how to override it, and why it is asked this way.

**Status:** built · **Written:** 2026-12-26

On 2026-12-25 one build that could not start was deployed to a second voter
while the first was still down, and the cluster lost its quorum.

## What you see

Once the new image is on the host, `scripts/replace-server` asks. Any voter may
go next, the leader included. It is refused while another voter is down, not
ready, behind or being restarted, and the refusal names that voter:

```text
replace-server: NOT replaced. Cinema on this host is unchanged.
replace-server:   media1 is not ready.
```

It asks for up to half a minute before it takes no for an answer, because a busy
voter is often a moment behind. A yes reserves the restart for two minutes, so
two hosts deploying at the same moment cannot both go ahead. A server that was
already prepared with `cluster prepare-restart` gets a fresh two minutes, and
once it is back and ready it gives the reservation up. The script then waits for the new container. If it
restarts three times, stops or turns unhealthy, the command fails and prints the
last log lines. Fix or roll back that host before deploying another.

| The server on this host | What happens |
|---|---|
| Is stopped, or keeps restarting | Replaced without asking. This is how a build that cannot start is fixed. |
| Is still starting, with nothing listening yet | Replaced. |
| Is standalone, a learner, or the only voter | Replaced. No other voter depends on it. |
| Runs, and another voter is not ready | Refused, naming the voter. |
| Runs but cannot answer, or the cluster has lost its quorum | Refused. It may hold a vote the cluster needs. |
| Runs a build from before this check | Replaced with a warning, because nothing in it can answer. Wait for `/readyz` before the next host. |

To replace it regardless, for one run:

```bash
PLURX_REPLACE_ANYWAY=1 make docker-up
```

## What it does not cover

- `docker compose up -d` typed by hand asks nobody. Use
  `cd deploy && ../scripts/replace-server --no-build` for the same arguments
  with the check.
- The first rollout onto hosts whose running build predates the check is
  protected only by the warning.
- A build that becomes ready and fails minutes later has already let the next
  host go ahead.
- `deploy/pi-setup` undoing its own failed upgrade, on purpose: the server it
  takes away is the one that just failed, and a refusal would leave the host
  half restored. An upgrade that failed before it replaced the server leaves
  that server running.
- Docker servers installed by `deploy/pi-setup`: that image is built standalone
  today, so it has no cluster to ask.
- `scripts/plurx-compose-control`, on purpose: it restarts the same image after
  an operator confirms, and replaces nothing.
- systemd and other supervisors: follow
  [Rolling a code update across voters](../OPERATIONS.md#rolling-a-code-update-across-voters).

## Why it works this way

**The server answers for itself.** The rollout verdict in `plurxd cluster status`
names one follower for the whole cluster and never the leader. A host being
deployed needs an answer about that host, so the check has its own verdict
(`replacement_blockers`). Only the *other* voters can refuse: the target's own
health is never a reason, because replacing a broken server is how it is fixed.

**Three states protect the gap, in turn.** While the old process is going away
it holds the cluster's one planned-outage claim and its fence. Shutdown closes
that fence for good: nothing reopens it before the process exits. After that the other voters
cannot observe it. When the new process answers, it is not ready until it has
caught up. Each of the three refuses a second voter.

**A Unix socket, not HTTP.** The question changes state, and HTTP would need an
admin token on every deploy host. The socket sits in a directory only the
server's own user can enter, which `docker exec` already is. It lives under the
temporary directory because some bind-mounted data directories cannot hold one.

**The build comes first.** `make docker-up` builds, shares the image if the
host shares builds, then asks. The answer is good for two minutes, not for a
compile.

Code: `crates/plurxd-http/src/http/cluster_operations/replacement.rs`,
`scripts/replace-server`. Tests: the `replacement` cases beside that module and
`tests/operations/test_replace_server.py`.
