# Rust unit test inputs and reuse

**Status:** open

`Keys.key(crate)` is SHA-256 over `rust-units-key-v1`, the crate name, and the
sorted `mode input-digest path` lines of its input set, all read from git objects of
one commit (no checkout). The digest is the Git blob ID except for the shared
manifest contribution described below. The input set
([`rust-unit-inputs.toml`](../../validation/rust-unit-inputs.toml) explains it
in place) is:

1. every tracked file outside `crates/` that no `exempt` glob matches — so
   `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `clippy.toml`,
   `vendor/**` and anything new at the top level re-key **every** crate;
2. every workspace member manifest, because Cargo unifies features across
   the workspace archive build. For unrelated crates under resolver 2, the
   selector can omit a feature forwarding edge when the same direct
   path dependency already receives that feature unconditionally through
   the member's dev-dependencies. The member must have a tested library.
   Host builds, ambiguous declarations and other feature changes keep the
   conservative rule. The member, consumers, explicit file readers and
   workspace checks still use the original manifest bytes.
   The key also includes the `harness`: `rust-units.yml` (which pins the CI
   image digest and the nextest release),
   `compile.yml` ([§4a](RUST-UNIT-FANOUT.md#4a-development-checks-count)),
   `.config/nextest.toml`, the FFmpeg, native-deps and Cargo cache actions, the
   scripts the build runs, `validation/rust_units.py` and the inputs file
   itself;
3. the directories of the crate and of every workspace crate in its closure:
   its normal, build and dev dependencies, then their normal and build
   dependencies (a dependency's dev-dependencies are not part of your test
   binary), plus external path dependencies;
4. every tracked path a closure crate names through `../` in a string literal
   (`include_str!`, `include!`, `concat!(env!("CARGO_MANIFEST_DIR"), "/../..")`,
   `Path::join("../../scripts/mkpgs")`), resolved against the file's and the
   manifest's directory — this is how `plurxd` picks up `scripts/mkpgs`,
   `docs/CLIENTS.md` and the `tests/playback` fixtures although those trees are
   exempt;
5. the declared `reads` of the crate's own `[[dynamic]]` sites: a test that
   finds the workspace at run time (`CARGO_MANIFEST_DIR` then `.parent()`/
   `.ancestors()`/`.pop()`) can read anything, so each such site is declared
   with what it reads and which tests read it. These key only the declaring
   crate (no other crate links its tests), and when they are the only inputs
   that changed, only those named tests are due — the rest of the crate's
   inputs are unchanged. `tests/validation/test_rust_units.py` fails when a
   site appears, moves function, or disappears without the declaration
   changing; the archive job fails when a named test does not exist.

For a follow-up commit on an open PR, the merge-base can predate commits that
were already tested. The selector walks back through at most eight first
parents while a crate's non-dynamic inputs still match, and also reads the
authenticated receipts of those commits. It can reuse individual passes
outside the declared readers. A run publishes only what it ran, so a pass
reused twice is still found under the key that produced it. The selector never
transfers an old listing, a reader, or a case that failed under the current key
or on a nearer commit. It looks no further back than the first commit, the head
included, with a receipt it cannot read or authenticate. A crate is dropped when its passes cover a listing
authenticated under the current key. Otherwise the current archive supplies
the inventory, so a missing or new case remains due.

These earlier passes come from lane runs only. A development check counts only
for a head with the same workspace key, which every run-time read changes.

Consequences worth knowing: a change under `crates/plurxd/src` also makes
plurx-core's three census tests due (they read plurxd's sources), and any
crate's `src` change makes plurxd's seam census test due, but not the rest of
either crate; a `plurxd/build.rs` change re-keys plurxd and nothing else; `git describe`
(embedded by plurxd's build script) is deliberately not an input — it is the
commit's identity, not its content. Exempting a tree is a claim that no Rust
test reads it except as items 4 and 5 find; keep that list to documentation,
clients, CI configuration and non-Rust test suites.

See [receipt authentication](RUST-UNIT-FANOUT.md#4-receipts--how-a-pass-is-reused-and-when-it-is-not) for the evidence required to skip a test.
