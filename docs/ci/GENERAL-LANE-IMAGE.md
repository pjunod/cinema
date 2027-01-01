# The general lane's image

**Status:** built · Added 2026-11-14 · Owner: `Dockerfile` (stage `ci`),
`.forgejo/workflows/ci-image.yml`, `scripts/ci-image-probe`,
`tests/ci-image-skips.toml`, every workflow job on
`[self-hosted, Linux, X64, lab, general]`, `tests/operations/test_contracts.py`

Applies to every small container job, on `general` or in a light-class VM: the main fast
lane's paperwork, scope, preflight, web and promotion-gate jobs, the Rust unit
stage's select, shard, verdict and gate jobs, and the same kind of job in
`ci.yml`, `effort-ci.yml` and the smaller workflows. For any agent (Claude,
GPT, OpenRouter) or person.

Most of these jobs now run in one-job VMs of the `ci-fleet-plurx-light-v1`
label class, in the same image, without the swap option. A VM cannot reach
npm or PyPI, so TypeScript and NumPy come from the image.

The pinned digest was published from the current `ci` stage by `ci-image.yml`
run 19525 on 2026-12-23, and its probe passed.

## Why

A `general` job can land on any of the fleet's general runners, and those are
not one machine: different distributions, compilers, Pythons and FFmpeg
majors. A job that ran directly on the runner inherited all of it, so the
result of a commit depended on where the job landed:

- PR #1591's preflight compiled a C fixture with `-Werror`; it failed on one
  host's gcc and passed on the others.
- The Ubuntu 24.04 / FFmpeg 6 guests were retired from the lane because host
  jobs behaved differently there.
- Tests gated on a tool (`docker`, `autoconf`) ran on the hosts that had the
  tool and skipped on the others, and the lane was green either way.

The Rust unit shards never had the first two problems: they run in a pinned
image. Every other `general` job now runs in the same one, and the image is
required to run every preflight test.

## What a general job is now

A job still on a `general` runner carries this block. A light-class job has the
class's label and one of its container sizes instead; the rest is the same.

```yaml
    runs-on: [self-hosted, Linux, X64, lab, general]
    container:
      image: ${{ vars.FLEET_REGISTRY || 'fleet-registry.unset.invalid' }}/noirr/plurx-ci@sha256:<digest>
      options: --memory 7g --memory-swap 14g --cpus 3 --pids-limit 4096
      credentials:
        username: noirr
        password: ${{ secrets.CI_REGISTRY_PULL_TOKEN }}
    defaults:
      run:
        shell: bash
```

and ends with `Restore persistent runner workspace ownership`, because the
container writes the runner's bind-mounted workspace as root.

