# Rust unit shards on CI Fleet's scheduler

**Status:** built, switch off · Added 2026-12-09 · Owner: Claude (effort
E-88E18700D4) · Code: `.forgejo/workflows/rust-units.yml` (`shard`),
`validation/runner-fleet.toml` (`[[ephemeral_jobs]]`); the VM side is
noirr/ci-fleet's Firecracker scheduler. The switch stays off until the
scheduler's shard slots can carry a full run at least as fast as the `general`
pool (below).

`Rust units shard i` is the third job of the PR-time Rust unit stage
([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §1). This page is its route to
CI Fleet's resource-matched scheduler.

## The route

The shard job's `runs-on` is routed by the repository variable
`CI_FLEET_RUST_SHARDS`. Unset, or any other value, every shard asks for the
static `general` pool as before. Set to `firecracker`, every shard asks for
`ci-fleet-plurx-shards-v1`, which no persistent runner carries. CI Fleet's
scheduler sees the waiting shard, picks an enrolled slot with room for the
shard's catalog profile, registers a one-job runner with that label and
boots a fresh Firecracker VM for it. Forgejo reports the pickup by that
runner's UUID; the VM and its registration are removed after the job.

`make operations-check` holds the route: the job must use its roster entry's
own variable, value and label, and fall back to a label set a rostered runner
carries.

## Trust, placement, size and egress

- **Trust.** `same_repository`: any pull request from this repository's own
  branches, as the persistent runners run them. CI Fleet refuses forks, runs
  that need approval and runs on deleted refs.
- **Where.** Only the slots the scheduler policy lists in `hosts`: today one
  non-voter slot of 7 vCPU and 24 GiB (two shards or one compile at a time).
  The heavy slot on a production voter serves the same VM image but is not
  listed, so a shard never runs on a voter.
- **Size.** The catalog profile: 3 vCPU, 9 GiB, 24 GiB disk, no swap. The guest gives the
  container its vCPUs and its memory minus 2 GiB: the 3 CPUs and 7 GiB the
  job declares, without the `general` pool's 7 GiB of swap.
- **Egress.** The VM has no network card. Forgejo (checkout, registry,
  artifacts) is reached through the slot's relay, anything else only through
  the slot's allowlist. The `plurx-ci` image already carries D-Bus and
  Jellyfin FFmpeg 8, so the shard's one download is nextest's GitHub release
  asset. AWS fan-out (`RUST_UNITS_FANOUT=aws`) needs AWS APIs, so while the
  switch is on the plan never fans out and the shard gets no AWS key.

## When to turn it on

All shards follow the switch together: a `runs-on` is one label set, so a
shard cannot take whichever of the two pools is free. A full run plans about
15 shards. Turn the switch on only when the scheduler's shard slots and its
lease limit can run that many at least as fast as the `general` pool; until
then it is for canaries. Set it back to anything else to return every shard
to the `general` pool at the next run.
