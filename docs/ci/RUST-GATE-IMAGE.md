# The Rust gate's image, pool and parallelism

**Status:** built · Added 2026-11-12 (PR #1550) · Owner: `docker/Dockerfile.rust-gate`,
`.forgejo/workflows/rust-gate-image.yml`, `scripts/rust-gate-image`

The main fast lane, the full CI workflow, and the effort compile lane
use this image. Fresh Firecracker workers pull the digest from the fleet
registry.

## What the job does now

1. **Verifies its container limits** before any tool runs: no swap, 4 CPUs on
   `0-3`, 4096 PIDs, and 14 GiB memory for the fast gate and the image probe,
   20 GiB for the effort and full CI lanes ([Memory](#memory)).
2. **Runs in a pinned image**, `noirr/plurx-rust-gate@sha256:…` from the fleet
   registry. The image already holds the Ubuntu 24.04 build packages,
   FFmpeg 6, Node 22.23.4 and Rust 1.97.1 with rustfmt and clippy, so the job
   no longer runs `apt-get` or downloads a toolchain.
3. **Refuses a stale image.** The image records the sha256 of the
   `docker/Dockerfile.rust-gate` it was built from; the job compares it with the file
   in the checkout and fails with the bump instructions when they differ.
4. **Sizes Cargo from the container.** `scripts/ci-cargo-jobs --profile check`
   reads the job's own `cpu.max` and `memory.max` and sets
   `CARGO_BUILD_JOBS`. Where the container has at least 88% of the machine's
   memory, as in a leased VM, that is up to 4 jobs in 20 GiB: the gates'
   four jobs peaked at 13.7 to 18.1 GiB with page cache and never reclaimed
   at the limit. The unit archive build of the same workspace gets 2 there,
   because it also builds the test binaries
   ([RUST-UNIT-ARCHIVE-VM.md](RUST-UNIT-ARCHIVE-VM.md)). The fast gate's
   14 GiB container gets up to 2. On a runner that
   shares its machine or slice it stays at one job per 12 GiB, so one:
   concurrent Clippy drivers have exhausted a shared carrier's memory. A step
   after the build, failed or not, prints its jobs, peak memory (page cache
   included), OOM kills and memory stall time.
5. **Type-checks once.** The fast gate runs `make fast-rust-gate`: format and
   spike-lock checks, the standalone Clippy pass beside the macOS type-check
   (6), the all-target workspace Clippy pass with `-D warnings`, and the
   vendored hiqlite Clippy. It used to run `cargo check --all-targets` first
   and then Clippy over the same targets; Clippy's driver is rustc plus lints,
   so the check pass compiled the workspace a second time for nothing. The
   effort and full CI lanes keep `make effort-rust-check` for their compile stage.
6. **Type-checks the macOS binaries** with `scripts/check-macos-cross`
   ([MACOS-CROSS-CHECK.md](MACOS-CROSS-CHECK.md)), main fast lane only.

## Two builds at once

The standalone Clippy pass and the macOS type-check each compile the same chain
of three large crates (`plurx-core`, `plurxd-media-core`, `plurxd-http`), one
after another on one thread. Over ten gates on 2026-12-30 they took 308 s and
302 s at the median, in turn, with two Cargo jobs and mostly one CPU busy.
`scripts/run-together` runs them at the same time.

- **Same memory rule.** The two share `CARGO_BUILD_JOBS`, so in the 14 GiB
  container each gets one job: still two compilers at once. Where the budget is
  one job, or is not a positive number, they run in turn.
- **Both finish and report.** Each one's output is printed whole when it ends.
  Until then a line each minute names what still runs. Either failure ends the gate before the workspace pass, as a failure of the
  first pass already did.
- **Separate target directories.** Cargo locks the host half of a target
  directory even for another platform's build. `scripts/check-macos-cross`
  therefore builds in `macos-cross/` inside the lane's target, where the cache
  keeps, counts and prunes it with the rest. The link `macos-cross-units`
  shows its fingerprints to `scripts/ci-source-times` at the depth that script
  already reads, so heads from before and after this change can share a cache
  disk without voiding each other's source times. The macOS dependencies were already separate from the
  Linux ones; only proc macros and build scripts now exist twice.
- **One cold build per cache disk.** The first gate on a disk builds the macOS
  dependencies again in the new directory. The old `aarch64-apple-darwin/` stays
  until the lane's target is pruned, and heads from before this change use it.

## Reusing a pass

The gate's verdict depends only on files, so a pass is reused wherever those
files are the same: a re-push, the lane requested on a head whose push already
passed, a documentation or web change, another branch or session.
[`validation/rust_gate.py`](../../validation/rust_gate.py) does it with the
unit stage's keys and receipt checks
([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §3 and §4).

- **Key.** One SHA-256 for the whole gate: the unit stage's workspace key (every
  crate, every file Rust names outside its crate, `Cargo.toml`, `Cargo.lock`,
  `clippy.toml`, `rust-toolchain.toml`, `.cargo/config.toml`, the Cargo cache
  action, and `main-fast-lane.yml` with the image digest) plus `GATE_INPUTS`:
  `Makefile`, `scripts/check-standalone-graph`, `scripts/check-macos-cross`,
  `scripts/run-together`, `docker/Dockerfile.rust-gate`,
  `tests/workspaces/**`, `tests/support/**`, `vendor/**` and the module itself.
- **Lookup.** `fast Rust gate: reuse` runs in a light one-job VM before a compile
  VM is asked for. On a proved pass it checks formatting, names the earlier run in
  its summary, and `fast Rust gate` is skipped. If that format check fails, the
  pass is not reused and `fast Rust gate` gives the verdict.
- **Proof.** The forge must show a `main-fast-lane.yml` run for the receipt's
  commit whose one `fast Rust gate` job succeeded and uploaded that artifact,
  and the key computed again from that commit must be equal. Anything missing,
  unreadable or different runs the full gate. `Main promotion gate` accepts a
  skipped Rust gate only when the lookup job succeeded with `reused=true`.
- **Whole gate, not per crate.** The cost to avoid is the VM, and that needs
  every crate to be unchanged. Inside the VM, Cargo's fingerprints already skip
  unchanged crates, and a crate's lints differ between the two passes because
  Cargo unifies features differently in each.
- **Both workspace passes stay.** `-p plurxd` lints the standalone daemon: code
  under `cfg(not(feature = "cluster"))` and `cfg(not(feature = "hiqlite-store"))`
  that the workspace pass, which turns those features on, never compiles.
- **The workspace pass uses `plurxd/cluster-integration-tests`.** It includes
  `plurxd/cluster`. Some Linux tests build only with it, and no other check on
  a pull request compiles them, so in December 2026 one stopped building on
  `main` unnoticed. The change adds no pass: on one VM with 4 Cargo jobs, after
  touching `plurx-core`, the pass took 375 s against 403 s before. These tests
  are compiled and linted here, not run. In exchange, no pull request check
  lints the workspace with `plurxd/cluster` alone: a test helper used only by
  these tests, dead code in that configuration, passes here and fails
  `make lint` on Linux. The unit test build still compiles that configuration.
- **Discarding every pass.** Change `KEY_VERSION` in the module, for example if
  a bad persistent Cargo cache is ever found to have hidden a failure.

`ci.yml` and `effort-ci.yml` run `make effort-rust-check` (`cargo check`), a
different job, and neither reads nor writes these receipts.

## Timings

Fast Rust gate, from the job logs of 2026-11-12 (before) and this PR's
dispatched probe, rust-gate-image run 7483 (after). "Provision" is job start
to the first cargo command; the "before" check column is the separate
`cargo check` pass the gate no longer runs. A cold-cache timing on the new
image was not measured (it needs a wiped runner cache); the image removes the
per-run apt and toolchain provisioning whether the cache is warm or cold.

| | Runner | Provision | Check | Clippy | Total |
|---|---|---|---|---|---|
| before | lab1 guests (`-j1`) | 2.1–2.8 min | 9.2–10.7 min | 10.5–12.1 min | 22.4–25.0 min |
| before | lab5 compile slot (`-j1`) | 2.2–2.6 min | 5.8–6.8 min | 6.6–7.9 min | 14.6–17.4 min |
| after (historical; Forgejo registration 62, now retired) | lab1 guest `gha-lab1-plurx-heavy-02` (`-j4`, warm cache, first pull of the image) | 1.0 min | — | 6.7 min (+0.2 vendored) | 8.2 min |

## Memory

CI Fleet gives a VM job its container's memory plus 2 GiB, so the fast gate's
14 GiB container asks a worker for 16 GiB. Of the two hosts that
fit such VMs, one offers about 49 GiB, which holds two at 18 GiB and three at 16; the
other about 97, which holds five and six when it runs nothing else. "Used" below is the whole guest's
MemTotal − MemAvailable, sampled every 0.5 s, so a shorter spike can be
missed; "container" is the job's `memory.peak`, page cache included.

| Cargo jobs | Gates | Guest used, peak | Container peak | Time |
|---|---|---|---|---|
| 1 | about 160 in 48 h to 2026-12-21 | 7.3 GiB p50, 7.4 p95 | not reported | about 21 min |
| 2 (16 GiB container) | 1, 2026-12-22, fresh Cargo target, 18 GiB VM | 11.1 GiB | 13.5 GiB | 14.1 min |
| 2 (16 GiB container) | 341, 2026-12-27 to -31, 18 GiB VM | 11.5 GiB p50, 13.1 p90, 13.5 max | not collected | not collected |
| 4 (20 GiB container) | 6, 2026-12-21 and 22 | 13.0–15.9 GiB | 14.0–18.0 GiB | 11.5–12.9 min |

- **Four jobs do not fit.** One of the six guests above used
  15.9 GiB, page cache not counted, and the highest of 93 later gates, whose job
  counts were not separated, used 16.6. The container has no swap.
- **Two jobs fit 14 GiB.** The highest of the 341 guests used 13.5 GiB, its own system
  included, so the container used less. The margin is small: when the crates grow, look at
  the kills and stalls that the report below prints.
- **Three jobs have no measurement.**

The other heavy jobs, by the same guest measure (2026-12-27 to -31), and the container each
now takes:

| Job | Runs | Guest used, highest | Container |
|---|---|---|---|
| `check`, each partition of full CI | 45 | 11.2 GiB | 14 GiB |
| `web_layout` | 21 | 8.4 GiB | 10 GiB |
| `cluster_daemon` | 21, 5 with coverage | 8.0 GiB | 10 GiB |
| `worker_control_proof` | 26 | 2.0 GiB | 4 GiB |

### Cargo jobs of full CI's other compiles

These jobs build machine code, which needs more memory per compiler than Clippy
(`plurx-core`: its library 8.0 GiB, its test build 9.8 GiB).

| Job of `ci.yml` | Container | Cargo jobs | Why |
|---|---|---|---|
| `check`, Clippy step | 14 GiB | 2 (`--profile check`) | the fast gate's case: the 39 latest finished gates at this size (to 2027-01-01) had no OOM kill and at most 1 s of memory stall |
| `check`, everything else | 14 GiB | 1 | two compilers can be `plurx-core`'s library and test build, 17.8 GiB |
| `cluster_daemon` | 10 GiB | 1 | one compiler already peaks at 8.0 to 8.7 GiB |
| `web_layout` | 10 GiB | 1 | the same server build as `vod_web`, in half the memory |
| `cluster_wal`, `vod_web` | 20 GiB | 2 (`--profile archive`) | the archive's measured point; not yet measured in these jobs |

Most of each build is one chain, `plurx-core`, `plurxd-media-core`,
`plurxd-http`, `plurxd`, each waiting for the one before it. More jobs shorten it
only as far as one compiler splits its code generation, so expect much less than half.

`Report the build's memory use` prints the container peak and any OOM kill of
every lane gate; the image probe in `rust-gate-image.yml` has no such step. An OOM kill there means that this size is wrong: go back to 16 GiB.

CI Fleet shrinks a gate's VM to 16 GiB by itself, from the container size that the
head declares. Keep its catalog profile for this gate at 22 GiB until no open head
still asks for 16 or 20 GiB: a VM can be made smaller than the profile, never larger.

## Bumping the image (one command per step)

Edit `docker/Dockerfile.rust-gate`, commit and push the branch, then:

```sh
scripts/rust-gate-image publish          # dispatches rust-gate-image.yml on this branch, waits, prints the digest
scripts/rust-gate-image pin sha256:<it>  # rewrites the pin in every lane
python3 -m validation.recipe_pins        # names the recipe pins to review and --write (RECIPE-PINS.md)
git commit -am 'ci(rust-gate): pin the image built from <change>'
```

`publish` needs the git-ignored `scripts/ci-failures.fleet.json` (forge URL,
repository and token file; copy `scripts/ci-failures.fleet.example.json`).
The workflow builds the image on a high-CPU general runner, smoke-tests it,
pushes it under a tag unique to the run (so a pinned digest never loses its
tag), prints `rust-gate-image digest: …`, and then runs the gate itself inside
the new image on the lane's pool. Pin only a digest whose probe job passed.
`scripts/rust-gate-image check` (also run by `tests/operations`) refuses lanes
that pin different digests.

To roll back, `pin` the previous digest from git history.

## Why the gate stays on a bounded nonvoter box

The idle `[self-hosted, Linux, X64, lab, general, high-cpu]` runners (three
on media1, two on lab5) were the intended pool. A probe on 2026-11-12 ran the
gate's container there (media1, `gha-media1-general-02`) with
`--memory --memory-swap --cpus --pids-limit` and read back:

```
memory.max=20401094656        # honoured
memory.swap.max=20401094656   # --memory-swap ignored: may swap up to 19 GiB
cpu.max=max 100000            # --cpus ignored
pids.max=74781                # --pids-limit ignored
SwapTotal: 8388604 kB         # and the host has 8 GiB of swap
```

media1 was a production voter at the time of this measurement. Its replacement,
media2, now holds the vote (`validation/runner-fleet.toml`). A swapping,
CPU-unbounded build on a voter caused the 2026-11-01 leader losses
([PLAYBACK-QUORUM-GAPS-RCA.md](../cluster/PLAYBACK-QUORUM-GAPS-RCA.md)).
The verification step rejects that container regardless of the host's role.

The gate therefore stays on a bounded nonvoter box (since the heavy label
class landed, a one-job CI Fleet VM of `ci-fleet-plurx-heavy-v1`) and gains
from the image, the single type-check and more than one Cargo job. Using the high-CPU runners needs a
host-side change first: their runner or Docker has to apply the job's
`--cpus`, `--pids-limit` and `--memory-swap`. Once a probe there prints
those limits back, moving the gate is a `runs-on` change in the two lanes and
the probe job.

## Cache

Unchanged: `.github/actions/cargo-cache` keeps a bounded runner-local cache
(lane `main-fast-rust` or `effort-rust`) after its free-disk pre-check, and
`cargo-cache-finalize` enforces the budget. The image's toolchain lives in
`/usr/local/rustup`, outside `CARGO_HOME`, so pointing `CARGO_HOME` at the
cache does not hide it. The probe job uses the lane's cache name, so a publish
also warms the cache on the runner it lands on.