- **One digest.** The workflows declare it, and four other files repeat it
  ([Publishing a new digest](#publishing-a-new-digest));
  `test_every_general_lane_job_runs_in_the_pinned_ci_image` reads it from the
  shard job and refuses a second value anywhere in `.github/workflows`.
- **One resource shape.** The options are the fleet's general-job budget
  ([RUNNER-DISK.md](RUNNER-DISK.md)), the same on every job.
- **bash, stated.** A job container's default shell is `sh`; the steps were
  written for the host's bash (`pipefail`, `mapfile`, `[[ ]]`).
- **Nothing downloaded per run.** No `setup-node`, no job-local Python: the
  image is the environment. The contract test refuses either in an image job.
- **No per-runner branches.** Nothing in a job asks which host it is on.
- **The registry is now in front of every general job,** including the gate
  jobs that only compare results. A registry outage fails them closed.

The contract test also fails on a `runs-on` it cannot read as label sets, and
on a `general` selector written any other way than the literal above, so a
job cannot leave the rule by being spelled differently.

## What the image holds

The `ci` stage of `Dockerfile` is the definition. Its build asserts each row.

| Tool | In the stage |
|---|---|
| Distribution | Debian 12 |
| Python | CPython 3.12.15 (the checksummed build the main fast lane used to download per job), as `python3` through the Playwright venv built from it and as `/usr/bin/python3` (a link over Debian's 3.11, which stays installed for its packages but is never the default) |
| Node | 22.23.4 with npm |
| C toolchain | gcc 12, clang 14, make, cmake, ninja, nasm, pkg-config, autoconf, automake |
| Docker | client 27.5.1 and the compose plugin, from a digest-pinned image; no daemon and no socket |
| Rust | rustup with 1.97.1, rustfmt, clippy, llvm-tools |
| Native headers | OpenSSL, GTK4, D-Bus; `dbus-daemon` |
| FFmpeg | Jellyfin FFmpeg 8 as `ffmpeg` / `ffprobe` |
| FFmpeg 9 headers | static libavformat 63 and its companions from the published DV build dependencies, for tests that compile C against libavcodec |
| Display | `xvfb-run` with `xauth`, for headed browser checks |
| Offline packages | under `/opt/plurx-ci`: an npm cache with the TypeScript that `tools/web-types` locks, and the pinned NumPy wheel as a file (x86_64; NumPy itself is not installed). A Firecracker guest cannot download either. Changing either pin needs a new digest before a VM job can use it. |
| Other | git, curl, jq, openssl, tar, xz, gzip, perl, procps, mkvmerge, dovi_tool, Chromium for Playwright |

Not in it: cargo-audit and cargo-fuzz. Each audit job in `rust-audit.yml` downloads the
pinned cargo-audit release binary and checks its SHA-256; the nightly fuzz
jobs' existing step compiles cargo-fuzz per run.

### Rust jobs use what is installed

A job that compiles calls `./.github/actions/rust-toolchain`. It reads the
version and components from `rust-toolchain.toml`, adds the ones the job asks
for, and checks them against the local rustup. When all are present it
downloads nothing. Otherwise it installs them, in at most four attempts, and
it first installs a checksummed `rustup-init` where rustup itself is missing.
The jobs that run outside this image use it too.

It replaced `dtolnay/rust-toolchain`, which contacts `static.rust-lang.org`
even when nothing is missing: on 2027-01-01 one dropped proxy connection there
failed a full run whose image held the whole toolchain.

- `compile.yml` and `uncapped-lane.yml` build a submitted commit that can be
  older than the action, so they call its script only if that commit has it.
- `cluster-wal-backstop.yml` still uses the old action. It runs on a VM, not in
  this image, and earlier fleet policies trusted that file by its SHA-256.
  Check the live policy before changing it.

## Publishing a new digest

The `ci` stage is the image's only definition and
`.forgejo/workflows/ci-image.yml` its only publication path. Dispatch it on the
branch that changed the stage:

1. **`publish the ci image`** (a high-CPU general runner, on the host) logs in
   to the fleet registry, refuses a tag that already exists, builds
   `--target ci` for linux/amd64 with the media runtime base taken from the
   fleet registry, runs a tool smoke inside the result, pushes it as
   `noirr/plurx-ci:source-<sha>-run<id>-attempt<n>` and prints
   `ci-image digest: …@sha256:<digest>`.
2. **`preflight suites on the published image, no unreviewed skip`** runs on
   the plain `general` label, inside that image, with the lane's options. It
   checks out full history, provisions the K08 oracle sources as preflight
   does, and runs `scripts/ci-image-probe`: all of `tests/validation` and
   `tests/operations` on the image's `python3`. It fails on a test failure,
   on an error, and on any skip that `tests/ci-image-skips.toml` does not
   carry with a reason. An entry whose test did not skip also fails, so the
   list cannot outlive its reasons.

Pin only a digest whose second job passed: replace the digest in every job
that names `plurx-ci@sha256:` (the contract test refuses two values), in
`validation/fanout/driver.py`, `validation/nextest_shard_continuation.py` and
the two contract tests that spell it, and review the recipe pins
([RECIPE-PINS.md](RECIPE-PINS.md), "only moves the CI image"). Leave the image
in `validation/fanout/executor-image.json` alone: it records what the AMI was
baked from. A new digest changes every Rust unit crate's
content key ([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §6), so the next lane
runs the whole unit suite once. The 2026-09-30 digest was published by hand
([SERVICE-LIMITS-CHILD-PRIORITIES-AND-BUILD-HYGIENE.md](SERVICE-LIMITS-CHILD-PRIORITIES-AND-BUILD-HYGIENE.md));
that sequence is history, not the path.

A preflight pass already recorded for an open pull request is kept across a new
digest: those receipts compare the test's source, not its image. The probe job
is what runs every one of those tests on the new image.

A skip is fixed where it comes from. A missing tool goes into the stage. A
test that skipped because the suite runs as root now drops privileges itself
(`test_ci_janitor.py` runs the janitor as `nobody` over a fixture it owns).

## Jobs that stay outside

The contract test holds this table and fails on a `general` job that is in
neither group.

| Job | Why |
|---|---|
| `media-runtime-public.yml` `copy` | Its subject is the runner host's Docker daemon (registry copy). A job container is given no daemon socket. |
| `rust-audit.yml` `base_image_drift` | The drift report needs a Docker daemon and buildx; it stays on the runner until the VM class with Docker exists. |
| `ci-image.yml` probe job | It runs the image that workflow has just published, before any lane pins it. |
| `validation-nightly.yml` `ffmpeg8-pacing` | Already in a container, `ubuntu:26.04`, because it asserts that distribution's FFmpeg 8 ([VALIDATION.md](../VALIDATION.md)). |

The `[…, general, high-cpu]` jobs (image builds, release packaging, and the
`index` and `resolve` jobs that use Buildx) are a different label set and are
not part of this rule.

## Timeouts

Each is a bound with its basis, to be replaced by a figure from the run named
beside it.

| Job | Timeout | Basis | Measured by |
|---|---|---|---|
| Jobs that had 2 to 5 minutes (scope, gates, mobile version, Store shard union, effort web) | 10 min | A runner whose janitor aged the image out pulls it inside the job's timeout; the old digest is about 1.3 GB compressed. | the probe job of a `ci-image.yml` run (start to first step is a cold pull of the new layers) |
| `main-fast-lane.yml` / `ci.yml` preflight | 30 min (unchanged) | On a host: 1872 tests in about 193 s, history audit up to 7 min. Now under 3 CPUs / 7 GiB. | the first full lane on the pinned digest |
| `effort-ci.yml` preflight | 30 min (was 15) | The same work as above plus a possible cold pull; 15 left no room for both. | the first `Effort development gate` dispatch |
| `lint.yml` | 40 min (was 10) | Workspace Clippy took 6.7 min warm at 4 CPUs and 10.5 to 12.1 min at `-j1` ([RUST-GATE-IMAGE.md](RUST-GATE-IMAGE.md)); the 3-CPU, 10 GiB container runs one Cargo job, whose largest compiler needs about 7 GiB. Raise CI Fleet’s catalog entry with this container: its VM needs 2 GiB more, and the scheduler never starts a job whose container does not fit. | the lint job’s memory report |
