# Why a warm Cargo target rebuilt every plurx crate, and what stops it

**Status:** built; cause of the remaining rebuilds found 2026-12-24 · Added
2026-12-22 · Owner: `scripts/ci-source-times`,
`.github/actions/cargo-cache/`, `crates/plurxd-version/build.rs`

Reuse works: a crate none of whose files changed is not rebuilt. It saves
little in practice because consecutive builds on one disk are different branches, and
almost any two branches differ under `plurx-core`; see "Measurements".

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
means 36 files were new to this target. A second line says where they fell:
`ci-source-times: files with a new time, by crate: plurx-core 14, plurxd-http 9, outside crates 13`.
One new time in a crate makes Cargo rebuild it and every crate that depends on
it, so a single file under `plurx-core` or `plurx-support` rebuilds all of
plurx. "outside crates" is everything else: most of it rebuilds nothing, but a
file a crate includes with `include_str!` or `include_bytes!` (for example
`tools/dv_processing/build.sh` in `plurxd-media-core`) rebuilds that crate.
A third line, `the target last saw commit 1a2b3c4d5e; this is 6f7a8b9c0d`,
names both ends, so `git diff` between them shows the files. If the first is
an ancestor of the second, only commits added since changed them (main's, or
this branch's own); otherwise the last build had commits this one lacks
(another branch, or this one before it was rewritten). `cargo build -v` then prints `Fresh`
for each crate it kept and `Dirty <crate>: <reason>` for each it rebuilt.

## Measurements

| Build | Before | After |
|---|---|---|
| Unit archive, populated target, no plurx crate changed | 16.1 min, 21 plurx crates rebuilt | a fast Rust gate with 8 new times, none under `crates/`: first Clippy pass 0.55 s, workspace pass 4 min 21 s rechecking only `plurxd-media-core`, which includes files from outside `crates/` (job 215624); no archive has been seen without a new time under `plurx-core` |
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

### Unit archives on 2026-12-23: reuse works, and saves little

Five archive builds at two Cargo jobs in a 20 GiB container with 4 CPUs
(`ci-cargo-jobs`, after #2917). None was OOM-killed or reclaimed at the limit.

| Job | Host | Source times kept | Crates compiled (plurx) | Cargo | Memory peak |
|---|---|---|---|---|---|
| 210969 | intelmac | none (no manifest) | 504 (22) | 26 min 03 s | 20.0 GiB |
| 211320 | x1e | none (no manifest) | 504 (22) | 19 min 49 s | 18.3 GiB |
| 211230 | leased VM | 8949 of 9170 | 13 (13) | 22 min 43 s | 17.6 GiB |
| 211284 | leased VM | 8880 of 9170 | 69 (19) | 23 min 39 s | 17.9 GiB |
| 211384 | lab3 | 8874 of 9172 | 69 (19) | 22 min 21 s | 17.1 GiB |

The three builds with a manifest skipped almost every third-party crate and
were no faster. Each rebuilt `plurx-core`, and so every crate above it, and
that chain is the build: in job 211230 it is the only thing compiled and takes
22 min 43 s. Third-party crates are a small share of an archive build on these
machines, so reuse pays only when no file under `plurx-core` or
`plurx-support` has a new time.

They had one because the build before them on the same disk was a different
branch. That is the next section.

### Fast Rust gates on 2026-12-24: every build follows another branch

Six consecutive fast Rust gates on one cache disk, read from the per-crate
and last-seen-commit lines (#2950), with `git diff` between the two commits.
The first two ran before a manifest with a commit existed:

| Job | Kept | New times under `plurx-core` | Last saw → this | `git diff`, `plurx-core` files |
|---|---|---|---|---|
| 218154 | 9144 of 9254 | 1 | not recorded | |
| 218457 | 9100 of 9254 | 11 | not recorded | |
| 218556 | 9204 of 9264 | 17 | `83ce5d26e4` → `3f81d2951d` | 17 |
| 218740 | 9190 of 9257 | 14 | `3f81d2951d` → `75b60484ec` | 15 |
| 218849 | 9204 of 9258 | 23 | `75b60484ec` → `769db7b769` | 23 |
| 219085 | 9115 of 9281 | 33 | `769db7b769` → `6a7985f6f7` | 34 |

In no pair is the earlier commit an ancestor of the later one: the four named
builds are the heads of four pull requests (#2935, #2937, #2925, #2877). The
script's counts match `git diff` to within one file. Every gate rechecked
`plurx-core` and the crates above it (11, 13 and 11 of them) in its three
Clippy passes: about 4, 7 and 3 minutes of Cargo.

The fleet's own count over the 23 hours to 09:08 EST on 2026-12-24 (201 VM
jobs of 16 GB or more; data in the CI utilisation session's `ana2.json`)
agrees: on a second visit to a disk a
build compiled a median of 0 third-party crates (450 to 520 without a disk),
and `plurx-core` was rebuilt in 18 of 18 archives and 30 of 31 gates, with a
median of 92 to 221 files changed.

So this cache cannot save more than it does. A target holds one version of
each crate, the last one built, and a build reuses it only if the crate's
files are the same as in the build before. `plurx-core` is 647,000 lines;
97 of main's 294 merges in the seven days to 2026-12-24 changed it (44 of them
under `store`, 235,000 lines), and open branches sit on different mains. Two
things would change that, and neither is in this script:

- a smaller `plurx-core`, so a change rebuilds less (the split, same effort);
- compiler outputs kept by content, not by last build, so a branch can reuse
  what any earlier build of the same sources made. `compile.yml` has this
  for targeted checks (sccache), but the size rule in
  `.github/actions/cargo-cache` gives it free space less 50 GiB, which on a
  58 GiB cache disk is nothing once about 7 GiB is in use: runs 20133, 19876,
  19669 and 19490 each said `Cargo compiler cache: none`. The lanes do not
  use it, by policy.

  A trial of it from 2026-12-24 to 26 found it not worth a larger disk. With
  every cacheable output present, a `plurxd-http` check built in 4 min 20 s
  instead of 12 min 29 s, and a `plurx-core` one in 3 min 12 s instead of
  4 min 6 s (run 21278); test programs are binaries, which sccache does not
  store. But the hits are rare. Replaying the 98 unit checks of
  2026-12-22 to 26 by their sources, one cache shared by every machine would
  have had `plurx-core` for 31 of the 92 that build it and saved about 91 s a
  check; with checks spread at random over three disks, 14 of 92 and about
  37 s. These are generous estimates: nothing is evicted, and changes to
  tests, docs and `Cargo.lock` count as no change. They leave out crates from
  outside the workspace, about 45 s more when the lane target is empty.
