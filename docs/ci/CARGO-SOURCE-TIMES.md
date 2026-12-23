# Why a warm Cargo target rebuilt every plurx crate, and what stops it

**Status:** open · Added 2026-12-22 · Owner: `scripts/ci-source-times`,
`.github/actions/cargo-cache/`, `crates/plurxd-version/build.rs`

Open until the unit archive and the directory fix are measured in real lane
runs; the fast Rust gate is measured below.

## What was wrong

A runner keeps a Cargo target directory between jobs so a job compiles only
what changed. It did not work for plurx's own crates. Over 24 leased-VM builds
read on 2026-12-22, the Rust unit archive took 15.1 min from an empty target
and 16.1 min from a populated one; the fast Rust gate 12.1 and 11.8 min. The
populated builds had kept the registry crates and rebuilt all 21 plurx crates.

Three causes, each reproduced with Cargo 1.97.1:

1. **Cargo judges a path crate by file times alone.** A workspace or vendored
   crate is rebuilt when any of its sources is newer than its last build. A CI
   job is a fresh checkout, so every source is newer than everything in the
   target. Cargo also rebuilds every crate that depends on a rebuilt one, even
   when the result is identical.
2. **The build stamp re-ran in every job.** `plurxd-version` stamps the commit
   into the daemon and watches `.git/HEAD` so the stamp cannot go stale. A
   checkout rewrites that file, the build script re-ran, and Cargo rebuilt
   `plurxd-version`, then `plurxd-app`, `plurxd-http` and `plurxd`.

3. **A build script that watches a directory reads the directory's own time.**
   `plurxd-media-core` stamps a digest of the M7 sources and tells Cargo to
   watch the directories it walked. A checkout makes every directory new, so
   the script re-ran and Cargo rebuilt `plurxd-media-core`, `plurxd-app`,
   `plurxd-http` and `plurxd`. Found in run 19300, after the first two causes
   were fixed.

## What changed

**`scripts/ci-source-times`** keeps a manifest in the target directory:
`path -> (git blob, time)`.

- `restore` runs in the Cargo cache action after the target is chosen. A
  tracked file whose blob matches the manifest gets its recorded time back. Any
  other file gets one new time, later than anything the target holds.
- `seal` runs in the cache finalizer, which runs after failed builds too. It
  drops every entry whose file is no longer exactly as `restore` left it,
  records what the target's Cargo fingerprints look like, and marks the
  manifest sealed.

Directories follow the same rule, keyed by what they hold on disk (entry names
and kinds, tracked or not). A directory that gains, loses or renames an entry
gets the new time; when only the directory is watched, that is the one sign
Cargo has of a deleted file. `seal` drops a directory whose listing,
modification time or change time moved during the job. A file's recorded
identity is its mode and blob, so a mode change alone is a change.

Known limit, for files and directories alike: moving an *ancestor* directory
away and back during a job changes nothing this script records. No workflow
step does that.

A fixed old time for every file would be unsafe: a changed file would look
untouched and Cargo would keep the stale crate. That is why the time follows
the content, and why the manifest is trusted only while it provably describes
the target. Each of these falls back to a full rebuild:

| Case | What happens |
|---|---|
| The last job never reached its finalizer | The manifest is not sealed and is discarded |
| A job built on the target without this script (a branch or `compile` snapshot that predates it) | The fingerprints differ from the sealed ones; discarded |
| The compiler, C toolchain or installed system packages changed (a new CI image) | Discarded: Cargo would not relink for a changed linker or library |
| A `clippy.toml` was added or removed, or a tracked symbolic link moved | Discarded: neither changes a file time Cargo reads |
| A step rewrote a source mid-job, even by a copy that keeps its time | `seal` compares blob, time and change time and drops the file |
| A file differs from the git index, or git does not vouch for it (assume-unchanged, skip-worktree) | It keeps its own time and is never recorded |
| Another checkout path, a damaged manifest, any error | Discarded; the script exits 0 |
| The cache disk moves to a machine whose clock is behind | New times start one second past the newest fingerprint and the manifest's clock floor |

The script never fails a job.

**`PLURX_BUILD_UNSTAMPED=1`** makes `plurxd-version` build with the stamp a
build without a checkout already gets (`unknown`), a fixed date
(2026-12-01, because the daemon treats its source date as a clock floor), and
no watch on `.git`. The Cargo cache action sets it for the lanes that only lint or run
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
| Unit archive, populated target, no plurx crate changed | 16.1 min, 21 plurx crates rebuilt | pending: no two archives have yet followed each other on one cache disk |
| Fast Rust gate, populated target, no plurx crate changed | 11.8 min, 40 plurx package lines | 7.5 min of Cargo, 8 plurx package lines |

The gate pair is run 19287 job 204014 (no manifest: 18 and 22 plurx crates
checked in its two Clippy passes, 11 min 12 s of Cargo) followed by run 19300
job 204231 (`9044 of 9054 source files keep the time`: 4 and 4, 7 min 31 s).
The heads differed in workflow, docs and Python files only. The four crates
still rebuilt were `plurxd-media-core` and the three above it: cause 3, fixed
after that run and not yet measured.

A manifest is discarded whenever a branch that predates this script builds on
the same disk (run 19377: "the target was built on since the manifest was
sealed"). That fades as open branches merge main.
