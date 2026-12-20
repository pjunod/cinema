# Rust units: a faster archive and a wider fan-out (proposal)

**Status:** proposal of 2026-12-04 (effort E-1FA51D7D3D), reviewed against `main`
on 2026-12-18. [RUST-UNIT-FANOUT.md](RUST-UNIT-FANOUT.md) is the guide to the
stage as it is; section numbers below without a file name (§4, §5a, §8) are
that guide's. Other work has since built parts of this differently:

| Section | State on 2026-12-18 |
|---|---|
| 1 Archive digest in the plan | **Built** (2026-12-18). `rust_units plan --archive` writes the archive's size and SHA-256 into `plan.json` as `archive`; `rust_units shard` and the fan-out job (`require_archive`) check the size, then the digest, and run or upload nothing on a mismatch or a plan without the statement. Each shard receipt names the digest it checked, and the verdict refuses a receipt whose digest is not the one in the plan it reads from the separate plan artifact, so a shard that ran an archive a re-run archive job replaced cannot count. The shard still takes the plan from the archive artifact: the separate plan artifact matters to the shard only once the bytes come from a second place. |
| 2 Archive served from an object store | **Superseded.** Home shards read the forge artifact; the fan-out job copies the archive to its bucket at most once per run, and not at all when the bucket already holds that digest (§5b). A mirror for ordinary cloud shards is not planned. |
| 3 Archive built on a large cloud VM | **Built** as an optional route: [RUST-UNIT-ARCHIVE-VM.md](RUST-UNIT-ARCHIVE-VM.md), with the measurements that replace this section's estimates and the peak-memory line. That page records the route as not yet run end to end on 2026-12-06. |
| 4 Wider fan-out | **Superseded.** Step 2's work queue is the fan-out of §5b; step 1 (fifty forge shards) is not planned. |
| 5 and 6 | Historical; section 7 replaces the first point of section 5. |

Sections 1 to 6 are kept as written on 2026-12-04; the timings in the table
below predate the crate split and the shard VMs. Every step that changes a
runner, the overflow scaler or the cloud account needs the owner's recorded
approval first.

**Where a full run's time goes now** (forge runs 11757 and 11786, fifteen
shards):

| Phase | Measured | Why |
|---|---|---|
| Archive build | 29 and 31 minutes | 490 crates compiled with **one** Cargo job: `scripts/ci-cargo-jobs` budgets 12 GiB a job and the compiler container has 4 CPUs and 20 GiB |
| Waiting for a runner | shards started over a 36-minute spread (run 11663) | fifteen jobs, nine general slots |
| Shard tests | 11 to 20 minutes on most runners, 38 to 47 on the slowest three shards of run 11786 | per-test speed of the runner |
| Verdict to gate | under 2 minutes | |

The archive build is now the longest phase and it is serial by a memory rule,
not by the work. The shard phase is bounded by its slowest runner. Both builds
compiled the whole graph. The compile runner keeps a persistent `rust-units`
target, so a pull request that touches a leaf crate builds far less (§8
records 8 and 34 minutes for two earlier builds); how long a typical warm
build takes has not been measured and decides how often section 3 would pay.

## 1. Bind the archive to the plan by digest (prerequisite)

Today a shard takes `archive.tar.zst` and `plan.json` from one artifact of its
own run and trusts both because the run id names them. Nothing records the
archive's digest, and the shard reads the plan without checking it. The
forge's artifact store is the trust anchor inside a run.

Before the archive can come from a second place:

- the archive job writes the archive's SHA-256 and size into `plan.json`;
- a shard always takes the plan from the forge (the `rust-units-plan-<run>`
  artifact the archive job already publishes for the verdict), whatever the
  archive's source;
- `rust_units.py shard` checks the size and the digest before it extracts
  anything, and refuses to run on a mismatch.

The bytes may then come from anywhere, because the statement of what they must
be still arrives over the channel that is trusted today. This changes
`rust_units.py` and the workflow only.

## 2. Serve the archive from where the shard runs

The archive is about 515 MB. A cloud shard reads it from the forge on the home
network through the tunnel; fifty cloud shards would read 26 GB over the home
uplink per run.

- The archive job keeps uploading the forge artifact, and also uploads the
  same file to an object-store bucket in the cloud runners' region, under a
  key that is the digest.
- A runner that has a mirror exports its URL prefix in the job environment. A
  shard with that variable reads `<prefix>/<digest>`; a shard without it
  reads the forge artifact as now. Home runners stay on the local network and
  cloud runners stay in their region.
