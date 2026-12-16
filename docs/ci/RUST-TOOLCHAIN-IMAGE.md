# The daemon build's Rust toolchain image

**Status:** built · Added 2026-12-13 · Owner: the `build-toolchain` stage of
`Dockerfile`, `.forgejo/workflows/rust-toolchain-image.yml`,
`scripts/rust-toolchain-image`

The `package and smoke` job of full CI compiles the daemon from
`Dockerfile.binaries`, the binary-only derivation of `Dockerfile`. Its
compiler now comes from a digest-pinned image in the fleet registry. The job
no longer downloads a Rust toolchain.

## What failed, and why

The build stage used to install the toolchain itself:
`RUN rustup toolchain install` after `COPY rust-toolchain.toml`. Docker reuses
that layer only while the builder still holds it. On the arm64 packaging guest
it never did, so every run downloaded the compiler from
`static.rust-lang.org`, and that download is where the job failed.

Six consecutive arm64 `package and smoke` jobs, 2026-12-13 15:39 to
2026-12-14 02:09 UTC, from their job logs:

| Job | Toolchain step | Result |
|---|---|---|
| 153069 | ran; `rustc` download failed after 84 s | failed |
| 153841 | ran; `clippy` download failed after 135 s | failed |
| 154028 | ran, 9.7 s | passed; compile 69 min |
| 154123 | ran, 9.0 s | passed; compile 66 min, cold |
| 154999 | ran; `rustc` download failed after 100 s | failed |
| 155380 | ran; `rust-std` download failed after 319 s | failed |

The step ran in all six. It was never `CACHED`, including in 154123, which
followed a pass on the same builder 35 minutes earlier.

**Why the layer was gone.** The job ends with
`scripts/ci-buildkit-prune "$BUILDER_NAME" 50`. The script takes the smaller
of that argument and the guest's `PLURX_CI_BUILDKIT_MAX_GB`, which
[RUNNER-DISK.md](RUNNER-DISK.md) records as 10. One passing build leaves more
than that: the prune after 154028 listed 27 records and 15.34 GB, the one
after 154123 listed 32 records and 14.6 GB. Both lists hold the two Cargo
target cache mounts (6.59 GB and 3.03 GB) and layers used two minutes
earlier. A cap below one build's footprint removes what the build just made,
so the next run starts with neither the toolchain layer nor a warm target
directory. The 66-minute cold compile in 154123 is the same effect.

**Not established.** The guest's live `PLURX_CI_BUILDKIT_MAX_GB` and disk
size were not read (the host was not accessed). The prunes after the failed
jobs 153841 and 154999 removed 5.6 GB and 9.6 GB, each under 10 GiB, which
the cap alone does not explain; the script's free-space floor
(`--min-free-space`) is the likely second bound. Why the guest's downloads
from `static.rust-lang.org` stall is also unknown. The four failures stalled
for 84 to 319 s, and the same runs' first channel lookup took 0.9 to 18.9 s
against 0.8 s in the passes.

## What the job does now

1. **`Dockerfile` has a stage of its own for the compiler.** `build-toolchain`
   starts from the pinned `rust:1-bookworm` digest, copies
   `rust-toolchain.toml` and installs that toolchain. `build` starts
   `FROM build-toolchain`. A plain `docker build .` still works anywhere and
   installs the toolchain as before.
2. **The published image is that stage.** `rust-toolchain-image.yml` builds
   the stage natively for amd64 and arm64, labels each image with the recipe
   hash, and pushes one index to `noirr/plurx-rust-toolchain` in the fleet
   registry. `Dockerfile` records the index digest and the recipe hash in two
   comment lines above the stage.
3. **`package and smoke` substitutes the image for the stage.** Its compile
   step passes
   `build-contexts: build-toolchain=docker-image://<registry>/noirr/plurx-rust-toolchain@sha256:…`.
   BuildKit replaces a stage with a named context of the same name, so the
   stage's `RUN rustup toolchain install` is not executed and the base is
   pulled by digest from the fleet registry. The reference comes from
   `scripts/rust-toolchain-image reference`, which reads the pin in
   `Dockerfile`; no workflow repeats the digest.
