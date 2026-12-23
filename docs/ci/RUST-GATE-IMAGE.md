# The Rust gate's image, pool and parallelism

**Status:** built · Added 2026-11-12 (PR #1550) · Owner: `docker/Dockerfile.rust-gate`,
`.forgejo/workflows/rust-gate-image.yml`, `scripts/rust-gate-image`

The main fast lane, the full CI workflow, and the effort compile lane
use this image. Fresh Firecracker workers pull the digest from the fleet
registry.

## What the job does now

1. **Verifies its container limits** before any tool runs (20 GiB memory, no
   swap, 4 CPUs on `0-3`, 4096 PIDs), exactly as before.
2. **Runs in a pinned image**, `noirr/plurx-rust-gate@sha256:…` from the fleet
   registry. The image already holds the Ubuntu 24.04 build packages,
   FFmpeg 6, Node 22.23.4 and Rust 1.97.1 with rustfmt and clippy, so the job
   no longer runs `apt-get` or downloads a toolchain.
3. **Refuses a stale image.** The image records the sha256 of the
   `docker/Dockerfile.rust-gate` it was built from; the job compares it with the file
   in the checkout and fails with the bump instructions when they differ.
4. **Sizes Cargo from the container.** `scripts/ci-cargo-jobs --profile check`
   reads the job's own `cpu.max` and `memory.max` and sets
   `CARGO_BUILD_JOBS`. Where the container has at least 90% of the machine's
   memory, as in a leased VM, that is up to 4 jobs in 20 GiB: the gates'
   four jobs peaked at 13.7 to 18.1 GiB with page cache and never reclaimed
   at the limit. The unit archive build of the same workspace gets 2 there,
   because it also builds the test binaries
   ([RUST-UNIT-ARCHIVE-VM.md](RUST-UNIT-ARCHIVE-VM.md)). On a runner that
   shares its machine or slice it stays at one job per 12 GiB, so one:
   concurrent Clippy drivers have exhausted a shared carrier's memory. A step
   after the build, failed or not, prints its jobs, peak memory (page cache
   included), OOM kills and memory stall time. Full CI (`ci.yml`) pins one job.
5. **Type-checks once.** The fast gate runs `make fast-rust-gate`: format and
   spike-lock checks, one all-target Clippy pass with `-D warnings`, and the
   vendored hiqlite Clippy. It used to run `cargo check --all-targets` first
   and then Clippy over the same targets; Clippy's driver is rustc plus lints,
   so the check pass compiled the workspace a second time for nothing. The
   effort and full CI lanes keep `make effort-rust-check` for their compile stage.
6. **Type-checks the macOS binaries** with `scripts/check-macos-cross`
   ([MACOS-CROSS-CHECK.md](MACOS-CROSS-CHECK.md)), main fast lane only.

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
  `docker/Dockerfile.rust-gate`,
  `tests/workspaces/**`, `tests/support/**`, `vendor/**` and the module itself.
- **Lookup.** `fast Rust gate: reuse` runs on a `general` runner before a compile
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

## Bumping the image (one command per step)

Edit `docker/Dockerfile.rust-gate`, commit and push the branch, then:

```sh
scripts/rust-gate-image publish          # dispatches rust-gate-image.yml on this branch, waits, prints the digest
scripts/rust-gate-image pin sha256:<it>  # rewrites the pin in every lane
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

## Why the gate stays on the nonvoter compile pool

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

media1 is a production voter (`validation/runner-fleet.toml`), and a
swapping, CPU-unbounded build on a voter is the shape behind the 2026-11-01
leader losses ([PLAYBACK-QUORUM-GAPS-RCA.md](../cluster/PLAYBACK-QUORUM-GAPS-RCA.md)).
The verification step refuses that container, as it should, so routing the
gate there would only turn every run that lands on media1 red. No existing
label selects lab5's high-CPU runners without also selecting media1.

The gate therefore stays on `ci-nonvoter-compile-amd64` and gains from the
image, the single type-check and `-j4`. Using the high-CPU runners needs a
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
