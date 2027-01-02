# Third-party notices — what ships inside plurx, and under what terms

Companion to [LICENSE](LICENSE) (plurx's own terms) and [NOTICE](NOTICE) —
this file is *what else is in the box*, and the attribution those components
require. Full license texts that are not Apache-2.0 live in
[`licenses/`](licenses/); Apache-2.0 components are covered by the root
[LICENSE](LICENSE).

plurx is Apache-2.0. The independently built support service includes
MPL-2.0 libraries for passkey validation (§4); their upstream source and
license notices are identified below. ffmpeg is invoked rather than linked
(§1), and JUnit is test-scoped and does not reach shipped artifacts (§5).

Dependency licenses come from `cargo metadata` over the resolved graph, not
from `Cargo.lock` — the lockfile records versions and sources, never license
fields, so an audit claiming to read licenses "from Cargo.lock" has not done
the work. 625 source-bearing crates in the root workspace · license fields
verified 2026-10-29; the graph itself re-checked against `Cargo.lock`
on 2026-09-22, when the vendored Hiqlite `backup` feature stopped
enabling S3 and fourteen crates reached only through it left the
resolution, and on 2026-09-24, when `ring` became the only rustls provider
and the six crates reached only through `aws-lc-rs` (`aws-lc-rs`,
`aws-lc-sys`, `cmake`, `dunce`, `fs_extra`, `jobserver`) left it. The
crate counts and the §4 license summary were recomputed from `cargo metadata`
on 2026-09-25 and 2026-10-03, when the sharing transport added
`hickory-proto` and its `critical-section` / `portable-atomic` dependencies;
`tests/operations/test_license_notices.py` holds the summary,
the counts and the full list to one another. The graph and declared SPDX
expressions were rechecked with pinned, locked `cargo metadata` on 2026-10-12
for the independent support service dependencies. The desktop controller and
Linux GTK tray dependencies were rechecked against the combined locked
workspace metadata on 2026-10-19. The Wasmtime 50.0.0 / Cranelift
0.137.0 graph and declared license fields were rechecked against locked
workspace metadata on 2026-10-29.

---

## 1. ffmpeg — invoked as a subprocess, never linked

**What it is:** plurx shells out to `ffmpeg` and `ffprobe` for probing,
remux, transcode, frame grabs, and DVR capture. There are 105 such call
sites — 69 under `crates/plurxd/src/` and 36 under
`crates/plurx-core/src/` — and every one of them is a `Command::new(...)`.
The Rust daemon and core have no `libav*` bindings, no `ffmpeg-sys`/`ffmpeg-next` crate, no
`dlopen`/`libloading` of a media library, and neither `build.rs` links
anything (they stamp version strings). The single `#[link]` attribute in the
tree is `ntdll` in `crates/plurx-core/src/process_control.rs`.

**Why that matters:** running a separate program does not create a
derivative work of it. ffmpeg's license — LGPL-2.1 for a default build,
GPL-2.0 or GPL-3.0 once compiled with x264, x265, or other GPL components —
does not reach plurx, whatever build you point it at. This is the claim the
whole license choice rests on, which is why the call-site locations are named
above: check them, don't take them.

**Where the obligation does exist:** `deploy/install` installs ffmpeg from
the host's own package manager (`apt`, `dnf`, `pacman`, `zypper`, `apk`,
`brew`), so a source install redistributes nothing. The `Dockerfile` is
different — it installs both Debian `ffmpeg` and `jellyfin-ffmpeg8` into the
runtime image. Both are GPL builds. Publishing that image is redistribution
of GPL binaries and carries the GPL's source-offer obligation for those
binaries, not for plurx. Two ways to stay clean:

```bash
# Either: keep built images in your own registry, not a public one, or
# drop ffmpeg from the image and let the host provide it, the way
# deploy/install already does on bare metal.
```

`docker/Dockerfile.store-shard` installs no ffmpeg and is unaffected.

**How to read it:** the distinction is linkage, not proximity. Shipping
ffmpeg *next to* plurx is aggregation and leaves plurx's license alone;
shipping it *inside* plurx's address space would not, which is why the
subprocess boundary is load-bearing and should stay that way.