- The prefix is for locality, not integrity. A pull request controls the
  workflow and `rust_units.py` at its head and could point its own shards
  anywhere or skip the check; that harms nobody else, because both files are
  inputs of every crate's key and receipts from a changed harness match no
  other change. Integrity comes from the digest of section 1 and from the key.
- The bucket is untrusted storage. The archive job runs pull-request code, so
  its write credential must be assumed readable by any pull request: it is
  short-lived, may only put new objects under the prefix (no overwrite, no
  delete, no list), and objects are size-capped. A wrong object under a
  digest fails the check; it cannot produce a pass.
- If the mirror read fails or the check fails, the shard falls back to the
  forge artifact and says so in its log, and the verdict counts the
  fallbacks: fifty silent fallbacks would recreate the uplink load this
  removes. A mismatch from the forge artifact fails the shard.
- Objects expire after a few days (bucket lifecycle rule); receipts never
  refer to them.

Needs: a bucket, the put-only credential for the archive job, and read access
for cloud shard runners. All three are cloud-account changes.

Not yet checked: a fresh cloud VM also pulls the CI container image. If that
comes from the home registry it outweighs the archive and needs the same
treatment.

## 3. Build the archive on a large cloud VM when that is faster

With the 12 GiB rule a 64 GiB VM runs five Cargo jobs and a 128 GiB VM ten.
A full build should then take 8 to 12 minutes; this is an estimate, because
the final links and the archive packing are serial, and it must be measured
before anything is switched. The archive is portable between runner classes:
every runner uses the same pinned image and the build sets no CPU-specific
flags.

What has to change in the workflow:

