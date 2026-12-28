# The Rust unit archive build on its own AWS VM

**Status:** built · Added 2026-12-06 · Owner: `.forgejo/workflows/rust-units.yml`
(`rust_units_archive`), `scripts/ci-cargo-jobs`,
`validation/runner-fleet.toml` (`scaler_pools`); the VM side is noirr/ci-fleet's
overflow scaler. Built, and not yet run end to end: on 2026-12-06 the route
was off, the scaler's pool was not enabled, and no build had run on a
scaler-launched VM.

`Rust units: build archive` is the second job of the PR-time Rust unit stage
([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §1). This page is its optional
route to a large AWS VM.

With the repository variable `RUST_UNITS_ARCHIVE=aws`, `Rust units: build
archive` asks for the runner label `ci-nonvoter-archive-amd64` in place of
the compile pool. No home runner carries that label. ci-fleet's AWS overflow
scaler launches an on-demand m7a.4xlarge (16 cores, 64 GiB) as soon as the
job waits, registers it as a runner for that label, stops it taking more
work once it has the job, and terminates it when the job ends (noirr/ci-fleet's
AWS overflow guide, "The archive pool").

Why: on the compile pool the build used to run one Cargo job in a 20 GiB
container (a two-job attempt was OOM-killed there on 2026-12-04, effort
E-8982542C21, while plurxd was one crate). After the plurxd crate split the
archive profile gives that container 2 jobs: three cold builds of the
workspace tests in 20 GiB / 4 CPUs took 15m53s at 2 jobs, 12m45s at 3 and
12m08s at 4 on 2026-12-13, with no OOM kill, against ~47 minutes at one job.
It gave 4 until 2026-12-23, when a cold four-job build (run 19218) ran
plurx-core's test build (9.8 GiB) beside both plurxd-media-core targets
(4.9 and 4.0 GiB) and a fourth crate: 19.7 GiB of anonymous memory, no room
for page cache, and no crate finished in 68 minutes. Three jobs can meet the
same three compilers; the largest pair is 17.8 GiB. A build of the whole
graph is what every harness edit and every change to a low crate costs. On
the VM the job's container has 56 GiB and 16 CPUs, and
`scripts/ci-cargo-jobs --profile archive` gives Cargo 16 jobs. Two cold
builds measured 2026-12-03 on that VM type took 10.2 and 11.5 minutes. Those
and two cached builds peaked at 23.0 to 25.4 GiB of anonymous memory.

What that comparison leaves out:

- The VM starts empty, so every build there is the whole graph. The compile
  pool keeps its target directory, and a warm build costs what changed: the
  archive job of run 7618, a core change, took 8m13s
  ([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §8). For a small change the VM
  can be the slower route.
- The 10.2 and 11.5 minutes are the Cargo build alone. The VM's boot, the
  CI image pull and the archive's upload to the home forge are not measured.

The first run on a scaler-launched VM settles both, and whether the route
stays on.

| | Compile pool (default) | Archive VM (`RUST_UNITS_ARCHIVE=aws`) |
|---|---|---|
| Runner label | `ci-nonvoter-compile-amd64` | `ci-nonvoter-archive-amd64` |
| Container | 20 GiB, no swap, 4 CPUs (any its runner's slice allows), 4096 pids | 56 GiB, no swap, 16 CPUs (0-15), 8192 pids |
| Cargo jobs | 2 | 16 |
| Cargo target directory | the runner's persistent `rust-units` lane | empty: every build is cold |

- **The variable is read where it is used.** The runner label, the
  container options, the cgroup bounds the first step checks and the runner
  pool the second step insists on each read `vars.RUST_UNITS_ARCHIVE`. The
  label does not come from another job's output: the forge would then fail
  the whole run, not skip this job, when that job fails.
- **Two readings, and a check between them.** The forge fixes the label when
  the run is created, and keeps it for every rerun of that run. The runner
  reads the variable when it takes the job. If the variable was switched in
  between, the label and the container are from different routes. The first
  step fails the job if the container's cgroup is not the route's, and the
  second fails it if the runner is not: the scaler's runner on the VM gives
  every job `CI_FLEET_OVERFLOW_POOL=archive`, and no other runner sets it.
  So 16 Cargo jobs never start on a home runner, and the one-job build never
  runs on the VM.
- **Switching re-keys nothing,** and applies to runs created afterwards. A
  run created before the switch fails its archive job on a rerun (the check
  above); push, or request the lane again, for a new run.
- **There is no fallback.** If the scaler cannot launch a VM (its monthly
  VM-hour ceiling, the AWS quota, its breaker), the job waits, and the fleet
  console says what holds it. A hold raises no alert yet. The pool starts
  with one VM at a time, so concurrent lanes queue behind one build. Unset
  the variable to send new runs home.
- **Still a forge job.** The archive reaches the shards and the fan-out
  ([RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) §5b) as a forge artifact, as
  before, and receipts authenticate the job by its name.
- **Every build measures itself.** The build step ends with one line from
  `scripts/ci-cargo-jobs --report`: its time, its Cargo jobs and the
  container's peak memory.

## What is not built

The archive is not yet uploaded to S3 by digest from the VM. It goes to the
forge as an artifact, through the VM's tunnel to the home forge, and the
fan-out job copies it to the bucket ([RUST-UNIT-BURST.md](RUST-UNIT-BURST.md)
has the proposal).