**macOS native Vulkan media builds.** libplacebo uses the header-only
[fast_float](https://github.com/fastfloat/fast_float) library, pinned to
`97b54ca9e75f5303507699d27c6b4f4efe4641a1`, for floating-point parsing on older
macOS deployment targets. Copyright (c) 2021 The fast_float authors. plurx
uses its MIT license option; the [full text](licenses/fast_float-MIT.txt)
retains that notice. The exact source archive, including its upstream license
texts, travels with the media package's native Vulkan source offer. These
headers are compiled into libplacebo inside the FFmpeg subprocess, separately
from the Rust dependency graph.

---

## 2. Bundled in the web UI

These are served to every browser as part of the embedded SPA
(`crates/plurxd/src/web/`), so they are distributed with every copy of plurx
and every container image.

| Component | Version | License | Copyright |
|---|---|---|---|
| [hls.js](https://github.com/video-dev/hls.js) | 1.6.19 | Apache-2.0 | Dailymotion and the hls.js contributors |
| [eventemitter3](https://github.com/primus/eventemitter3) | bundled in `hls.min.js` | MIT — [full text](licenses/eventemitter3-MIT.txt) | Copyright (c) 2014 Arnout Kazemier |
| [url-toolkit](https://github.com/tjenkinson/url-toolkit) | bundled in `hls.min.js` | Apache-2.0 | Tom Jenkinson |
| [Material Design icons](https://github.com/google/material-design-icons) | inline SVG paths | Apache-2.0 | Google LLC |
| [Inter](https://github.com/rsms/inter) | subset `woff2` | SIL OFL 1.1 — [full text](licenses/Inter-OFL.txt) | Copyright (c) 2016 The Inter Project Authors (https://github.com/rsms/inter) |
| [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) | subset `woff2` | SIL OFL 1.1 — [full text](licenses/JetBrainsMono-OFL.txt) | Copyright 2020 The JetBrains Mono Project Authors (https://github.com/JetBrains/JetBrainsMono) |

**hls.js and what it carries.** `hls.min.js` is the upstream minified `dist`
build with its license header stripped by the minifier. hls.js 1.6.19
declares no runtime `dependencies`; it bundles its build-time dependencies
directly into `dist`, so eventemitter3 and url-toolkit ship inside that one
file. They are separate copyright holders with their own terms — MIT
requires its notice in all copies — and one row for hls.js does not discharge
them. This table plus `licenses/` is their attribution.

**Material icons.** Four icon paths are inlined as SVG in
`crates/plurxd/src/web/detail/helpers.js` (search `Apache-2.0 Google Material
icon paths`) so the self-hosted client needs no icon font and no CDN.

**The fonts.** Both are inlined as `data:font/woff2` URIs in
`crates/plurxd/src/web/app.css` — three faces: JetBrains Mono 500 and 700, and
Inter variable 100–900. Both are
**subset** (Inter to ~330 codepoints, JetBrains Mono to ~512) and remain
under the OFL, which permits subsetting, modification, bundling, and
commercial use. Its one operative condition here is that each copyright
notice and the complete license text travel with the font — which is what
`licenses/Inter-OFL.txt` and `licenses/JetBrainsMono-OFL.txt` are for.
Neither upstream declares a Reserved Font Name, so no renaming is required.

Both paths above moved out of `index.html` when the web shell was cut into a
tree (`docs/clients/WEB-SHELL-LAYOUT.md`). Nothing about what is served
changed — only which file to open.

---

## 3. Vendored Rust crates — upstream sources, locally modified

Nine crates are vendored under `vendor/` rather than pulled from crates.io.
Each carries a `PLURX-PATCH.md` recording what plurx changed and why.

| Crate | Version | License | Upstream | Changes |
|---|---|---|---|---|
| `gemm-common` | 0.19.0 | MIT | Sarah Ek · [sarah-ek/gemm](https://github.com/sarah-ek/gemm) | [four function-local ARM FP16 requirements](vendor/gemm-common/PLURX-PATCH.md) |
| `hiqlite` | 0.14.0 | Apache-2.0 | Sebastian Dobe · [sebadob/hiqlite](https://github.com/sebadob/hiqlite) | [39 clustering patches](vendor/hiqlite/PLURX-PATCH.md) |
| `hiqlite-wal` | 0.14.0 | Apache-2.0 | Sebastian Dobe · [sebadob/hiqlite](https://github.com/sebadob/hiqlite) | [3 restart-recovery patches and 1 K-06 startup patch](vendor/hiqlite-wal/PLURX-PATCH.md) |
| `s3-simple` | 0.8.0 | Apache-2.0 | Sebastian Dobe · [sebadob/s3-simple](https://github.com/sebadob/s3-simple) | [quick-xml bump for RUSTSEC-2026-0194/0195 and four unreferenced edges dropped](vendor/s3-simple/PLURX-PATCH.md) |
| `rust_decimal` | 1.42.1 | MIT | Paul Mason · [paupino/rust-decimal](https://github.com/paupino/rust-decimal) | [rkyv 0.7 removal for RUSTSEC-2026-0235](vendor/rust_decimal/PLURX-PATCH.md) |
| `dolby_vision` | 3.4.0 | MIT | quietvoid · [quietvoid/dovi_tool](https://github.com/quietvoid/dovi_tool/tree/main/dolby_vision) | [five refusals where a malformed RPU allocated or panicked; extension blocks without a type kept verbatim](vendor/dolby_vision/PLURX-PATCH.md) |
| `bitvec_helpers` | 4.0.2 | MIT | quietvoid · [quietvoid/bitvec_helpers](https://github.com/quietvoid/bitvec_helpers) | [two Exp-Golomb overflows refused](vendor/bitvec_helpers/PLURX-PATCH.md) |
| `ksni` | 0.3.6 | Unlicense | iovxw · [iovxw/ksni](https://github.com/iovxw/ksni) | [consistent D-Bus menu item IDs](vendor/ksni/PLURX-PATCH.md) |
| `openraft` | 0.9.25 | MIT OR Apache-2.0 (redistributed under Apache-2.0) | Databend Labs · [databendlabs/openraft](https://github.com/databendlabs/openraft) | [negotiated pre-vote: a stalled voter cannot depose a healthy leader](vendor/openraft/PLURX-PATCH.md) |

Each directory retains its upstream license text; `ksni` uses
[UNLICENSE](vendor/ksni/UNLICENSE). The `openraft` crates.io package ships no
license file, so its directory carries the Apache-2.0 text it is redistributed
under as [LICENSE-APACHE](vendor/openraft/LICENSE-APACHE).

`s3-simple` is vendored but is not part of the default resolution: plurx
builds hiqlite without `backup`/`s3`, so it reaches no shipped binary and
carries no row in the resolved-dependency table below. It is attributed here
because the repository redistributes the modified source. See
[vendor/s3-simple/PLURX-PATCH.md](vendor/s3-simple/PLURX-PATCH.md).

For the Apache-2.0 crates (including `openraft` as redistributed here), §4(b) asks that modified files carry
prominent notices of the change. `PLURX-PATCH.md` records every change at the
directory level, which is how the patches are kept reviewable against
upstream; it is not a per-file annotation. `rust_decimal` is MIT, where no
such requirement applies.

---

## 4. Rust dependencies

625 source-bearing crates resolve into a plurx build, excluding the ten
first-party crates and the vendored ones above (`s3-simple` resolves only in
the fork's optional backup graph, never in this one). The independently built support service adds five MPL-2.0 libraries for
passkey validation; the other selected license terms are permissive:

`plurx-desktop-control` and `plurx-tray` are first-party Apache-2.0 crates.
The Linux tray's gtk-rs Rust bindings, including `gtk4`, `glib` and `gio`,
appear below under their declared crate licenses. The native desktop
package depends on the host's GTK4 and GLib shared libraries, supplied by
distribution packages; those system libraries are distinct from the Rust
binding crates and are not bundled in `plurx-desktop`. See the
[desktop package manifest](deploy/packaging/desktop-nfpm.yaml).

| License expression | Crates |
|---|---:|
| `MIT OR Apache-2.0` | 294 |
| `MIT` | 147 |
| `Apache-2.0 OR MIT` | 42 |
| `Apache-2.0 WITH LLVM-exception` | 28 |
| `MIT/Apache-2.0` | 22 |
| `Unicode-3.0` | 18 |
| `Apache-2.0` | 14 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 10 |
| `MPL-2.0` | 5 |
| `Unlicense OR MIT` | 5 |
| `Unlicense/MIT` | 4 |
| `Apache-2.0 OR ISC OR MIT` | 3 |
| `Apache-2.0/MIT` | 3 |
| `Zlib OR Apache-2.0 OR MIT` | 3 |
| `Apache-2.0 OR MIT OR Zlib` | 2 |
| `BSD-2-Clause` | 2 |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 |
| `CDLA-Permissive-2.0` | 2 |
| `ISC` | 2 |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 2 |
| `MIT OR Apache-2.0 OR Zlib` | 2 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 1 |
| `0BSD OR MIT OR Apache-2.0` | 1 |
| `Apache-2.0 / MIT` | 1 |
| `Apache-2.0 AND ISC` | 1 |
| `Apache-2.0 OR BSL-1.0` | 1 |
| `BSD-2-Clause OR MIT OR Apache-2.0` | 1 |
| `BSD-3-Clause` | 1 |
| `MIT AND BSD-3-Clause` | 1 |
| `MIT OR BSD-3-Clause` | 1 |
| `MIT OR Zlib OR Apache-2.0` | 1 |
| `MIT-0` | 1 |
| `Zlib` | 1 |

`r-efi` also offers a copyleft license option (`MIT OR Apache-2.0 OR LGPL-2.1-or-later`). It is a disjunction, so
plurx takes it under MIT — and the crate is a UEFI-target shim that does not
compile for Linux or macOS.


The support service's `base64urlsafedata`, `webauthn-attestation-ca`,
`webauthn-rs`, `webauthn-rs-core` and `webauthn-rs-proto` are unmodified
MPL-2.0 v0.5.5 libraries. The full license accompanies the service in
[licenses/MPL-2.0.txt](licenses/MPL-2.0.txt). Recipients can obtain their exact
Source Code Form under MPL-2.0 from the corresponding crates.io source archives:

- [base64urlsafedata 0.5.5](https://static.crates.io/crates/base64urlsafedata/base64urlsafedata-0.5.5.crate).
- [webauthn-attestation-ca 0.5.5](https://static.crates.io/crates/webauthn-attestation-ca/webauthn-attestation-ca-0.5.5.crate).
- [webauthn-rs 0.5.5](https://static.crates.io/crates/webauthn-rs/webauthn-rs-0.5.5.crate).
- [webauthn-rs-core 0.5.5](https://static.crates.io/crates/webauthn-rs-core/webauthn-rs-core-0.5.5.crate).
- [webauthn-rs-proto 0.5.5](https://static.crates.io/crates/webauthn-rs-proto/webauthn-rs-proto-0.5.5.crate).

`Cargo.lock` records each resolved source/checksum. `cargo vendor --locked`
obtains those same sources. Preserve this notice and license with support
distributions.

`truehd` 0.8.1 and `oamd` 0.1.3 each ship an Apache-2.0 NOTICE file,
reproduced here as section 4(d) of that license requires:

> truehd
> Copyright 2025-2026 Rainbaby
> Project: https://github.com/truehdd/truehdd

> oamd
> Copyright 2025-2026 Rainbaby
> Project: https://github.com/truehdd/oamd

Crates under `Unicode-3.0` (18) and `CDLA-Permissive-2.0` (2, the webpki root
stores) are permissive with attribution requirements, satisfied by this file.

Two limits worth stating rather than hiding. This table reproduces each
crate's declared SPDX expression only: `onig_sys` and `lz4-sys`
statically link bundled C whose own upstream notices are not carried here.
And the repo has more lockfiles than the root one. `fuzz/Cargo.lock`,
`fuzz/parsers/Cargo.lock`, `tests/workspaces/hiqlite-m0/Cargo.lock` and
`tests/workspaces/tokenizer-backends/Cargo.lock` resolve crate versions the root lock
does not (`libfuzzer-sys`, `arbitrary`, `rkyv`, `fancy-regex` 0.14.0, and
others), and `vendor/hiqlite/Cargo.lock`, `vendor/hiqlite-wal/Cargo.lock`,
`vendor/dolby_vision/Cargo.lock` and `vendor/bitvec_helpers/Cargo.lock` pin
the vendored crates' own test lanes. All are permissive and none of those
workspaces ships in any artifact, so they are out of scope for distribution,
but they are not covered by the table above.

<details>
<summary>Full crate list (625)</summary>

| Crate | Version | License |
|---|---|---|
| `addr2line` | 0.26.1 | Apache-2.0 OR MIT |
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |
| `aead` | 0.5.2 | MIT OR Apache-2.0 |
| `ahash` | 0.8.12 | MIT OR Apache-2.0 |
| `aho-corasick` | 1.1.4 | Unlicense OR MIT |
| `allocator-api2` | 0.2.21 | MIT OR Apache-2.0 |
| `android_system_properties` | 0.1.6 | MIT OR Apache-2.0 |
| `anstream` | 1.0.0 | MIT OR Apache-2.0 |
| `anstyle` | 1.0.14 | MIT OR Apache-2.0 |
| `anstyle-parse` | 1.0.0 | MIT OR Apache-2.0 |
| `anstyle-query` | 1.1.5 | MIT OR Apache-2.0 |
| `anstyle-wincon` | 3.0.11 | MIT OR Apache-2.0 |
| `anyerror` | 0.1.13 | Apache-2.0 |
| `anyhow` | 1.0.104 | MIT OR Apache-2.0 |
| `arbitrary` | 1.5.0 | MIT OR Apache-2.0 |
| `arc-swap` | 1.9.2 | MIT OR Apache-2.0 |
| `argon2` | 0.5.3 | MIT OR Apache-2.0 |
| `arrayvec` | 0.7.8 | MIT OR Apache-2.0 |
| `asn1-rs` | 0.6.2 | MIT OR Apache-2.0 |
| `asn1-rs` | 0.7.2 | MIT OR Apache-2.0 |
| `asn1-rs-derive` | 0.5.1 | MIT OR Apache-2.0 |
| `asn1-rs-derive` | 0.6.0 | MIT OR Apache-2.0 |
| `asn1-rs-impl` | 0.2.0 | MIT/Apache-2.0 |
| `async-broadcast` | 0.7.2 | MIT OR Apache-2.0 |
| `async-channel` | 2.5.0 | Apache-2.0 OR MIT |
| `async-executor` | 1.14.0 | Apache-2.0 OR MIT |
| `async-io` | 2.6.0 | Apache-2.0 OR MIT |
| `async-lock` | 3.4.2 | Apache-2.0 OR MIT |
| `async-process` | 2.5.0 | Apache-2.0 OR MIT |
| `async-recursion` | 1.2.0 | MIT OR Apache-2.0 |
| `async-signal` | 0.2.14 | Apache-2.0 OR MIT |
| `async-stream` | 0.3.6 | MIT |
| `async-stream-impl` | 0.3.6 | MIT |
| `async-task` | 4.7.1 | Apache-2.0 OR MIT |
| `async-trait` | 0.1.91 | MIT OR Apache-2.0 |
| `atomic-waker` | 1.1.2 | Apache-2.0 OR MIT |
| `autocfg` | 1.5.1 | Apache-2.0 OR MIT |
| `axum` | 0.8.9 | MIT |
| `axum-core` | 0.5.6 | MIT |
| `axum-server` | 0.8.0 | MIT |
| `base64` | 0.13.1 | MIT/Apache-2.0 |
| `base64` | 0.21.7 | MIT OR Apache-2.0 |
| `base64` | 0.22.1 | MIT OR Apache-2.0 |
| `base64ct` | 1.8.3 | Apache-2.0 OR MIT |
| `base64urlsafedata` | 0.5.5 | MPL-2.0 |
| `bincode` | 2.0.1 | MIT |
| `bincode_derive` | 2.0.1 | MIT |
| `bit-set` | 0.8.0 | Apache-2.0 OR MIT |
| `bit-vec` | 0.8.0 | Apache-2.0 OR MIT |
| `bit-vec` | 0.9.1 | Apache-2.0 OR MIT |
| `bitflags` | 2.13.1 | MIT OR Apache-2.0 |
| `bitstream-io` | 4.10.0 | MIT/Apache-2.0 |
| `bitvec` | 1.1.1 | MIT |
| `blake2` | 0.10.6 | MIT OR Apache-2.0 |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 |
| `block-buffer` | 0.12.1 | MIT OR Apache-2.0 |
| `blocking` | 1.7.0 | Apache-2.0 OR MIT |
| `borrow-or-share` | 0.2.4 | MIT-0 |
| `borsh` | 1.8.0 | MIT OR Apache-2.0 |
| `borsh-derive` | 1.8.0 | Apache-2.0 |
| `bumpalo` | 3.20.3 | MIT OR Apache-2.0 |
| `byte-unit` | 5.2.5 | MIT |
| `bytecount` | 0.6.9 | Apache-2.0/MIT |
| `bytemuck` | 1.25.2 | Zlib OR Apache-2.0 OR MIT |
| `bytemuck_derive` | 1.12.1 | Zlib OR Apache-2.0 OR MIT |
| `byteorder` | 1.5.0 | Unlicense OR MIT |
| `bytes` | 1.12.1 | MIT |
| `cairo-rs` | 0.22.9 | MIT |
| `cairo-sys-rs` | 0.22.9 | MIT |
| `candle-core` | 0.11.0 | MIT OR Apache-2.0 |
| `candle-nn` | 0.11.0 | MIT OR Apache-2.0 |
| `candle-transformers` | 0.11.0 | MIT OR Apache-2.0 |
| `castaway` | 0.2.4 | MIT |
| `cc` | 1.4.0 | MIT OR Apache-2.0 |
| `cfg-expr` | 0.17.2 | MIT OR Apache-2.0 |
| `cfg-if` | 1.0.4 | MIT OR Apache-2.0 |
| `cfg_aliases` | 0.2.2 | MIT |
| `chacha20` | 0.10.2 | MIT OR Apache-2.0 |
| `chacha20` | 0.9.1 | Apache-2.0 OR MIT |
| `chacha20poly1305` | 0.10.1 | Apache-2.0 OR MIT |
| `chrono` | 0.4.45 | MIT OR Apache-2.0 |
| `cipher` | 0.4.4 | MIT OR Apache-2.0 |
| `clap` | 4.6.2 | MIT OR Apache-2.0 |
| `clap_builder` | 4.6.2 | MIT OR Apache-2.0 |
| `clap_derive` | 4.6.1 | MIT OR Apache-2.0 |
| `clap_lex` | 1.1.0 | MIT OR Apache-2.0 |
| `cobs` | 0.3.0 | MIT OR Apache-2.0 |
| `colorchoice` | 1.0.5 | MIT OR Apache-2.0 |
| `combine` | 4.6.7 | MIT |
| `compact_str` | 0.9.1 | MIT |
| `concurrent-queue` | 2.5.0 | Apache-2.0 OR MIT |
| `const-oid` | 0.10.2 | Apache-2.0 OR MIT |
| `core-foundation` | 0.10.1 | MIT OR Apache-2.0 |
| `core-foundation-sys` | 0.8.7 | MIT OR Apache-2.0 |
| `cpp_demangle` | 0.5.1 | MIT OR Apache-2.0 |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 |
| `cpufeatures` | 0.3.0 | MIT OR Apache-2.0 |
| `cranelift-assembler-x64` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-assembler-x64-meta` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-bforest` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-bitset` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-codegen` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-codegen-meta` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-codegen-shared` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-control` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-entity` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-frontend` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-isle` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-native` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `cranelift-srcgen` | 0.137.0 | Apache-2.0 WITH LLVM-exception |
| `crc` | 3.4.0 | MIT OR Apache-2.0 |
| `crc-catalog` | 2.5.0 | MIT OR Apache-2.0 |
| `crc32fast` | 1.5.0 | MIT OR Apache-2.0 |
| `critical-section` | 1.2.0 | MIT OR Apache-2.0 |
| `crossbeam` | 0.8.4 | MIT OR Apache-2.0 |
| `crossbeam-channel` | 0.5.16 | MIT OR Apache-2.0 |
| `crossbeam-deque` | 0.8.7 | MIT OR Apache-2.0 |
| `crossbeam-epoch` | 0.9.20 | MIT OR Apache-2.0 |
| `crossbeam-queue` | 0.3.13 | MIT OR Apache-2.0 |
| `crossbeam-utils` | 0.8.22 | MIT OR Apache-2.0 |
| `crunchy` | 0.2.4 | MIT |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 |
| `crypto-common` | 0.2.2 | MIT OR Apache-2.0 |
| `cryptr` | 0.10.0 | Apache-2.0 |
| `csv` | 1.4.0 | Unlicense/MIT |
| `csv-core` | 0.1.13 | Unlicense/MIT |
| `darling` | 0.20.11 | MIT |
| `darling_core` | 0.20.11 | MIT |
| `darling_macro` | 0.20.11 | MIT |
| `dary_heap` | 0.3.9 | MIT OR Apache-2.0 |
| `data-encoding` | 2.11.1 | MIT |
| `deadpool` | 0.13.0 | MIT OR Apache-2.0 |
| `deadpool-runtime` | 0.3.1 | MIT OR Apache-2.0 |
| `der-parser` | 10.0.0 | MIT OR Apache-2.0 |
| `der-parser` | 9.0.0 | MIT/Apache-2.0 |
| `deranged` | 0.5.8 | MIT OR Apache-2.0 |
| `derive_builder` | 0.20.2 | MIT OR Apache-2.0 |
| `derive_builder_core` | 0.20.2 | MIT OR Apache-2.0 |
| `derive_builder_macro` | 0.20.2 | MIT OR Apache-2.0 |
| `derive_more` | 1.0.0 | MIT |
| `derive_more-impl` | 1.0.0 | MIT |
| `digest` | 0.10.7 | MIT OR Apache-2.0 |
| `digest` | 0.11.3 | MIT OR Apache-2.0 |
| `displaydoc` | 0.2.7 | MIT OR Apache-2.0 |
| `dotenvy` | 0.15.7 | MIT |
| `dyn-clone` | 1.0.20 | MIT OR Apache-2.0 |
| `dyn-stack` | 0.13.2 | MIT |
| `dyn-stack-macros` | 0.1.3 | MIT |
| `either` | 1.17.0 | MIT OR Apache-2.0 |
| `email_address` | 0.2.9 | MIT |
| `embedded-io` | 0.4.0 | MIT OR Apache-2.0 |
| `embedded-io` | 0.6.1 | MIT OR Apache-2.0 |
| `encoding_rs` | 0.8.35 | (Apache-2.0 OR MIT) AND BSD-3-Clause |
| `endi` | 1.1.1 | MIT |
| `enum-as-inner` | 0.6.1 | MIT/Apache-2.0 |
| `enumflags2` | 0.7.12 | MIT OR Apache-2.0 |
| `enumflags2_derive` | 0.7.12 | MIT OR Apache-2.0 |
| `equivalent` | 1.0.2 | Apache-2.0 OR MIT |
| `errno` | 0.3.14 | MIT OR Apache-2.0 |
| `esaxx-rs` | 0.1.10 | Apache-2.0 |
| `event-listener` | 5.4.1 | Apache-2.0 OR MIT |
| `event-listener-strategy` | 0.5.4 | Apache-2.0 OR MIT |
| `fallible-iterator` | 0.3.0 | MIT/Apache-2.0 |
| `fallible-streaming-iterator` | 0.1.9 | MIT/Apache-2.0 |
| `fancy-regex` | 0.18.0 | MIT |
| `fancy-regex` | 0.19.0 | MIT |
| `fastrand` | 2.5.0 | Apache-2.0 OR MIT |
| `fastwebsockets` | 0.10.0 | Apache-2.0 |
| `field-offset` | 0.3.6 | MIT OR Apache-2.0 |
| `filetime` | 0.2.29 | MIT/Apache-2.0 |
| `find-msvc-tools` | 0.1.9 | MIT OR Apache-2.0 |
| `flate2` | 1.1.9 | MIT OR Apache-2.0 |
| `float8` | 0.7.0 | MIT |
| `fluent-uri` | 0.4.1 | MIT |
| `flume` | 0.12.0 | Apache-2.0/MIT |
| `fnv` | 1.0.7 | Apache-2.0 / MIT |
| `foldhash` | 0.2.0 | Zlib |
| `foreign-types` | 0.3.2 | MIT/Apache-2.0 |
| `foreign-types-shared` | 0.1.1 | MIT/Apache-2.0 |
| `form_urlencoded` | 1.2.2 | MIT OR Apache-2.0 |
| `fraction` | 0.16.0 | MIT OR Apache-2.0 |
| `fs-err` | 3.3.1 | MIT OR Apache-2.0 |
| `fs4` | 1.1.0 | MIT OR Apache-2.0 |
| `funty` | 2.0.0 | MIT |
| `futures` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-channel` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-core` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-executor` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-io` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-lite` | 2.6.1 | Apache-2.0 OR MIT |
| `futures-macro` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-sink` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-task` | 0.3.33 | MIT OR Apache-2.0 |
| `futures-util` | 0.3.33 | MIT OR Apache-2.0 |
| `gdk-pixbuf` | 0.22.0 | MIT |
| `gdk-pixbuf-sys` | 0.22.9 | MIT |
| `gdk4` | 0.11.5 | MIT |
| `gdk4-sys` | 0.11.5 | MIT |
| `gemm` | 0.19.0 | MIT |
| `gemm-c32` | 0.19.0 | MIT |
| `gemm-c64` | 0.19.0 | MIT |
| `gemm-f16` | 0.19.0 | MIT |
| `gemm-f32` | 0.19.0 | MIT |
| `gemm-f64` | 0.19.0 | MIT |
| `generic-array` | 0.14.7 | MIT |
| `getrandom` | 0.2.17 | MIT OR Apache-2.0 |
| `getrandom` | 0.3.4 | MIT OR Apache-2.0 |
| `getrandom` | 0.4.3 | MIT OR Apache-2.0 |
| `gimli` | 0.33.0 | MIT OR Apache-2.0 |
| `gio` | 0.22.10 | MIT |
| `gio-sys` | 0.22.9 | MIT |
| `glib` | 0.22.10 | MIT |
| `glib-macros` | 0.22.9 | MIT |
| `glib-sys` | 0.22.9 | MIT |
| `gobject-sys` | 0.22.9 | MIT |
| `graphene-rs` | 0.22.8 | MIT |
| `graphene-sys` | 0.22.9 | MIT |
| `gsk4` | 0.11.5 | MIT |
| `gsk4-sys` | 0.11.5 | MIT |
| `gtk4` | 0.11.5 | MIT |
| `gtk4-macros` | 0.11.5 | MIT |
| `gtk4-sys` | 0.11.5 | MIT |
| `h2` | 0.4.16 | MIT |
| `half` | 2.7.1 | MIT OR Apache-2.0 |
| `hashbrown` | 0.16.1 | MIT OR Apache-2.0 |
| `hashbrown` | 0.17.1 | MIT OR Apache-2.0 |
| `hashlink` | 0.12.1 | MIT OR Apache-2.0 |
| `heck` | 0.5.0 | MIT OR Apache-2.0 |
| `hermit-abi` | 0.5.2 | MIT OR Apache-2.0 |
| `hex` | 0.4.3 | MIT OR Apache-2.0 |
| `hickory-proto` | 0.26.3 | MIT OR Apache-2.0 |
| `hiqlite-derive` | 0.14.0 | Apache-2.0 |
| `hmac` | 0.12.1 | MIT OR Apache-2.0 |
| `hostname` | 0.4.2 | MIT |
| `http` | 1.4.2 | MIT OR Apache-2.0 |
| `http-body` | 1.1.0 | MIT |
| `http-body-util` | 0.1.4 | MIT |
| `http-range-header` | 0.4.2 | MIT |
| `httparse` | 1.10.1 | MIT OR Apache-2.0 |
| `httpdate` | 1.0.3 | MIT OR Apache-2.0 |
| `hybrid-array` | 0.4.14 | MIT OR Apache-2.0 |
| `hyper` | 1.10.1 | MIT |
| `hyper-rustls` | 0.27.9 | Apache-2.0 OR ISC OR MIT |
| `hyper-util` | 0.1.20 | MIT |
| `iana-time-zone` | 0.1.65 | MIT OR Apache-2.0 |
| `iana-time-zone-haiku` | 0.1.2 | MIT OR Apache-2.0 |
| `icu_collections` | 2.2.0 | Unicode-3.0 |
| `icu_locale_core` | 2.2.0 | Unicode-3.0 |
| `icu_normalizer` | 2.2.0 | Unicode-3.0 |
| `icu_normalizer_data` | 2.2.0 | Unicode-3.0 |
| `icu_properties` | 2.2.0 | Unicode-3.0 |
| `icu_properties_data` | 2.2.0 | Unicode-3.0 |
| `icu_provider` | 2.2.0 | Unicode-3.0 |
| `ident_case` | 1.0.1 | MIT/Apache-2.0 |
| `idna` | 1.1.0 | MIT OR Apache-2.0 |
| `idna_adapter` | 1.2.2 | Apache-2.0 OR MIT |
| `if-addrs` | 0.15.0 | MIT OR BSD-3-Clause |
| `indexmap` | 2.14.0 | Apache-2.0 OR MIT |
| `inout` | 0.1.4 | MIT OR Apache-2.0 |
| `ipnet` | 2.12.1 | MIT OR Apache-2.0 |
| `is_terminal_polyfill` | 1.70.2 | MIT OR Apache-2.0 |
| `itertools` | 0.14.0 | MIT OR Apache-2.0 |
| `itoa` | 1.0.18 | MIT OR Apache-2.0 |
| `jni` | 0.22.4 | MIT OR Apache-2.0 |
| `jni-macros` | 0.22.4 | MIT OR Apache-2.0 |
| `jni-sys` | 0.4.1 | MIT OR Apache-2.0 |
| `jni-sys-macros` | 0.4.1 | MIT OR Apache-2.0 |
| `js-sys` | 0.3.103 | MIT OR Apache-2.0 |
| `jsonschema` | 0.50.1 | MIT |
| `jsonschema-regex` | 0.50.1 | MIT |
| `jsonschema-value` | 0.50.1 | MIT |
| `kamadak-exif` | 0.6.1 | BSD-2-Clause |
| `lazy_static` | 1.5.0 | MIT OR Apache-2.0 |
| `leb128fmt` | 0.1.0 | MIT OR Apache-2.0 |
| `libc` | 0.2.189 | MIT OR Apache-2.0 |
| `libm` | 0.2.16 | MIT |
| `libpgs` | 0.6.0 | MIT OR Apache-2.0 |
| `libsqlite3-sys` | 0.38.1 | MIT |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `litemap` | 0.8.2 | Unicode-3.0 |
| `lock_api` | 0.4.14 | MIT OR Apache-2.0 |
| `log` | 0.4.35 | MIT OR Apache-2.0 |
| `lru-slab` | 0.1.2 | MIT OR Apache-2.0 OR Zlib |
| `lz4-sys` | 1.11.1+lz4-1.10.0 | MIT |
| `mach2` | 0.6.0 | BSD-2-Clause OR MIT OR Apache-2.0 |
| `macro_rules_attribute` | 0.2.3 | Apache-2.0 OR MIT OR Zlib |
| `macro_rules_attribute-proc_macro` | 0.2.3 | Apache-2.0 OR MIT OR Zlib |
| `maplit` | 1.0.2 | MIT/Apache-2.0 |
| `matchers` | 0.2.0 | MIT |
| `matchit` | 0.8.4 | MIT AND BSD-3-Clause |
| `mdns-sd` | 0.20.3 | Apache-2.0 OR MIT |
| `memchr` | 2.8.3 | Unlicense OR MIT |
| `memfd` | 0.6.6 | MIT OR Apache-2.0 |
| `memmap2` | 0.9.11 | MIT OR Apache-2.0 |
| `memoffset` | 0.9.1 | MIT |
| `micromap` | 0.3.0 | MIT |
| `mime` | 0.3.17 | MIT OR Apache-2.0 |
| `mime_guess` | 2.0.5 | MIT |
| `minimal-lexical` | 0.2.1 | MIT/Apache-2.0 |
| `miniz_oxide` | 0.8.9 | MIT OR Zlib OR Apache-2.0 |
| `mio` | 1.2.2 | MIT |
| `monostate` | 0.1.18 | MIT OR Apache-2.0 |
| `monostate-impl` | 0.1.18 | MIT OR Apache-2.0 |
| `mutate_once` | 0.1.2 | BSD-2-Clause |
| `no_std_io2` | 0.9.4 | Apache-2.0 OR MIT |
| `nom` | 7.1.3 | MIT |
| `nu-ansi-term` | 0.50.3 | MIT |
| `num` | 0.4.3 | MIT OR Apache-2.0 |
| `num-bigint` | 0.4.8 | MIT OR Apache-2.0 |
| `num-cmp` | 0.1.0 | MIT/Apache-2.0 |
| `num-complex` | 0.4.6 | MIT OR Apache-2.0 |
| `num-conv` | 0.2.2 | MIT OR Apache-2.0 |
| `num-integer` | 0.1.46 | MIT OR Apache-2.0 |
| `num-iter` | 0.1.46 | MIT OR Apache-2.0 |
| `num-rational` | 0.4.2 | MIT OR Apache-2.0 |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 |
| `num_cpus` | 1.17.0 | MIT OR Apache-2.0 |
| `oamd` | 0.1.3 | Apache-2.0 |
| `object` | 0.40.0 | Apache-2.0 OR MIT |
| `oid-registry` | 0.7.1 | MIT OR Apache-2.0 |
| `oid-registry` | 0.8.1 | MIT OR Apache-2.0 |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 |
| `once_cell_polyfill` | 1.70.2 | MIT OR Apache-2.0 |
| `onig` | 6.5.3 | MIT |
| `onig_sys` | 69.9.3 | MIT |
| `opaque-debug` | 0.3.1 | MIT OR Apache-2.0 |
| `openraft-macros` | 0.9.25 | MIT OR Apache-2.0 |
| `openssl` | 0.10.81 | Apache-2.0 |
| `openssl-macros` | 0.1.1 | MIT/Apache-2.0 |
| `openssl-probe` | 0.2.1 | MIT OR Apache-2.0 |
| `openssl-sys` | 0.9.117 | MIT |
| `ordered-stream` | 0.2.0 | MIT OR Apache-2.0 |
| `outref` | 0.5.2 | MIT |
| `pango` | 0.22.9 | MIT |
| `pango-sys` | 0.22.9 | MIT |
| `parking` | 2.2.1 | Apache-2.0 OR MIT |
| `parking_lot` | 0.12.5 | MIT OR Apache-2.0 |
| `parking_lot_core` | 0.9.12 | MIT OR Apache-2.0 |
| `password-hash` | 0.5.0 | MIT OR Apache-2.0 |
| `paste` | 1.0.15 | MIT OR Apache-2.0 |
| `pastey` | 0.1.1 | MIT OR Apache-2.0 |
| `pastey` | 0.2.3 | MIT OR Apache-2.0 |
| `pem` | 3.0.6 | MIT |
| `percent-encoding` | 2.3.2 | MIT OR Apache-2.0 |
| `pin-project` | 1.1.13 | Apache-2.0 OR MIT |
| `pin-project-internal` | 1.1.13 | Apache-2.0 OR MIT |
| `pin-project-lite` | 0.2.17 | Apache-2.0 OR MIT |
| `piper` | 0.2.5 | MIT OR Apache-2.0 |
| `pkg-config` | 0.3.34 | MIT OR Apache-2.0 |
| `polling` | 3.11.0 | Apache-2.0 OR MIT |
| `poly1305` | 0.8.0 | Apache-2.0 OR MIT |
| `portable-atomic` | 1.15.0 | Apache-2.0 OR MIT |
| `postcard` | 1.1.3 | MIT OR Apache-2.0 |
| `potential_utf` | 0.1.5 | Unicode-3.0 |
| `powerfmt` | 0.2.0 | MIT OR Apache-2.0 |
| `ppv-lite86` | 0.2.21 | MIT OR Apache-2.0 |
| `proc-macro-crate` | 3.5.0 | MIT OR Apache-2.0 |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 |
| `pulley-interpreter` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `pulley-macros` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `pulp` | 0.22.3 | MIT |
| `pulp-wasm-simd-flag` | 0.1.1 | MIT |
| `qrcode` | 0.14.1 | MIT OR Apache-2.0 |
| `quick-xml` | 0.41.0 | MIT |
| `quinn` | 0.11.11 | MIT OR Apache-2.0 |
| `quinn-proto` | 0.11.16 | MIT OR Apache-2.0 |
| `quinn-udp` | 0.5.15 | MIT OR Apache-2.0 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 |
| `r-efi` | 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| `r-efi` | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| `radium` | 0.7.0 | MIT |
| `rand` | 0.10.2 | MIT OR Apache-2.0 |
| `rand` | 0.8.7 | MIT OR Apache-2.0 |
| `rand` | 0.9.5 | MIT OR Apache-2.0 |
| `rand_chacha` | 0.3.1 | MIT OR Apache-2.0 |
| `rand_chacha` | 0.9.0 | MIT OR Apache-2.0 |
| `rand_core` | 0.10.1 | MIT OR Apache-2.0 |
| `rand_core` | 0.6.4 | MIT OR Apache-2.0 |
| `rand_core` | 0.9.5 | MIT OR Apache-2.0 |
| `rand_distr` | 0.5.1 | MIT OR Apache-2.0 |
| `rand_pcg` | 0.10.2 | MIT OR Apache-2.0 |
| `raw-cpuid` | 11.6.0 | MIT |
| `rayon` | 1.12.0 | MIT OR Apache-2.0 |
| `rayon-cond` | 0.4.0 | Apache-2.0/MIT |
| `rayon-core` | 1.13.0 | MIT OR Apache-2.0 |
| `rcgen` | 0.14.8 | MIT OR Apache-2.0 |
| `reborrow` | 0.5.5 | MIT |
| `redox_syscall` | 0.5.18 | MIT |
| `ref-cast` | 1.0.26 | MIT OR Apache-2.0 |
| `ref-cast-impl` | 1.0.26 | MIT OR Apache-2.0 |
| `referencing` | 0.50.1 | MIT |
| `regalloc2` | 0.15.2 | Apache-2.0 WITH LLVM-exception |
| `regex` | 1.13.1 | MIT OR Apache-2.0 |
| `regex-automata` | 0.4.16 | MIT OR Apache-2.0 |
| `regex-syntax` | 0.8.11 | MIT OR Apache-2.0 |
| `reqwest` | 0.12.28 | MIT OR Apache-2.0 |
| `reqwest` | 0.13.4 | MIT OR Apache-2.0 |
| `ring` | 0.17.14 | Apache-2.0 AND ISC |
| `rsqlite-vfs` | 0.1.1 | MIT |
| `rusqlite` | 0.40.1 | MIT |
| `rust-embed` | 8.12.0 | MIT |
| `rust-embed-impl` | 8.12.0 | MIT |
| `rust-embed-utils` | 8.12.0 | MIT |
| `rustc-demangle` | 0.1.28 | MIT/Apache-2.0 |
| `rustc-hash` | 2.1.3 | Apache-2.0 OR MIT |
| `rustc_version` | 0.4.1 | MIT OR Apache-2.0 |
| `rusticata-macros` | 4.1.0 | MIT/Apache-2.0 |
| `rustix` | 1.1.4 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `rustls` | 0.23.42 | Apache-2.0 OR ISC OR MIT |
| `rustls-native-certs` | 0.8.4 | Apache-2.0 OR ISC OR MIT |
| `rustls-pki-types` | 1.15.0 | MIT OR Apache-2.0 |
| `rustls-platform-verifier` | 0.7.0 | MIT OR Apache-2.0 |
| `rustls-platform-verifier-android` | 0.1.1 | MIT OR Apache-2.0 |
| `rustls-webpki` | 0.103.13 | ISC |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 |
| `ryu` | 1.0.23 | Apache-2.0 OR BSL-1.0 |
| `safetensors` | 0.8.0 | Apache-2.0 |
| `same-file` | 1.0.6 | Unlicense/MIT |
| `schannel` | 0.1.29 | MIT |
| `schemars` | 1.2.2 | MIT |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 |
| `security-framework` | 3.7.0 | MIT OR Apache-2.0 |
| `security-framework-sys` | 2.17.0 | MIT OR Apache-2.0 |
| `semver` | 1.0.28 | MIT OR Apache-2.0 |
| `seq-macro` | 0.3.6 | MIT OR Apache-2.0 |
| `serde` | 1.0.229 | MIT OR Apache-2.0 |
| `serde_cbor_2` | 0.13.0 | MIT OR Apache-2.0 |
| `serde_core` | 1.0.229 | MIT OR Apache-2.0 |
| `serde_derive` | 1.0.229 | MIT OR Apache-2.0 |
| `serde_json` | 1.0.151 | MIT OR Apache-2.0 |
| `serde_path_to_error` | 0.1.20 | MIT OR Apache-2.0 |
| `serde_plain` | 1.0.2 | MIT/Apache-2.0 |
| `serde_repr` | 0.1.20 | MIT OR Apache-2.0 |
| `serde_rusqlite` | 0.43.0 | MIT OR Apache-2.0 |
| `serde_spanned` | 0.6.9 | MIT OR Apache-2.0 |
| `serde_spanned` | 1.1.1 | MIT OR Apache-2.0 |
| `serde_urlencoded` | 0.7.1 | MIT/Apache-2.0 |
| `sha1` | 0.10.7 | MIT OR Apache-2.0 |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |
| `sha2` | 0.11.0 | MIT OR Apache-2.0 |
| `sharded-slab` | 0.1.7 | MIT |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 |
| `signal-hook-registry` | 1.4.8 | MIT OR Apache-2.0 |
| `simd-adler32` | 0.3.10 | MIT |
| `simd_cesu8` | 1.2.0 | Apache-2.0 OR MIT |
| `simdutf8` | 0.1.5 | MIT OR Apache-2.0 |
| `slab` | 0.4.12 | MIT |
| `smallvec` | 1.15.2 | MIT OR Apache-2.0 |
| `socket-pktinfo` | 0.4.1 | MIT |
| `socket2` | 0.6.5 | MIT OR Apache-2.0 |
| `spin` | 0.9.9 | MIT |
| `spm_precompiled` | 0.1.4 | Apache-2.0 |
| `sqlite-wasm-rs` | 0.5.5 | MIT |
| `stable_deref_trait` | 1.2.1 | MIT OR Apache-2.0 |
| `static_assertions` | 1.1.0 | MIT OR Apache-2.0 |
| `strsim` | 0.11.1 | MIT |
| `strum` | 0.28.0 | MIT |
| `strum_macros` | 0.28.0 | MIT |
| `subtle` | 2.6.1 | BSD-3-Clause |
| `syn` | 2.0.119 | MIT OR Apache-2.0 |
| `syn` | 3.0.9 | MIT OR Apache-2.0 |
| `sync_wrapper` | 1.0.2 | Apache-2.0 |
| `synstructure` | 0.13.2 | MIT |
| `sysctl` | 0.6.0 | MIT |
| `system-deps` | 9.0.0 | MIT OR Apache-2.0 |
| `tap` | 1.0.1 | MIT |
| `tar` | 0.4.46 | MIT OR Apache-2.0 |
| `target-lexicon` | 0.12.16 | Apache-2.0 WITH LLVM-exception |
| `target-lexicon` | 0.13.5 | Apache-2.0 WITH LLVM-exception |
| `task-local` | 0.1.1 | MIT OR Apache-2.0 |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 |
| `termcolor` | 1.4.1 | Unlicense OR MIT |
| `thiserror` | 1.0.69 | MIT OR Apache-2.0 |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 |
| `thiserror-impl` | 1.0.69 | MIT OR Apache-2.0 |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 |
| `thread-priority` | 3.1.1 | MIT |
| `thread_local` | 1.1.10 | MIT OR Apache-2.0 |
| `time` | 0.3.51 | MIT OR Apache-2.0 |
| `time-core` | 0.1.9 | MIT OR Apache-2.0 |
| `time-macros` | 0.2.30 | MIT OR Apache-2.0 |
| `tinystr` | 0.8.3 | Unicode-3.0 |
| `tinyvec` | 1.12.0 | Zlib OR Apache-2.0 OR MIT |
| `tinyvec_macros` | 0.1.1 | MIT OR Apache-2.0 OR Zlib |
| `tokenizers` | 0.22.2 | Apache-2.0 |
| `tokio` | 1.53.1 | MIT |
| `tokio-macros` | 2.7.1 | MIT |
| `tokio-rustls` | 0.26.4 | MIT OR Apache-2.0 |
| `tokio-util` | 0.7.18 | MIT |
| `toml` | 0.8.23 | MIT OR Apache-2.0 |
| `toml` | 1.1.4+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_datetime` | 0.6.11 | MIT OR Apache-2.0 |
| `toml_datetime` | 1.1.1+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_edit` | 0.22.27 | MIT OR Apache-2.0 |
| `toml_edit` | 0.25.13+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_parser` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_write` | 0.1.2 | MIT OR Apache-2.0 |
| `toml_writer` | 1.1.2+spec-1.1.0 | MIT OR Apache-2.0 |
| `tower` | 0.5.3 | MIT |
| `tower-http` | 0.6.11 | MIT |
| `tower-layer` | 0.3.3 | MIT |
| `tower-service` | 0.3.3 | MIT |
| `tracing` | 0.1.44 | MIT |
| `tracing-attributes` | 0.1.31 | MIT |
| `tracing-core` | 0.1.36 | MIT |
| `tracing-futures` | 0.2.5 | MIT |
| `tracing-log` | 0.2.0 | MIT |
| `tracing-serde` | 0.2.0 | MIT |
| `tracing-subscriber` | 0.3.23 | MIT |
| `truehd` | 0.8.1 | Apache-2.0 |
| `try-lock` | 0.2.5 | MIT |
| `typed-path` | 0.12.3 | MIT OR Apache-2.0 |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 |
| `uds_windows` | 1.2.1 | MIT |
| `unicase` | 2.9.0 | MIT OR Apache-2.0 |
| `unicode-general-category` | 1.1.0 | Apache-2.0 |
| `unicode-ident` | 1.0.24 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `unicode-normalization-alignments` | 0.1.12 | MIT/Apache-2.0 |
| `unicode-segmentation` | 1.13.3 | MIT OR Apache-2.0 |
| `unicode-width` | 0.2.2 | MIT OR Apache-2.0 |
| `unicode-xid` | 0.2.6 | MIT OR Apache-2.0 |
| `unicode_categories` | 0.1.1 | MIT OR Apache-2.0 |
| `universal-hash` | 0.5.1 | MIT OR Apache-2.0 |
| `untrusted` | 0.9.0 | ISC |
| `unty` | 0.0.4 | MIT OR Apache-2.0 |
| `url` | 2.5.8 | MIT OR Apache-2.0 |
| `utf-8` | 0.7.6 | MIT OR Apache-2.0 |
| `utf8-width` | 0.1.9 | MIT |
| `utf8_iter` | 1.0.4 | Apache-2.0 OR MIT |
| `utf8parse` | 0.2.2 | Apache-2.0 OR MIT |
| `uuid` | 1.24.0 | Apache-2.0 OR MIT |
| `uuid-simd` | 0.8.0 | MIT |
| `validit` | 0.2.6 | MIT OR Apache-2.0 |
| `valuable` | 0.1.1 | MIT |
| `vcpkg` | 0.2.15 | MIT/Apache-2.0 |
| `version-compare` | 0.2.1 | MIT |
| `version_check` | 0.9.5 | MIT/Apache-2.0 |
| `virtue` | 0.0.18 | MIT |
| `vsimd` | 0.8.0 | MIT |
| `walkdir` | 2.5.0 | Unlicense/MIT |
| `want` | 0.3.1 | MIT |
| `wasi` | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wasip2` | 1.0.4+wasi-0.2.12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wasm-bindgen` | 0.2.126 | MIT OR Apache-2.0 |
| `wasm-bindgen-futures` | 0.4.76 | MIT OR Apache-2.0 |
| `wasm-bindgen-macro` | 0.2.126 | MIT OR Apache-2.0 |
| `wasm-bindgen-macro-support` | 0.2.126 | MIT OR Apache-2.0 |
| `wasm-bindgen-shared` | 0.2.126 | MIT OR Apache-2.0 |
| `wasm-encoder` | 0.261.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wasm-streams` | 0.4.2 | MIT OR Apache-2.0 |
| `wasmparser` | 0.261.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wasmprinter` | 0.261.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wasmtime` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-environ` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-component-util` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-core` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-cranelift` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-fiber` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-jit-debug` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-jit-icache-coherence` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-unwinder` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wasmtime-internal-versioned-export-macros` | 50.0.0 | Apache-2.0 WITH LLVM-exception |
| `wast` | 261.0.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wat` | 1.261.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `web-sys` | 0.3.103 | MIT OR Apache-2.0 |
| `web-time` | 1.1.0 | MIT OR Apache-2.0 |
| `webauthn-attestation-ca` | 0.5.5 | MPL-2.0 |
| `webauthn-rs` | 0.5.5 | MPL-2.0 |
| `webauthn-rs-core` | 0.5.5 | MPL-2.0 |
| `webauthn-rs-proto` | 0.5.5 | MPL-2.0 |
| `webpki-root-certs` | 1.0.9 | CDLA-Permissive-2.0 |
| `webpki-roots` | 1.0.9 | CDLA-Permissive-2.0 |
| `widestring` | 1.2.1 | MIT OR Apache-2.0 |
| `winapi-util` | 0.1.11 | Unlicense OR MIT |
| `windows` | 0.62.2 | MIT OR Apache-2.0 |
| `windows-collections` | 0.3.2 | MIT OR Apache-2.0 |
| `windows-core` | 0.62.2 | MIT OR Apache-2.0 |
| `windows-future` | 0.3.2 | MIT OR Apache-2.0 |
| `windows-implement` | 0.60.2 | MIT OR Apache-2.0 |
| `windows-interface` | 0.59.3 | MIT OR Apache-2.0 |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 |
| `windows-numerics` | 0.3.1 | MIT OR Apache-2.0 |
| `windows-result` | 0.4.1 | MIT OR Apache-2.0 |
| `windows-service` | 0.8.1 | MIT OR Apache-2.0 |
| `windows-strings` | 0.5.1 | MIT OR Apache-2.0 |
| `windows-sys` | 0.52.0 | MIT OR Apache-2.0 |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 |
| `windows-targets` | 0.52.6 | MIT OR Apache-2.0 |
| `windows-threading` | 0.2.1 | MIT OR Apache-2.0 |
| `windows_aarch64_gnullvm` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_aarch64_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_i686_gnu` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_i686_gnullvm` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_i686_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_x86_64_gnu` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_x86_64_gnullvm` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_x86_64_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `winnow` | 0.7.15 | MIT |
| `winnow` | 1.0.4 | MIT |
| `wit-bindgen` | 0.57.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `writeable` | 0.6.3 | Unicode-3.0 |
| `wyz` | 0.5.1 | MIT |
| `x509-parser` | 0.16.0 | MIT OR Apache-2.0 |
| `x509-parser` | 0.18.1 | MIT OR Apache-2.0 |
| `xattr` | 1.6.1 | MIT OR Apache-2.0 |
| `yasna` | 0.6.0 | MIT OR Apache-2.0 |
| `yoke` | 0.8.3 | Unicode-3.0 |
| `yoke-derive` | 0.8.2 | Unicode-3.0 |
| `zbus` | 5.19.0 | MIT |
| `zbus_macros` | 5.19.0 | MIT |
| `zbus_names` | 4.3.5 | MIT |
| `zcheapstr` | 1.1.0 | MIT |
| `zerocopy` | 0.8.56 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerocopy-derive` | 0.8.56 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerofrom` | 0.1.8 | Unicode-3.0 |
| `zerofrom-derive` | 0.1.7 | Unicode-3.0 |
| `zeroize` | 1.9.0 | Apache-2.0 OR MIT |
| `zerotrie` | 0.2.4 | Unicode-3.0 |
| `zerovec` | 0.11.6 | Unicode-3.0 |
| `zerovec-derive` | 0.11.3 | Unicode-3.0 |
| `zip` | 8.6.0 | MIT |
| `zmij` | 1.0.23 | MIT |
| `zvariant` | 5.15.1 | MIT |
| `zvariant_derive` | 5.15.1 | MIT |
| `zvariant_utils` | 4.2.0 | MIT |

</details>

---

## 5. Android client

Every **runtime** dependency is Apache-2.0 — AndroidX and Compose, Media3
and ExoPlayer, OkHttp, Retrofit, Coil, and the kotlinx libraries — with one
exception:

| Dependency | Scope | License | Consequence |
|---|---|---|---|
| `com.google.android.gms:play-services-code-scanner` | runtime | Google APIs ToS / Android SDK License | Proprietary, not open source |
| `junit:junit` 4.13.2 | `testImplementation` | EPL-1.0 | Copyleft, but never in a shipped artifact |
| Gradle wrapper (`gradlew`, `gradlew.bat`, `gradle-wrapper.jar`) | build | Apache-2.0 · Gradle Inc. | Checked into the repo, so redistributed with every clone |

**How to read it:** the Play Services scanner is redistributable inside a
compiled app, so it does not affect plurx's license or the APKs you ship. It
does mean the Android client is not open source end to end, and that it needs
Google Play Services on the device — a Play-Services-free variant has to drop
or replace the QR scanner.

JUnit is the one copyleft license anywhere in plurx's graph. EPL-1.0 is
file-level copyleft and applies to distribution of the covered work; JUnit is
`testImplementation` only, so it is absent from every APK and every server
artifact. It is listed because "no copyleft anywhere" would be false, and a
notices file that overstates its own cleanliness is not worth reading.

The Gradle wrapper is third-party code committed into this repo rather than a
resolved dependency, which is exactly the kind of thing a blanket
repo-wide copyright claim swallows by accident. It remains Apache-2.0,
copyright Gradle Inc. and the original authors, and plurx claims no copyright
in it.

## 6. Apple client

No third-party runtime dependencies — the iOS and tvOS clients are SwiftUI
and AVFoundation only, and the EPUB reader they embed
(`reader.js`, `offline-reader.js`) is first-party.
[XcodeGen](https://github.com/yonaskolb/XcodeGen) (MIT) generates the project
at build time and ships in nothing.

The Linux DV bundle additionally ships separate native helper executables,
not native libraries linked into `plurxd`. Those helpers statically link the
pinned FFmpeg decode/mux libraries (LGPL-2.1-or-later configuration, without
GPL or nonfree components) and libdovi (MIT), and load a private libplacebo
(LGPL-2.1-or-later) build. The Vulkan loader, glslang/SPIRV and xxhash retain
their upstream licenses. The bundle's `licenses/` directory carries their
license texts and the fetched Rust dependency notices; `sources/` carries
public dependency archives, the C header, locked Cargo resolution, helper
source, static FFmpeg libraries and the rebuild scripts. See
[the helper build boundary](docs/streaming/DV_PROCESSING_TOOLS.md).

---

## 7. Checked into this repo, never shipped

Not a dependency of anything plurx builds or serves — a source file living in
the tree, so it is redistributed with every clone the way the Gradle wrapper in
§5 is, and it needs its attribution for that reason alone.

| Component | Version | Where | License | Copyright |
|---|---|---|---|---|
| [acorn](https://github.com/acornjs/acorn) | 8.18.0 | `tests/vendor/acorn.js` | MIT — [full text](licenses/acorn-MIT.txt) | Copyright (c) 2012-2022 by various contributors |
| [Google FLEURS](https://huggingface.co/datasets/google/fleurs) | `70bb2e84b976b7e960aa89f1c648e09c59f894dd` | `tests/fixtures/subtitle-recognition/fleurs-de.wav` and publisher reference text | CC BY 4.0 — [full text](licenses/CC-BY-4.0.txt) | Conneau, Ma, Khanuja, Zhang, Axelrod, Dalmia, Riesa, Rivera and Bapna (2022), Google |
| [Google FLEURS · translation inputs and self-test](https://huggingface.co/datasets/google/fleurs) | `70bb2e84b976b7e960aa89f1c648e09c59f894dd` | `tests/fixtures/subtitle-translation/audio/`, compiled German runtime self-test, and publisher source/English reference text | CC BY 4.0 — [full text](licenses/CC-BY-4.0.txt) | Conneau, Ma, Khanuja, Zhang, Axelrod, Dalmia, Riesa, Rivera and Bapna (2022), Google |
| [Tears of Steel](https://mango.blender.org/) | 2012 official short film | `tests/fixtures/subtitle-recognition/TOS-en.srt` and derived `base-film.raw.vtt` | CC BY 3.0 — [full text](licenses/CC-BY-3.0.txt) | (CC) Blender Foundation \| mango.blender.org |

The speech fixture directory carries adjacent `LICENSE.txt` attribution,
license/source URLs, exact source/reference hashes and change descriptions.
The single FLEURS WAV and publisher reference text are extracted without
changes; only provenance metadata was added. The Blender SRT preserves its
original bytes; the raw VTT is a machine transcription, not a reviewed
reference. These test assets are not bundled with the daemon; compiled test
executables can embed the small raw-VTT timing regression input. The Kafka
book excerpt is public domain in the USA; its joined-line extraction is
identified separately in that notice. No external movie or audiobook file
is redistributed with the repository.

The translation P0 FLEURS samples and publisher source/English reference text
are extracted without alteration. Their per-sentence reference records retain
the pinned archive/member, exact sentence ID, source/reference hashes and
CC BY 4.0 attribution. A controlled sequence concatenates decoded German
samples only for the stated window experiment; it is not natural dialogue.
German sentence1586 is also embedded in the daemon for its production
foreign-speech-to-English self-test. The macOS package and container image
carry the attribution and full CC BY 4.0 license; runtime decoding/resampling occurs
only in an owned private attempt. No local bilingual listening or general
translation-quality verdict is claimed.

`tests/web/asset-order.test.js` needs a real JavaScript parser: it refuses a
web-asset order in which a file runs something at load that names a binding
declared in a later file, and answering that over 1.3 MB of source with regular
expressions would be a guess. This repo has no `package.json` and no
`node_modules`, and adding either to run one test is a worse trade than 245 KB
of vendored source. It is not in `WEB_ASSETS`, never reaches a browser, and
never reaches the binary.

One dev-only npm tool is pinned but **not** checked in: TypeScript
([Apache-2.0](https://github.com/microsoft/TypeScript/blob/main/LICENSE.txt),
Copyright (c) Microsoft Corporation), whose checker `scripts/web-types` runs
over the web shell. `tools/web-types/package.json` and its `package-lock.json`
pin one exact version with no dependencies; `npm ci` installs it into
`tools/web-types/node_modules/`, which is git-ignored. Vendoring it would add
about 24 MB of JavaScript to every clone — the trade the acorn paragraph above
refuses — and a scoped directory keeps the repository root from becoming an npm
project. Like acorn, it never reaches a browser, the binary, or a native client.

---

## 8. Offline subtitle recognizer and models

Linux Docker images and native macOS packages carry whisper.cpp 1.9.2 at
commit `306c88f4d1286aec1bf96e544632897886af5501`, including its vendored
ggml CPU implementation and, in the macOS package, its Metal implementation
with the shader library embedded. The recognizer runs as a separate program. Its
[MIT license](licenses/whisper.cpp.LICENSE.txt), Copyright (c) 2023–2026 The
ggml authors, travels inside the `subtitle-engine/` package. The recipe pins
the source archive SHA-256, each platform's exact build options and executable digest
in the package manifest; `scripts/build-subtitle-engine` verifies them.

OpenAI Whisper model weights converted to GGML are separately downloaded
only after an explicit installation request. The reviewed catalog pins
immutable revision `5359861c739e955e79d9a303bcbc70fb988958b1` of
[ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp/tree/5359861c739e955e79d9a303bcbc70fb988958b1),
exact byte counts and SHA-256 hashes for base.en, base and diagnostic tiny.en.
The model card declares MIT; the [OpenAI model license](licenses/whisper-models.LICENSE.txt),
Copyright (c) 2022 OpenAI, travels with the engine distribution.

The small `self-test.wav` speech fixture comes from the pinned whisper.cpp
source and is redistributed under its MIT repository license. It is an
excerpt of President John F. Kennedy's January 20, 1961 inaugural address,
a United States government presidential speech. The Apple and Android apps bundle the same
file as the clip Settings → Developer times on-device captions with. The adjacent provenance
record pins its source URL, SHA-256, byte count and historical source. It
tests recognizer operation and timed output, not movie recognition quality.
`tests/operations/test_subtitle_engine_package.py` holds the catalog, fixture
and package identity contracts together.

---

## 9. Embedded representative media

The daemon embeds three ten-second adaptations of *Sol Levante* (2020), by
Netflix and Production I.G, from the [official Netflix Open Content collection](https://opencontent.netflix.com/).
The content is available under [Creative Commons Attribution 4.0 International](https://creativecommons.org/licenses/by/4.0/);
the complete terms are in [licenses/CC-BY-4.0.txt](licenses/CC-BY-4.0.txt).
No endorsement is implied.

The adaptations select source frames 1440–1679, remove audio, re-encode HEVC,
and derive BT.709 SDR/H.264 versions using zscale/Hable tone mapping and
resizing. They are throughput fixtures, not unmodified HDR masters. Exact
source, attribution, changes, frame metadata and SHA-256 hashes are recorded in
the [fixture manifest](crates/plurxd-media-core/src/transcoder_optimization/fixtures/manifest.json)
and the [preparation recipe](crates/plurxd-http/src/transcoder_optimization/fixtures/README.md).

---

## 10. Tailscale — Cinema's own sharing node

Cinema's Linux Docker images, its `.deb` and `.rpm` server packages and its
macOS archive (which the macOS installer contains) carry the `tailscale` and `tailscaled` 1.104.7 programs. The
images copy them unmodified from Tailscale's multi-arch image pinned by digest
in the `Dockerfile`; the Linux packages carry Tailscale's own static build
unmodified; the macOS archive carries a build of the release source, signed with
Cinema's certificate. That build changes one file of gVisor, the network stack
Tailscale uses ([patch](deploy/packaging/tailscale-gvisor-wifi.patch); gVisor is
under the [Apache License 2.0](licenses/gvisor-Apache-2.0.txt), Copyright The
gVisor Authors). `deploy/packaging/tailscale.json` pins the
package inputs. They run as a separate program only while sharing is on
([design](docs/features/SHARING-OWN-NODE.md)). Their
[BSD 3-Clause license](licenses/tailscale-BSD-3-Clause.txt), Copyright (c)
2020 Tailscale Inc & AUTHORS, travels with each of them. The Go modules those
binaries are built from are listed with their licenses in Tailscale's own
`licenses/tailscale.md` for that release.

---

## Keeping this file honest

[THIRD-PARTY-ADAPTED.toml](THIRD-PARTY-ADAPTED.toml) names every third-party file
known to have been changed by plurx: its upstream, version, license and what
differs. A test fails when a patch, a tree under `vendor/` or a file whose opening
lines name an upstream is missing from it. A copied file without such a note is
not detected, so add the note when you copy one.

This document is a claim about what is in the dependency graph, so it goes
stale the moment the graph moves. `deny.toml` is the mechanical half:
`cargo deny check licenses` fails the build on any license not on the
allow-list, so a new copyleft dependency cannot land quietly. Run it with
`make license-check`.

`cargo deny` cannot see the parts that are not crates — the web UI bundle,
the fonts, the client dependencies, the Dockerfile's ffmpeg, the source checked
into the tree. Update §1, §2, §5, §6, §7, §8 and §9 by hand when those move, in the
same commit that moves them.