4. **A stale pin fails before the compile.** The recipe hash covers the
   stage's instructions and `rust-toolchain.toml`.
   `scripts/rust-toolchain-image check` (run by `tests/operations`) fails
   when the recorded hash is not this tree's, and `pin` records only the
   hash a publish run printed, when it is this tree's. That contract reads
   the two comment lines, not the registry. What ties the digest to the
   recipe is the job: it reads the pulled image's label with
   `require-published` and refuses an image built from another recipe. The
   `build` stage sets `RUSTUP_AUTO_INSTALL=0` and checks
   `rustc --version` against `rust-toolchain.toml` first, so a wrong
   toolchain stops the build instead of starting a download.

The build still uses the network for two things: BuildKit resolves the
`# syntax=docker/dockerfile:1` frontend from Docker Hub, and Cargo fetches
crates when its registry cache mount is empty. The registry mount survived
the prune in both passing jobs above (compilation began 1.3 s into the step
with no download lines). It is held only by the builder cache.

## Bumping the toolchain (one command per step)

Change `rust-toolchain.toml` or the `build-toolchain` stage, commit and push
the branch, then:

```sh
scripts/rust-toolchain-image publish                   # dispatches rust-toolchain-image.yml on this branch, waits, prints the digest and the pin command
scripts/rust-toolchain-image pin sha256:<it> <recipe>  # records the digest and the recipe it was published for; refused unless that is this tree's
git commit -am 'ci(package): pin the toolchain image built from <change>'
```

`publish` needs the git-ignored `scripts/ci-failures.fleet.json` (forge URL,
repository and token file; copy `scripts/ci-failures.fleet.example.json`).
`FORGEJO_TOKEN` in the environment stands in for the token file only. The
workflow's `probe` jobs then run the
consumer's checks against the registry's copy on both architectures: the
recipe label, and the head of the real `Dockerfile.binaries` built with
`--network none` against the published index. Pin only a digest whose probes
passed. Every attempt of a publish run pushes its manifests and its index
under tags that name the attempt and are never written again, so a re-run or
a later publication does not take a pinned digest's tags away.

The arm64 leg of `build` is the one place the compiler is still downloaded on
that guest. It runs once per toolchain change, outside every qualification
run. If it fails on the download, dispatch it again.

To roll back, revert the change to the stage or `rust-toolchain.toml` and
`pin` the previous digest with the recipe recorded beside it in git history.

The release publisher (`publish-release.yml`) derives the same
`Dockerfile.binaries` and passes no build context, so a release still runs
the stage and downloads the compiler.

## The Apple-silicon concurrency group

`ci.yml` used to give `apple`, `android_device` and `package_smoke` the
job-level group `plurx-apple-silicon-heavy`, and the documents said it kept
the Apple tests and the arm64 packaging guest from running together on the
laptop. It never did. Forgejo 17.0.1 stores a concurrency group on a run
(`models/actions/run.go`) and has none on a job (`models/actions/run_job.go`);
a job-level `concurrency:` is accepted and ignored, as it was on Forgejo 16
for the browser gates. In all six runs above the Apple job and the arm64
packaging job received their tasks in the same second and ran together.

The group is removed from the three jobs and the operations contract refuses
its return. Nothing replaces it: the Apple job and the arm64 packaging job
overlap on the laptop, as they always have. Both passing runs overlapped too,
so the overlap is not shown to cause the download stalls. It is also not
excluded. A `needs:` edge between the two would serialize them at the cost of
the longer job's wall time on every full run; that is the owner's call.

## For the runner's owner

Nothing here changes a host. Two host-side facts decide how long this job
takes and are recorded for the owner:

- **The cache cap is below one build.** With the cap at 10 GiB and one build
  at 14.6 to 15.3 GB, every arm64 packaging run compiles cold (66 to 69
  minutes). A cap above one build's footprint, where the guest's disk allows
  it, would let the Cargo target mounts survive between runs.
- **The guest's outbound downloads stall.** The toolchain no longer depends
  on them during a run. Crate downloads still would if the registry mount
  were ever pruned.
