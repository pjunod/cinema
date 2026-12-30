# When a test program dies by a signal

**Status:** built · **Updated:** 2026-12-25 · **Code:**
[`validation/crash_evidence.py`](../../validation/crash_evidence.py),
[`validation/core_unwind.py`](../../validation/core_unwind.py)

Companion to [the Rust unit fan-out](RUST-UNIT-FANOUT.md).

A test program that a signal kills (SIGSEGV, SIGABRT, SIGBUS) reports nothing
itself. Two did in the week before this was written, and their logs held one
line each: the signal's name.

## Read one

The job's log has a `native backtrace:` group per crashed program. The whole
text is the job's `crash-evidence-…` artifact, kept 30 days: the thread that
died with its registers, then every other thread.

Each frame ends with how it was found. `cfi` is exact. `stack-top`,
`frame-pointer` and `scan` are guesses, made where a function has no frame
information, and `cfi after a guess` is only as good as the guess above it. A
thread's last line says whether the whole stack was read. A name of `??` with a
module and offset has no symbol there, as a private function of a stripped
library: look the offset up in that library's debug symbols.

Test builds carry no debug information (`profile.test` in `Cargo.toml`), so a
frame is a function name without a file and line. That includes SQLite's C
functions. A core of a stack overflow shows the repeating frames.

## How it works

`CrashEvidence` raises the core-dump limit that the test programs inherit.
After a run in which one died by a signal, it reads each core that the run
left, takes the program from the core's own notes, and prints it. Then it
deletes the core.

`core_unwind.py` does the printing with Python alone, for x86-64. The CI image
has no debugger, and a CI VM cannot download one. When it was written it gave
the same frames as gdb for every thread of twelve C and Rust crashes: in a
callback from libc, in a signal handler, through a null function pointer, in
`abort`, in `free`, and in a stack overflow. The core itself is never uploaded,
because it holds the job's environment.

| Runner of test programs | Jobs |
|---|---|
| `validation.rust_units shard` | unit shards of the requested lane, full promotions and official images; development checks (`compile.yml`) |
| `validation.workspace_rust_partitions` | default suite of the coverage campaign in `ci.yml` |
| `validation.store_shard run` | replicated Store shards |
| `validation.fanout.executor` | fan-out VMs; the text is in the container's log in S3 |

Some tests crash a child on purpose. Their cores are deleted too, and are
reported only when a test program in the same run also died. A core whose
signal is not the one that killed the test says so in its heading.

The kernel names every core `core` in the program's working directory, which is
the crate's. A later crash in the same crate therefore replaces an earlier
core, so a crash can be left with only a deliberate child's core, or with none.

These runs of test programs are not wrapped yet: `make ci-rust-gate`, the
workspace continuation, doctests, the merge-base rerun of failures, and the
cluster, uncapped and nightly checks.

A development check (`compile.yml`) prints the backtrace in its log but uploads
nothing: the runner keeps one copy of an action for every step that uses it, and
that workflow already fills the space. The `Rust units: verdict` job is as full. A
test holds every job of every workflow at 23 `upload-artifact` steps and 26 remote
actions in all, counting those inside the repository's own actions.

Reading cores gets five minutes per test runner.

It never changes a result. A crash still fails the test, and nothing is run
again. If there is nothing to show, `no-core.txt` in the artifact says why. The
usual reason is a host whose `kernel.core_pattern` pipes cores to its own
handler, which a container cannot read or change.

## The two crashes that started this

Neither is explained, and neither left a backtrace. Compare the first real
report with them (recorded 2026-12-26):

- `source_status_saved_switch_race_refuses_without_activity` died with SIGSEGV
  at teardown in run 20608. 485 repeats, and 25 of its `source_status_` family,
  did not crash in 45 minutes under load (run 20901).
- `store_contract` died with SIGSEGV in run 20791, around
  `current_fixture_rewind_refuses_drift_and_retained_tail_without_mutation`.
  2 full repeats and 8 of its `queue_fixture` tests did not crash (run 20991).
  One pass takes many minutes, so that says little.
