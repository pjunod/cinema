# Whether splitting the largest crates speeds up CI builds

**Status:** done; measured, not worth doing · Added 2026-12-31 · Owner: effort
E-B87C0EC811

No crate was split. CI builds leave cores idle because they are held to two
Cargo jobs, and those two jobs are already busy. A split helps only beside a
third job, and by estimate a third job does not fit in the 20 GiB build VM.

## What was measured

Main at `9db6df2971`, one leased VM (20 GiB, 4 CPUs), two Cargo jobs, no
compiler cache, no incremental state, run 23414. A wrapper around `rustc`
recorded the time, CPU and peak memory of each workspace crate. `cargo check`
ran first and downloaded the dependencies, so neither stage is a whole CI job.

| | `cargo check`, all targets | unit-test build |
|---|---|---|
| Wall time | 582 s | 1,053 s |
| Mean cores used | 1.87 | 1.93 |
| Peak anonymous memory | 9.8 GiB | 14.3 GiB |
| Peak with file cache | 11.5 GiB | 18.9 GiB |

The unit-test build, largest crates. "Metadata" is when dependent crates can
start.

| Crate | Wall | Metadata | Cores | Peak RSS |
|---|---|---|---|---|
| `plurx-core` lib | 155 s | 103 s | 1.0 | 6.9 GiB |
| `plurx-core` tests | 254 s | | 1.0 | 10.6 GiB |
| `plurxd-media-core` lib | 281 s | 250 s | 1.0 | 5.9 GiB |
| `plurxd-media-core` tests | 397 s | | 1.0 | 9.8 GiB |
| `plurxd-http` lib | 214 s | 173 s | 1.0 | 5.8 GiB |
| `plurxd-http` tests | 322 s | | 1.1 | 10.5 GiB |

Each compiler uses about one core, so two jobs use about two. The build stayed
at 2.0 cores for about 930 s, then at about 1.3 while the `plurxd-http` tests
finished compiling alone.

## The stop rule and its result

The rule was fixed before the build ran: move code only if all four parts hold.
The cut under test was `plurx-core` into a base, a store side and a media side.

| Part | Needed | Result |
|---|---|---|
| `plurx-core` metadata, as a share of the longest dependency chain | at least 25% | 14% |
| Modelled chain with the cut, against today's | at most 0.85 | 0.95 |
| Sum of the separate RSS peaks of `plurxd-http` lib, `plurxd-http` tests and `plurxd-media-core` tests | at most 18 GiB | 26.0 GiB |
| A trial split at three jobs | at least 12% less wall time | not run; the first three fail |

In anonymous memory the third part is an estimated 22 to 23 GiB, which also
fails.

## Other cuts

These rows are modelled from the measured crates, not measured. The model
reproduces the two-job build within 4% and assumes that the pieces of a crate
scale with their line counts, which favours the split.

| Cut | Two jobs | Three jobs | Anonymous peak, three jobs |
|---|---|---|---|
| none | 0% | -25 to -28% | 21 GiB |
| `plurx-core` | -3 to -10% | -29 to -32% | 18 to 19 GiB |
| `plurxd-media-core` | -3 to -6% | -32 to -33% | 18 GiB |
| `plurxd-http` tests | -3 to -6% | -31 to -33% | 21 GiB |
| all three | -3 to -10% | -32 to -37% | 15 to 18 GiB |

The third job gives most of the gain and the cuts add 4 to 9 points. The peaks
leave out file cache, which already took the two-job build to 18.9 of 20 GiB.

## What could still help

- **Three jobs in a 24 to 26 GiB VM, with no code moved.** Modelled at about
  25% less wall time and 3 to 10% fewer GiB-minutes. Not tried.
- **Borrow checking in `plurxd-media-core`.** It takes 104 to 118 s in the lib,
  against 30 to 32 s for the larger `plurx-core`. A few very long async functions are
  the likely cause, but no per-function profile has been taken.
- **Metadata of `plurxd-media-core`.** 92 of its 96 s is the search for generic
  code to instantiate, and the crates that depend on it wait for that: metadata
  is ready at 250 s, against 173 s under `cargo check`.

## When to measure again

Measure again if build VMs get enough memory for a third job, or if
`plurx-core` grows to a quarter of the chain.
