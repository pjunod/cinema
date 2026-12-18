# Vendored dolby_vision 3.4.0

This directory is the crates.io `dolby_vision` 3.4.0 package, licensed under
MIT, from [quietvoid/dovi_tool](https://github.com/quietvoid/dovi_tool/tree/main/dolby_vision).
Plurx uses it for one thing: the Profile 7 → Profile 8.1 RPU rewrite in
`crates/plurx-core/src/transcode/dvconvert.rs`, which runs inside `plurxd`
on every video sample of a converted disc remux.

Plurx changes nothing about what a well-formed RPU parses or writes to. It
changes what the crate does with a malformed one. Three places sized an
allocation from a ue(v) count read straight out of the RPU with no check
that the count could fit in the bytes that remained, so a corrupted RPU — or
one made on purpose — could ask the allocator for tens of gigabytes, and
Rust's answer to a failed allocation is an abort, not an error; on the far
side of the muxer that abort is `plurxd`'s. Two more places panicked on
input a valid RPU is a few bits away from; those unwind the converting task
rather than the process (the release profile keeps `panic = "unwind"` and
`plurxd`'s hook reports them), and are refusals now for the same reason.

The `rpu_rewrite` fuzz target (`fuzz/parsers/fuzz_targets/rpu_rewrite.rs`,
P-02 M8) found the first of these within its first minute on 2026-09-24:
eight bytes of `tests/playback/dv-p7-rpu.hex` changed so that
`num_ext_blocks` read in the hundreds of millions, and
`CmV40DmData::with_blocks_allocation` asked for 0x603c2cfd0 bytes (~25.8 GB).
The input is kept as `tests/playback/dv-p7-rpu-hostile-ext-blocks.hex` and
pinned by `an_rpu_claiming_billions_of_extension_blocks_is_refused_without_allocating`
in `dvconvert`'s tests. The other two allocation sites were found by reading
the crate for the same shape; patches 2 and 3 are the target's second and
third findings; patches 4 and 5 came out of the branch's adversarial review.

| # | File | Change |
|---|---|---|
| 1 | `src/rpu/extension_metadata/mod.rs` | `DmData::parse` refuses a `num_ext_blocks` larger than the bits left divided by 9 (one block is at least ue(0) plus an 8-bit level) before `with_blocks_allocation` runs. |
| 1 | `src/rpu/rpu_data_mapping.rs` | `RpuDataMapping::parse` refuses a `num_pivots_minus2` whose pivots (each `bl_bit_depth` bits) cannot fit in the bits left, with a checked `+ 2`, before `vec![0; num_pivots]`. The `num_pieces` capacities further down derive from the same count and are bounded by it. |
| 2 | `src/rpu/rpu_data_mapping.rs` | `DoviPolynomialCurve::parse` refuses a curve with `poly_order_minus1 == 0` and `linear_interp_flag` set, where upstream stops with `unimplemented!()`. Found by the same target on its second run: two bits of the fixture turn a parse into a panic. |
| 3 | `src/rpu/extension_metadata/blocks/level8.rs`, `level9.rs`, `level10.rs` | Each `parse` refuses an `ext_block_length` outside the set the block knows (8: 10/12/13/19/25; 9: 1/17; 10: 5/21) before reading the block. Upstream read the block and then hit `unreachable!()` in `required_bits` during validation. The target's third finding, at ten thousand executions. |
| 4 | `src/rpu/extension_metadata/{mod,cmv29,cmv40}.rs`, `src/rpu/rpu_data_mapping.rs` | The pre-allocations those counts drive are capped as capacity hints (`MAX_EXT_BLOCKS_PREALLOCATED` = 64 blocks, `MAX_PIECES_PREALLOCATED` = 16 pieces). Patch 1's bounds scale with the input, and an fMP4 sample may carry a NAL of up to 2 GiB, so a count that fits the bits left could still reserve hundreds of bytes per input byte; a hint changes nothing about what parses. `dvconvert` adds the absolute ceiling (`MAX_RPU_NAL_BYTES` = 64 KiB) on its side. |
| 5 | `src/rpu/rpu_data_mapping.rs` | `RpuDataMapping::parse` refuses a piece whose `mapping_idc` differs from piece 0's in the same component. The struct holds one method per component and the writer emits it for every piece, but the parser accepted a mix and kept the last; a curve with one polynomial and one MMR piece then indexed past the polynomial's coefficient vectors in `write_hevc_unspec62_nalu` — reachable through `To81` on a MEL stream, whose mapping is kept. |
| 1 | `src/rpu/extension_metadata/blocks/reserved.rs` | `ReservedExtMetadataBlock::parse` refused an `ext_block_length` longer than the bytes left before `vec![0; ext_block_length]`. Patch 6 replaced that `parse` with `parse_ext_block`, which applies the same bound before reading any block's payload. |

### Patch 6 — keep extension blocks the crate has no type for (2026-12-03)

Patches 1–5 make a malformed RPU a refusal. Patch 6 is the other way round: a
*well-formed* RPU that carries an extension level the crate does not know was
refused too, and it must not be. Upstream's `parse_block` (in both `cmv29.rs`
and `cmv40.rs`) reaches its `Reserved` arm only through
`ensure!(false, "Unknown metadata block found…")`, so one CM4+ block — L15
Consumer Look, L16, L17, L18 Creative Environment, as a Dolby Vision 2
encoder writes them, or any later level — made the whole RPU unreadable, and
every route that parses an RPU (the P7 → 8.1 rewrite, the disk refit, the
reconstructed 8.1 window, display-target, the level scanner) failed on the
stream. That is upstream main and dovi_tool 2.3.4 as well (verified
2026-12-03); an earlier research note that 2.3.4 "keeps unknown levels as
Reserved" read past the `ensure!`. `Reserved` could not be written back
(`write` bailed) and reported its level as 0, so even a parse that kept it
would have lost it on any rewrite.

| File | Change |
|---|---|
| `src/rpu/extension_metadata/mod.rs` | New `parse_ext_block`, the one rule both DM versions use: read the block's `ext_block_length` payload bytes (bounded by the bytes left); for a level this DM version has a type for, keep the typed block only if it consumes every payload bit and `payload_bytes()` writes the same bytes back; otherwise keep a `Reserved` block with the level number and payload verbatim. `add_block` accepts a reserved block. |
| `src/rpu/extension_metadata/{cmv29,cmv40}.rs` | `parse_block` calls `parse_ext_block` (no more `ensure!(false)` or "Disallowed block level" refusal). `validate`'s level and count rules apply to typed blocks; CM v4.0 still needs an L254 (typed or verbatim) and at most one typed. |
| `src/rpu/extension_metadata/blocks/mod.rs` | `ExtMetadataBlock::payload_bytes()`: a block's wire payload, padding included. `validate_correct_dm_data` accepts a reserved block in either DM version. |
| `src/rpu/extension_metadata/blocks/reserved.rs` | `level()` returns the level read from the bitstream; `write` writes the payload verbatim (refusing one whose length disagrees with `ext_block_length`); `data` deserialises; the old `parse` is gone (see patch 1's row). |

So an unknown level (L15–L18, 200…), a known level grown to a new length (an
L8 of a length no layout defines, an L1 past five bytes), a known level using
bits its type drops (an extended L11 setting byte 1's top bits or byte 3), and
a level that belongs to the other DM version are all kept byte for byte, and
a rewrite (`convert_with_mode`, mapping removal) writes them back unchanged.
An explicit removal or replacement by level number (`remove_metadata_level`,
`replace_metadata_level`, and through them crop and the active-area setters)
is unchanged from upstream: it removes every block of that level, verbatim
ones included, so a replaced L5 never leaves the old active area beside the
new one.
Patch 3's length refusals now steer such an L8/L9/L10 to the verbatim path
instead of failing the RPU.

Well-formed RPUs without such blocks parse and write exactly as before. The
round trips are pinned by
`crates/plurx-core/src/transcode/dv_ext_blocks_tests.rs`, whose oracle is the
block's bits in the RPU, not the crate.

**Why a vendored patch, not dovi_tool PR #362.** That PR (draft since
2025-07, head `018959004a0d`) adds typed L15–L18 from verifier output, but
leaves the `ensure!(false)` for every other level, leaves `Reserved::write`
bailing and leaves L11 fixed at four bytes; its author has declined to merge
CM4+ information without specifications. Typed L15–L18 would also be
semantics plurx cannot yet verify on a real source. Keeping unknown blocks
verbatim needs no semantics, covers every level number, and is small enough
to offer upstream as is (`diff -ru` of this directory against the
crates.io 3.4.0 source below).

Each refusal is an ordinary `anyhow` error, which `dvconvert` reports as
`DvConvertError::Unreadable` with the whole chain (`{error:#}`), so the
operator reads the count that was refused rather than the metadata version
it sat in. Well-formed RPUs are unaffected: every bound is one the RPU's own
bytes must already satisfy for the parse that follows to succeed, and the
caps are capacity hints. The crate's bit reader, `bitvec_helpers`, is
vendored beside this one for two overflows of its own.

Cargo records this package as path-sourced, which means cargo-audit skips it.
The weekly `rust-audit.yml` job uses `scripts/vendor-audit-lock` to restore this
exact release's registry source and checksum before a second advisory scan.
That check must remain until this directory is removed.

Source: <https://crates.io/crates/dolby_vision/3.4.0>

Only `Cargo.toml` and `src/` are load-bearing in Plurx's build. The retained
license, README, changelog, examples and benches are upstream provenance, not
an in-place test suite; the workspace excludes this directory deliberately.
Every file but the Markdown is a DV build dependency input (below), so any
edit here needs a new dependency publication.
Remove this vendor when an upstream release bounds these allocations; the
change is small enough to offer upstream as is.

**One parser everywhere.** The two other places that parse RPUs build
this crate too, never an upstream copy, through
`tools/dv_processing/prepare-dovi-source.sh`: dovi_tool 2.3.3 at its pinned
commit, with its in-tree `dolby_vision` replaced by this directory and
`bitvec_helpers` by the vendored one (`tools/dv_processing/dovi_tool.Cargo.lock`).

- `libdovi.a` in the DV helper bundle (the FEL renderer, `refit_mode.h`,
  `author_p81`, `scan_title`) is this crate's C API (`capi.rs`), built in the
  media-runtime dependency image by `tools/dv_processing/build-dependencies.sh`.
  Every file here but the Markdown is in `tools/dv_processing/dependency-inputs.sh`,
  so the application build refuses a dependency image built from another
  copy. The helper stage of `Dockerfile` runs
  `controls/test_libdovi_unknown_levels.c` on the libdovi it links: every RPU
  of the synthetic CM4+ vectors writes back byte for byte, and keeps its
  untyped blocks through the conversion `author_p81` runs.
- The disk conversion (`crates/plurxd/src/dv_disk.rs`) runs a dovi_tool built
  from that tree (`dovi-tool-build` in `docker/Dockerfile.media-runtime`) for
  `extract-rpu`, `info`, `convert` and `inject-rpu`, and that stage runs
  `controls/test_dovi_tool_unknown_levels.sh` before the binary ships.

`controls/check_unknown_levels.py` judges both: it finds each untyped block's
bits in every RPU with a reader of its own. Stock dovi_tool 2.3.3 (built
from its tagged source) and an unpatched 3.4.0 libdovi fail those controls:
both refuse the vectors' first
RPU ("Block level 11 should have length 4"; "Failed parsing RPU: CM v4.0").
