# The macOS type-check on Linux

**Status:** built · Added 2026-12-22 · effort E-5EA5A6426C · Owner:
`scripts/check-macos-cross`, `.forgejo/workflows/main-fast-lane.yml`
(`rust_compile`)

Every ready push that selects the Rust gate also type-checks `plurxd` and
`plurx-desktop-control` for `aarch64-apple-darwin`, on Linux, as part of
`make fast-rust-gate`. No Apple runner is involved. It runs at the same time as
the gate's standalone Clippy pass, in its own target directory
([RUST-GATE-IMAGE.md](RUST-GATE-IMAGE.md), "Two builds at once").

## The gap it closes

Commit 389616d9c put a function between another function's doc comment and its
`#[cfg(target_os = "linux")]`. The helper stayed Linux-only while its new
caller compiled everywhere, so `plurxd-media-core` failed on macOS with E0425.
Every Rust compiler a pull request reaches runs on Linux. The Apple jobs build
Swift (the server tray and the mobile apps), never Cargo. The break reached
`main` and was found by building on a Mac by hand while cutting v0.12.0; the
tag could not have produced the macOS archive or the disk image.

## Why Linux can do it

`cargo check` stops before code generation and linking, so it needs only the
target's `rust-std`, which the rust-gate image carries. The one thing that
wants an Apple C compiler is the build scripts of vendored C libraries
(SQLite, ring, LZ4, Oniguruma, wasmtime). A check never reads the objects they
produce, so the script gives the `aarch64-apple-darwin` C compiler and
archiver a stub that creates empty files. The host's own build scripts and
proc macros keep the real compiler. No Apple SDK is needed or stored. The stub
lives at a fixed path in the target directory, because Cargo reruns those build
scripts whenever the compiler's path changes.

The packages, `--bins` and `plurxd/cluster` are those of the `macos_build` job
in `.github/workflows/github-release.yml`.
`tests/operations/test_macos_cross_check.py` compares the two, so a package
added to the release has to be added here.

## What it does not prove

- C code, linking, signing, or anything at run time on macOS.
- Tests: `#[cfg(test)]` code is not checked for macOS.
- The dev profile is used, so code behind `cfg(not(debug_assertions))` is not
  checked.
- `effort-ci.yml` and `ci.yml` do not run it, so an effort's task branches
  learn of a macOS break at the effort's pull request into `main`.
- `plurx-tray` is not included. The macOS release does not build it; the macOS
  tray is the Swift package under `clients/server-tray/macos`.

## Run it

```sh
rustup target add aarch64-apple-darwin   # once; the rust-gate image has it
scripts/check-macos-cross
```

It works on Linux and on a Mac.