- The archive job's runner label and its container limits (`--memory 20g
  --cpus 4`, which a later step also asserts) are fixed text today. A second
  size needs either two archive jobs, of which the selection runs one, or a
  routing output from the select job that sets the label, the limits and the
  asserted bounds together.
- A cloud build VM starts with an empty target directory, so it always
  compiles everything, while the home compile runner is warm. The cloud build
  therefore pays only for builds that are near-full anyway (a change to a
  core crate, the toolchain or the lockfile). The select job already knows
  which crates are due and can route on that.
- There is no "wait for a cloud runner, then fall back" in a static job. The
  routing decision is made once, in select; if the cloud job is then lost,
  the stage is requested again by the same rule as any lost job (section 5).
- The build VM uploads to the bucket of section 2 directly and to the forge once
  through the tunnel. One 515 MB copy leaving the cloud costs about five
  cents at the standard outbound rate; fifteen minutes of a 16-vCPU spot VM
  is a few cents.

Separately, and without any cloud change: the 12 GiB budget was measured on
daemon Clippy drivers, not on this build. Recording the archive build's peak
memory (one line from the container's `memory.peak` at the end of the step)
would show whether the existing 20 GiB container can run two or three jobs.
That alone could halve a full build on home runners.

## 4. Wider fan-out, in two steps

*Step 1: more, smaller shards with the present receipts.* About 210 tests a
shard gives fifty shards of four to five minutes of tests on a 3-CPU runner.
A lost shard then costs minutes, a slow runner holds one small shard and not
a fifteenth of the suite, and the evidence model stays: each shard is still a
forge job whose log the verdict authenticates. Four things in
`rust_units.py` must change together, and adoption must be proven again at
the new count:

- the shard size (700 tests);
- `MAX_SHARDS` (20), which would otherwise hold the count at twenty;
- the job listing the authenticator reads. It asks for one page of 50 jobs.
  The forge in use ignores both the page and the limit and returned all 30
  jobs of a fifteen-shard run (probed 2026-12-04, run 11786), so nothing is
  missed today; whether it still returns every job of a run with more than
  fifty must be shown before the count is raised, because a shard job that
  is not listed is not adopted (it fails closed, but every retry would rerun
  those shards);
- `FORGE_BUDGET` (600 requests), sized for twenty candidate runs of twenty
  shard logs.

The shard time limit (90 minutes) should shrink with the shard. The price is
the per-shard overhead (one to two minutes, paid fifty times instead of
fifteen: about an hour more runner time per full run) and fifty runner
registrations and log streams when the shards run in the cloud. It pays only
with a burst of cloud capacity: the overflow scaler launching the whole wave
in one request (the launch change drafted for spot placement) instead of one
VM every three minutes. Estimated, not measured: about 30 minutes from
archive to verdict with fifty spot VMs, 20 with the faster build, at about 60
cents a run against about 40 now.

*Step 2: a work queue.* One job uploads the archive and a list of test
batches; each VM claims a batch, records results, and claims again; a
reclaimed VM's batch returns to the queue when its claim expires. This
balances load across fast and slow machines and makes a reclaim invisible to
the run, which answers section 5 inside the run. It also moves the evidence out
of forge job logs into a store the verdict must authenticate (keyed by
archive digest, test and attempt, each VM able to write only its own run).
That replaces the receipt trust model of §4 and §5a and needs its own design
and review. It is not proposed until step 1 has been measured and found
insufficient.

## 5. What stays open

- Who starts the retry after a reclaimed shard (stage 4 of the effort) is
  still decided separately; step 1 makes each retry smaller, step 2 would
  remove the question for shards.
- Timing-sensitive `plurxd` tests fail on slow or mixed CPUs today. Asking for
  fifty spot VMs across several instance types makes that more likely; the
  burst should stay within the instance family the runner rule names until
  those tests are fixed.
- The cloud account's spot limit and the overflow scaler's monthly ceiling
  are sized for three general VMs, not fifty.

## 6. Order

`rust_units.py` and the workflow are inputs of every crate's key, so each
pull request that edits them costs one full run. The plurx changes are
therefore batched:

1. One pull request: the archive digest and size in the plan with the shard's
   check (section 1), the mirror read with its fallback, inert until a runner
   exports a prefix (section 2), and the peak-memory line (section 3). One
   full run.
2. A measured trial build on a large-memory cloud VM, and a measured warm
   build at home (section 3): owner approval for the VM.
3. The bucket, its credentials and the runner prefix (section 2): owner approval
   for the account changes.
4. Archive routing by build size (section 3) and shard size 210 with a higher cap,
   a larger request budget and a proven job listing (section 4 step 1), in one
   pull request, with a burst launch first at twenty
   VMs: owner approval for the scaler change and the spot limit.
5. Decide on the work queue from what step 4 measures.

## 7. After a shard is lost: what is kept and who starts the retry

Added 2026-12-18. Nothing in this repository requests a lane again on its own:
after every loss below, the pull request's author (or their agent) requests
the lane again, on the same head or on the new head after a push
([REQUESTED-LANE.md](REQUESTED-LANE.md)). The new run plans by test: only the
tests that have no pass under the same keys run, which includes any that
failed.

| What was lost | Inside the run | What the next run repeats |
|---|---|---|
| A shard job on a home shard VM (killed, timed out, its host lost) | The shard leaves no receipt. The verdict reads that job's log and claims its checkpoints (§5a), publishes the receipts, and fails; the gate fails. The log is claimed only when the forge ended the job as failed or succeeded, not as cancelled. | That shard's tests without a checkpoint. Measured: a shard killed after 350 of 696 tests left 346 to run and repeated none (forge runs 11878 and 11909). |
| A shard job that died before its first test | No checkpoint exists. The verdict and the gate fail. | That whole shard and nothing else (forge runs 16358 and 16363: 677 tests run, 10,149 passes adopted). |
| A fan-out executor VM reclaimed by the cloud provider (§5b) | Once the batch's lease lapses (two minutes) any executor takes it again. The fan-out job launches a replacement while batches are still pending, up to twice the slots it wanted. The run fails only if a batch is lost three times or the 80 minutes pass. | Nothing, unless the run failed that way. |
| The fan-out job itself (killed, or 80 minutes pass) | No receipt. The verdict claims the frames already printed. | The tests with no pass in a printed frame. |
| The archive job, or its cloud VM | No archive, so no shard and no verdict runs; the gate fails. | The build. It is warm only on a home compile runner that still holds the target directory; a cloud build starts cold. |
| The whole run cancelled (a new push, a label change, or leaving the lane) | The verdict never runs, so nothing is published. | Everything that run had passed, unless an earlier run published it. |

Not measured: a shard VM that vanishes without any signal, and which status
the forge gives its job. The runner sends the log as it grows, so the bound
on what is lost is the last unsent batch of checkpoint lines.

**An automatic second request is designed and not built.** The owner chose
that the lane may request itself again once when the only cause of a failure
is a reclaimed spot VM. A lost shard also fails the verdict and the gate, so
that rule needs proof of what those two jobs saw. The chosen design: the
verdict prints one framed statement naming the shards that left no evidence
and stating that nothing else failed, and the lane service checks each named
shard job against its own record of reclaimed VMs before it requests again.
Until both halves exist nothing requests again: the verdict's summary names
the incomplete shards and the gate fails. The work is parked while no forge
job of the stage runs on a reclaimable VM: shard jobs, the fan-out job
included, run on home VMs, the archive VM is on-demand, and the fan-out
replaces a reclaimed executor inside the run. It would not cover a lost home
runner, which has no record that distinguishes it from a failure of the
change.
