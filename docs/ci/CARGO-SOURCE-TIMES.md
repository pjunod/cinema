# Why a warm Cargo target rebuilt every plurx crate, and what stops it

**Status:** open · Added 2026-12-22 · Owner: `scripts/ci-source-times`,
`.github/actions/cargo-cache/`, `crates/plurxd-version/build.rs`

Open until the measurements at the end are filled in from real lane runs.

## What was wrong

A runner keeps a Cargo target directory between jobs so a job compiles only
what changed. It did not work for plurx's own crates. Over 24 leased-VM builds
read on 2026-12-22, the Rust unit archive took 15.1 min from an empty target
and 16.1 min from a populated one; the fast Rust gate 12.1 and 11.8 min. The
populated builds had kept the registry crates and rebuilt all 21 plurx crates.

Two causes, each reproduced with Cargo 1.97.1:

1. **Cargo judges a path crate by file times alone.** A workspace or vendored
   crate is rebuilt when any of its sources is newer than its last build. A CI
   job is a fresh checkout, so every source is newer than everything in the
   target. Cargo also rebuilds every crate that depends on a rebuilt one, even
   when the result is identical.
2. **The build stamp re-ran in every job.** `plurxd-version` stamps the commit
   into the daemon and watches `.git/HEAD` so the stamp cannot go stale. A
   checkout rewrites that file, the build script re-ran, and Cargo rebuilt
   `plurxd-version`, then `plurxd-app`, `plurxd-http` and `plurxd`.

## What changed

**`scripts/ci-source-times`** keeps a manifest in the target directory:
`path -> (git blob, time)`.

- `restore` runs in the Cargo cache action after the target is chosen. A
  tracked file whose blob matches the manifest gets its recorded time back. Any
  other file gets one new time, later than anything the target holds.
- `seal` runs in the cache finalizer, which runs after failed builds too. It
  drops every entry whose file no longer has the recorded blob and time, then
  marks the manifest sealed.

A fixed old time for every file would be unsafe: a changed file would look
untouched and Cargo would keep the stale crate. That is why the time follows
the content, and why these cases all fall back to a full rebuild:

| Case | What happens |
|---|---|
| The last job never reached its finalizer | The manifest is not sealed and is discarded |
| A step rewrote sources mid-job (the unit lane's merge-base check) | `seal` drops those files; the next job treats them as new |
| A file differs from the git index | It keeps its own time and is never recorded |
| Another checkout path, a damaged manifest, any error | The manifest is discarded; the script exits 0 |
| The cache disk moves to a machine whose clock is behind | New times start one second past the manifest's clock floor |

The script never fails a job.

**`PLURX_BUILD_UNSTAMPED=1`** makes `plurxd-version` build with the stamp a
build without a checkout already gets (`unknown`), a fixed date, and no watch
on `.git`. The Cargo cache action sets it for the lanes that only lint or run
unit tests: `main-fast-rust`, `rust-gate`, `rust-compile`, `rust-units` and
`effort-rust`; `compile.yml` sets it for a `--units` check. The build script
refuses it for a release profile and when a commit is also named, so it cannot
reach a shipped binary. Packaging, publishing and `ci-fleet compile submit
--command` builds keep the real stamp.

## What it does not fix

- A change to `plurx-core` still rebuilds everything above it. That is the
  crate graph, not the cache (the `plurx-core` split, same effort).
- A job that lands on another host's cache disk, or an empty one, still builds
  from nothing.
- Changing this script, the cache actions or `compile.yml` re-keys every Rust
  unit receipt once, because they run before the tests are built.

## Reading a job log

`ci-source-times: 9012 of 9048 source files keep the time this target last saw`
means 36 files were new to this target. `cargo build -v` then prints `Fresh`
for each crate it kept and `Dirty <crate>: <reason>` for each it rebuilt.

## Measurements

| Build | Before | After |
|---|---|---|
| Unit archive, populated target, no plurx crate changed | 16.1 min, 21 plurx crates rebuilt | pending |
| Fast Rust gate, populated target, no plurx crate changed | 11.8 min, 40 plurx package lines | pending |
