# The hiqlite fork and what it drags in — decide the ownership, then cut the graph

**Status:** implementation in progress (M1-M3 merged, M4 merged as far as candle allows; M0 measured and M5 (d) in [#558](http://forge.lan:3000/noirr/plurx/pulls/558), M5 (b)-(c) declined on M0's numbers); M6 two accepted mechanisms, eighteen generic rows pending as of 2026-12-31 · **Executes:** §4.3 / F-sc-11 / F-hist-12 /
F-build-ops-codehealth-5, -6, -7 from
[ARCHITECTURE-REVIEW-2026-09-20.md](../reviews/ARCHITECTURE-REVIEW-2026-09-20.md)
· **Written:** 2026-09-20 against `main` @ `0f02b7ea`

**Board:** row on the [work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) — claim there before starting; record model and session id there and in the Execution log below.

Read §2 before anything else: it contains the three manifests that decide
this, the executed `cargo tree` output, and the three independent feature
edges the review treats as one. §3 separates a *decision* (who owns the
fork) from four *cuts* (feature edges, a deleted vendor, a ban, a
build-time feature), and the cuts are the only part with a measurable
acceptance number. Execute §5 in order. If a step seems to require renaming
the vendored crate, banning `aws-lc-sys` outright, changing what the daemon
does at runtime, or turning a shipped configuration into one that nothing
compiles, stop and flag it — each is refused in §4, with its reason.

**Correction to the review:** five, and the fourth changes the plan.

1. **Removing the cryptr `s3` edge does not remove the second `reqwest`.**
   §4.3 lists `reqwest 0.12 + 0.13` among what that edge pulls.
   [vendor/hiqlite/Cargo.toml:286-294](../../vendor/hiqlite/Cargo.toml)
   depends on `reqwest = "0.13"` directly, so `reqwest 0.12 + 0.13` survives
   the fix. What the edge does pull, and what goes away with it:
   `s3-simple`, `quinn`/`quinn-proto`/`quinn-udp`, `aws-lc-sys 0.39.1`, and
   cryptr's own `reqwest` edge. Three of four.
2. **There are three independent edges to `aws-lc-rs`, not one.** §2.4
   traces them with `cargo tree -e features`. Two survive the cryptr fix and
   both live in the fork's own manifest:
   [`axum-server` features `["tls-rustls", "tls-rustls-no-provider"]`](../../vendor/hiqlite/Cargo.toml)
   (line 148-153, where `tls-rustls` enables `rustls/aws-lc-rs`), and
   [`rustls` features including `prefer-post-quantum`](../../vendor/hiqlite/Cargo.toml)
   (line 323-332), which rustls 0.23.42 defines as
   `prefer-post-quantum = ["aws_lc_rs"]`. `cargo tree -i aws-lc-sys` →
   empty requires all three.
3. **The workspace already does what the review asks the workspace to do.**
   §4.3 proposes adding `rustls = { default-features = false, features =
   ["ring","std","tls12"] }` to the workspace.
   [plurx-core/Cargo.toml:40-47](../../crates/plurx-core/Cargo.toml) already
   declares exactly that (`features = ["ring", "std"]`), and
   [migration.rs:1115-1116](../../crates/plurx-core/src/cluster/migration.rs)
   installs `rustls::crypto::ring::default_provider()` process-wide. Cargo
   features are additive, so a workspace declaration cannot subtract the
   fork's. The change belongs in the fork's manifest or nowhere.
4. **Renaming the vendored crate is not merely optional — it is expensive,
   for a reason the review does not name.** The patch stack is applied
   through `[patch.crates-io]`
   ([Cargo.toml:144-152](../../Cargo.toml)), which substitutes a package *by
   its registry name*. `vendor/hiqlite` depends on `hiqlite-wal` by name
   ([vendor/hiqlite/Cargo.toml:237-239](../../vendor/hiqlite/Cargo.toml)) and
   `cryptr` reaches `s3-simple` and `rust_decimal` by name as well — all
   three are substituted the same way. Rename the package to `plurx-raft`
   and the substitution stops applying to every transitive edge, so the
   vendored copies would have to be re-plumbed by hand. §3.1 therefore
   recommends **not** renaming, and says what to do instead to get the
   ownership the finding actually asks for.
5. **`cluster-wal-check` already runs on PRs.** F-build-ops-codehealth-5
   asks to "run `cluster-wal-check` + `cluster-store-check` on a schedule".
   [ci.yml:818-835](../../.forgejo/workflows/ci.yml) runs
   `make cluster-wal-check` whenever the scope selector says
   `cluster_auth == 'true'`, and `vendor/hiqlite/**` is in `cluster.auth`'s
   path list ([points.toml:490-493](../../validation/points.toml)). The
   missing piece is upstream tracking, not a lane.

## 1. Objective

Board id **K-08**. Record, once and in the architecture document, that
hiqlite is a maintained private fork with an owner and a per-patch exit
condition; then remove the dependencies nothing calls, with
`cargo tree -d` before and after as the acceptance number and `cargo check`
wall time as the second. No runtime behaviour changes anywhere in this
plan — if a cut would change what the daemon does, it is out of scope by
construction.

## 2. Contract today

Re-verify every line, number and command output below at build time.

### 2.1 The fork, in three manifests

```toml
# Cargo.toml:38-39 (workspace.dependencies)
hiqlite = { version = "=0.14.0", default-features = false, features = ["auto-heal", "macros", "sqlite"] }
hiqlite-wal = { version = "=0.14.0" }

# Cargo.toml:144-152
# Patch Hiqlite's sparse-membership and WAL-recovery compatibility plus unused
# optional dependency edges without advisory ignores. Path packages are
# skipped by cargo-audit, so rust-audit.yml also scans a synthesized
# registry-provenance lockfile built by scripts/vendor-audit-lock.
[patch.crates-io]
hiqlite = { path = "vendor/hiqlite" }
hiqlite-wal = { path = "vendor/hiqlite-wal" }
s3-simple = { path = "vendor/s3-simple" }
rust_decimal = { path = "vendor/rust_decimal" }
```

The four vendored packages are `exclude`d from the workspace
([Cargo.toml:10-15](../../Cargo.toml)) and each carries its own lockfile.

```toml
# vendor/hiqlite/Cargo.toml:45-52 and :97
[features]
__profiling = ["dep:console-subscriber"]
auto-heal = ["hiqlite-wal/auto-heal"]
backup = ["dep:cron", "s3", "sqlite"]
…
s3 = ["backup"]

# :190-192
[dependencies.cryptr]
version = "0.10"
features = ["s3"]

# :148-153
[dependencies.axum-server]
version = "0.8"
features = ["tls-rustls", "tls-rustls-no-provider"]

# :286-294
[dependencies.reqwest]
version = "0.13"
features = ["charset", "http2", "json", "rustls-no-provider"]
default-features = false

# :323-332
[dependencies.rustls]
version = "0.23.37"
features = ["logging", "prefer-post-quantum", "std", "tls12", "ring"]
default-features = false
```

plurx builds the fork without `backup` and without `s3`
(`features = ["auto-heal", "macros", "sqlite"]`), and the `cryptr` edge at
line 190-192 is unconditional, so `cryptr/s3` is on in every build.

From the registry copy of cryptr 0.10.0, which is what makes the fix a
one-liner rather than a fork of cryptr:

```toml
# ~/.cargo/registry/…/cryptr-0.10.0/Cargo.toml
default = []
s3 = ["streaming", "dep:reqwest", "dep:s3-simple", "dep:tokio-util", "dep:quinn-proto"]
streaming = ["dep:reqwest"]
```

cryptr's defaults are already empty. `default-features = false` on the
cryptr edge therefore removes nothing; only deleting `features = ["s3"]`
does. This is what §4.3 means and it is worth restating at the site, because
the obvious fix is the wrong one.

Note the feature cycle: `backup = [… "s3" …]` and `s3 = ["backup"]`. Cargo
unions them, so the two are inseparable — enabling either enables both. Any
change to `s3` must keep that true or it changes what `backup` means for a
downstream user of the fork.

### 2.2 The patch ledgers

[vendor/hiqlite/PLURX-PATCH.md](../../vendor/hiqlite/PLURX-PATCH.md) — 15
patches: duplicate-id rejection in `NodeConfig`, split-brain probe TLS
policy, concurrent TLS key publication, the OpenRaft 0.9 election trigger,
`local_db_raft_metrics`, `db_quorum_watermark`, snapshot duration
histograms, snapshot RPC `RemoteError` preservation, WebSocket frame
flushing with a 30 s write budget, connection supervisors owning both socket
tasks, retained reset notification, and more. Its exit condition:

> Remove this vendor when an upstream Hiqlite release contains all fifteen
> patches and Plurx has upgraded to it.

[vendor/hiqlite-wal/PLURX-PATCH.md](../../vendor/hiqlite-wal/PLURX-PATCH.md)
— 3 restart-recovery patches: `last_purged_log_id` reconstruction, atomic
`meta.hql` replacement, WAL incarnation guard. Same exit condition shape.

Before M1, `vendor/s3-simple/PLURX-PATCH.md` carried one dependency-only
patch and stated this plan's premise in its own words:

> Hiqlite 0.14 enables cryptr's S3 feature even when plurx builds hiqlite
> with only `macros` and `sqlite`. That makes this otherwise unused package
> part of the production resolution. … Remove the vendor when upstream
> hiqlite stops enabling the unused S3 path or a compatible s3-simple
> release accepts quick-xml 0.41 or newer.

All three ledgers name a per-patch removal condition in prose. None links an
upstream issue or PR, and none names an owner.

### 2.3 The duplicate graph, executed

```bash
cargo tree -d --workspace --offline
```

On `0f02b7ea`: **42 duplicate package versions across 19 crate names**, and
440 unique crate versions in the whole workspace graph. The 19:

```
aws-lc-sys 0.39.1 / 0.43.0        rand 0.8.7 / 0.9.5 / 0.10.2
base64 0.13.1 / 0.21.7 / 0.22.1   rand_chacha 0.3.1 / 0.9.0
block-buffer 0.10.4 / 0.12.1      rand_core 0.6.4 / 0.9.5 / 0.10.1
chacha20 0.9.1 / 0.10.2           reqwest 0.12.28 / 0.13.4
cpufeatures 0.2.17 / 0.3.0        sha2 0.10.9 / 0.11.0
crypto-common 0.1.7 / 0.2.2       syn 2.0.119 / 3.0.3
digest 0.10.7 / 0.11.3            thiserror 1.0.69 / 2.0.19
fancy-regex 0.18.0 / 0.19.0       thiserror-impl 1.0.69 / 2.0.19
getrandom 0.2.17 / 0.3.4 / 0.4.3  untrusted 0.7.1 / 0.9.0
hashbrown 0.16.1 / 0.17.1
```

Most of these are ordinary ecosystem lag (a `rand` or `thiserror` major
straddle) and are not this plan's business. Two are:
`aws-lc-sys 0.39.1 / 0.43.0` — two CMake/C builds of the same library — and
`reqwest 0.12 / 0.13`.

`aws-lc-sys 0.39.1` has exactly one parent chain:

```
aws-lc-sys v0.39.1
└── s3-simple v0.8.0 (vendor/s3-simple)
    └── cryptr v0.10.0
        └── hiqlite v0.14.0 (vendor/hiqlite)
```

`quinn v0.11.11`, `quinn-proto v0.11.16` and `quinn-udp v0.5.15` reach the
graph only through `s3-simple`.

### 2.4 The three edges to `aws-lc-rs`

```bash
cargo tree -e features -i aws-lc-rs --offline
```

reports `rustls feature "aws-lc-rs"` with three distinct parents:

```
rustls feature "aws-lc-rs"
├── axum-server feature "tls-rustls"            <- vendor/hiqlite/Cargo.toml:151
├── rustls feature "prefer-post-quantum"        <- vendor/hiqlite/Cargo.toml:327
│     (rustls 0.23.42: prefer-post-quantum = ["aws_lc_rs"])
└── reqwest feature "__rustls-aws-lc-rs"
      <- reqwest feature "rustls" <- cryptr (default and s3)
```

Only the third goes away with the cryptr fix. This is correction 2, and it
is why §3.6 is a separate milestone with its own decision rather than a line
in §3.3.

What the process actually uses at runtime is `ring`:

```rust
// crates/plurx-core/src/cluster/migration.rs:1115-1116
fn install_default_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
```

so `aws-lc-rs` is compiled and, as a provider, never selected —
`prefer-post-quantum` reorders the *aws-lc-rs* provider's key-exchange
groups, and that provider is not the installed default. That has to be
re-verified rather than assumed (M3), because it is the whole argument that
dropping the feature is behaviour-neutral.

### 2.5 `deny.toml` as it stands

```toml
# deny.toml:1-3 and :40-42
# License policy for plurx. Enforced by `make license-check`
# (`cargo deny check licenses`) so THIRD-PARTY-NOTICES.md cannot drift
# quietly …
[bans]
multiple-versions = "allow"   # not a license concern; the gate owns dependency hygiene

[advisories]
# Security advisories are the RustSec job, run separately. This file is
# licenses only, so an advisory must not make `check licenses` fail.
```

The file declares itself licenses-only, twice. Adding a `[bans] deny = […]`
list without saying so contradicts its own header — §3.5 changes the header
and adds a separate make target rather than smuggling a second policy in.

### 2.6 Semantic search, and which lane compiles it

```toml
# crates/plurxd/Cargo.toml:24-29
[dependencies]
# CPU-only inference, loaded only when semantic search is enabled.
candle-core = { version = "=0.11.0", default-features = false }
candle-nn = { version = "=0.11.0", default-features = false }
candle-transformers = { version = "=0.11.0", default-features = false }
tokenizers = { version = "0.22", default-features = false, features = ["onig"] }
```

One consumer:
[crates/plurxd-app/src/library_search/semantic.rs](../../crates/plurxd-app/src/library_search/semantic.rs),
423 lines. Subtree: 13 `gemm*` crates, `pulp`, `rayon`/`rayon-core`, `half`,
`safetensors`, `onig` + `onig_sys` (a C build in `cargo check` too),
`esaxx-rs`, `spm_precompiled`, `fancy-regex 0.18`. Nothing in the workspace
uses `rayon` directly — `rg -n 'rayon' crates/` returns no source match — so
the pool it spawns is entered only through candle/gemm.

`fancy-regex` is already in the graph twice (0.18 via
`candle-transformers`, 0.19 via `jsonschema` in `plurx-cluster-check`), so
the `tokenizers` backend swap removes the C build without adding a crate
name.

The lanes that would and would not compile a non-default feature:

| Lane | Command | Compiles `plurxd` default features? |
|---|---|---|
| main fast lane, Rust gate ([main-fast-lane.yml:127-130](../../.forgejo/workflows/main-fast-lane.yml)) | `make effort-rust-check` → `cargo check --workspace --locked --all-targets`, then `make hiqlite-vendor-clippy` | yes |
| `make unit` ([Makefile:44-46](../../Makefile)) | `cargo test --workspace --exclude plurx-cluster-check --no-fail-fast` | yes |
| Docker ([Dockerfile:21](../../Dockerfile)) | `cargo build --locked --release -p plurxd` | yes |
| vendor clippy ([Makefile:156-159](../../Makefile)) | `cargo clippy --manifest-path vendor/hiqlite/Cargo.toml --lib --no-default-features --features auto-heal,cache,macros,sqlite` | n/a — and note it enables `cache`, which production does not |

Today every lane compiles the same `plurxd` configuration. That property is
what correction 17 tells us not to lose.

### 2.7 What ARCHITECTURE.md still says

```
docs/ARCHITECTURE.md:441 (§6 table row)
| Cluster | hiqlite 0.14 (spike) → else openraft 0.9 + redb + rusqlite | §2.1 |

docs/ARCHITECTURE.md:545 (§9 risk row)
| hiqlite is a small project (bus factor) | `Store` trait isolation;
  openraft fallback is the same shape; both MIT/Apache |
```

Neither is true. The "spike" is a fork carrying 18 patches across two
packages, and "openraft fallback is the same shape" describes a substitution
that 18 patches' worth of behaviour now depends on.

## 3. Change

### 3.1 The decision, stated once

**Own the tested patch stack and upstream the generic fixes. Do not rename.**
The two are not alternatives; the review says so and correction 4 gives the
reason the rename half is actively costly.

- **Own** means: a named owner, a ledger with an exit condition and an
  upstream link per patch (§3.2), the vendor lane already running on PRs
  (correction 5), and the risk row in ARCHITECTURE §9 rewritten to describe a
  maintained fork rather than a fallback that no longer exists.
- **Upstream** means: open issues/PRs for the patches that are generic bugs
  rather than plurx policy. From the ledger, the candidates are the
  durability and transport repairs — snapshot `RemoteError` preservation,
  WebSocket frame flush before wait, connection-supervisor socket ownership,
  the retained reset notification, `NodeConfig` duplicate-id rejection, and
  all three `hiqlite-wal` repairs (purge-boundary reconstruction, atomic
  `meta.hql` replacement, mmap incarnation guard). The plurx-policy patches
  — the election trigger exposed because 0.9 has no leader transfer, the
  metrics wrappers, the validation helpers — are not upstream candidates and
  the ledger should say so rather than carrying a removal condition that will
  never fire.
- **Do not rename** (correction 4). The ownership the finding asks for is a
  ledger, an owner and a lane, none of which needs a package name. If the
  name is felt to be misleading, the honest fix is the `PLURX-PATCH.md`
  title and the ARCHITECTURE rows, not `[patch.crates-io]`.

Recorded in [ARCHITECTURE.md](../ARCHITECTURE.md) §7 (a new numbered decision
with its reason, in the style of the existing ones) and §9 (the risk row
rewritten). §6's "(spike)" is deleted in the same edit.

### 3.2 The fork ledger

The three `PLURX-PATCH.md` files stay where they are — they are next to the
code they describe, which is why they have survived — and gain a table at
the top of each:

| # | Patch | Kind | Upstream | Drop condition |
|---|---|---|---|---|
| 1 | `NodeConfig` duplicate-id rejection | generic bug | *(issue link)* | upstream release rejects duplicate ids |
| … | … | plurx policy | — | never; this is a plurx requirement |

`Kind` ∈ {`generic bug`, `plurx policy`, `dependency-only`}. `Upstream` is a
URL or `—`. `Drop condition` is what a future reader tests to decide the
patch can go; `never` is a legitimate value and is more useful than a
condition nobody will check.

A test in [tests/operations](../../tests/operations) asserts each ledger's
table has one row per bullet in the prose below it, so the two cannot drift
— the repo already has text-contract tests of this shape, and this is one
where the text *is* the artefact.

Owner: named in the table header line, not in this plan.

### 3.3 The cryptr edge

```diff
  [dependencies.cryptr]
  version = "0.10"
- features = ["s3"]
+ default-features = false   # cryptr's default is already [], so this only
+                            # documents intent; deleting `features` is the fix

  [features]
- s3 = ["backup"]
+ s3 = ["backup", "cryptr/s3"]
```

`backup` continues to imply `s3` (§2.1's cycle), so a downstream user
enabling `backup` still gets a working S3 backend — the feature's meaning is
unchanged for everyone; only plurx, which enables neither, stops paying for
it.

This is a change to a vendored third-party manifest, so it gets a row in
[vendor/hiqlite/PLURX-PATCH.md](../../vendor/hiqlite/PLURX-PATCH.md) as
patch 16, kind `generic bug`, with an upstream issue: the unconditional
edge is an upstream defect and every downstream user of hiqlite without
`backup` pays it.

### 3.4 Take `s3-simple` out of the workspace graph, and scope its override to the fork

**Corrected 2026-09-22 after the sole adversarial review of
[#432](http://forge.lan:3000/noirr/plurx/pulls/432).** This section
originally said "delete `vendor/s3-simple`". Deleting the directory outright
was wrong, and the reason is the clause the section itself calls
load-bearing.

Once §3.3 lands, `cargo tree -i s3-simple` is empty for every feature
combination *plurx builds* — but not for every feature combination the fork
*advertises*. `backup` and `s3` still reach `cryptr/s3`, and with the root
override deleted they resolve **registry** `s3-simple` 0.8.0, whose manifest
requires `quick-xml ^0.39`. That resolves `quick-xml` 0.39.4, the exact
release RUSTSEC-2026-0194 and RUSTSEC-2026-0195 name, plus `aws-lc-sys`
0.39.1, the version §3.5 bans. cryptr 0.10.0 requires `s3-simple ^0.8.0`, so
the fixed upstream — s3-simple 0.9.0, which moved to `quick-xml ^0.42` and
dropped its unreferenced `aws-lc-rs`, `aws-lc-sys`, `quinn` and `quinn-proto`
edges — cannot be selected in its place. A configuration the fork ships and
nothing in this repository compiles is precisely the one whose graph nobody
looks at.

What lands instead:

- **Out of the workspace.** The root `[patch.crates-io]` row
  ([Cargo.toml](../../Cargo.toml)) and the `VENDORED` entry in
  [scripts/vendor-audit-lock](../../scripts/vendor-audit-lock) go, because
  the workspace graph genuinely no longer contains `s3-simple` and a patch
  for a package the graph does not contain is an unused patch — a cargo
  warning on every invocation and evidence of nothing. `vendor/s3-simple/**`
  stays in [points.toml](../../validation/points.toml) and the directory
  stays in the workspace `exclude` list.
- **Into the fork.** [vendor/hiqlite/Cargo.toml](../../vendor/hiqlite/Cargo.toml)
  gains its own `[patch.crates-io]` row pointing `s3-simple` at
  `../s3-simple` — patch 17 in its ledger. That is the manifest cargo honours
  when `backup`/`s3` is enabled, so the advertised configuration resolves the
  vendored copy.
- **The vendored copy carries two dependency-only patches**, both mirroring
  what upstream s3-simple 0.9.0 did to its own manifest: `quick-xml` raised to
  0.41, and the four non-optional `aws-lc-rs`/`aws-lc-sys`/`quinn`/
  `quinn-proto` edges that `src/` never references removed. `aws-lc-rs` still
  reaches the graph through `reqwest`'s rustls feature, at the single version
  the rest of the graph already uses.
- **If plurx ever enables `hiqlite/backup` from the workspace**, the fork's
  `[patch]` is ignored (cargo honours only the workspace root's) and registry
  0.8.0 returns. §3.5's ban on `aws-lc-sys =0.39.1` is the tripwire, and the
  root row has to come back with it. The comment above the root
  `[patch.crates-io]` says so at the site.

The condition on "every feature combination plurx builds" is load-bearing
and is the assessment's F-build-ops-codehealth-6 disposition ("Verify the
whole resolved graph and optional backup/S3 combinations after changing
defaults"). The acceptance check in §5.2 enumerates them rather than
asserting one — and, after this correction, asserts what each enabled
combination *resolves*, not merely that it still has a backend.

### 3.5 Ban the duplicate versions, not the crate

```toml
# deny.toml — header amended to say the file now carries two policies
[bans]
multiple-versions = "allow"   # still allow in general: ecosystem lag is not a defect
deny = []
# A second copy of a CMake/C crypto build is a build-time and attack-surface
# cost, not a licensing one. Pin the *versions*, so a future single-version
# unification is not blocked by a blanket crate ban.
skip = []
[[bans.deny]]
name = "aws-lc-sys"
version = "=0.39.1"
[[bans.deny]]
name = "openssl-sys"
[[bans.deny]]
name = "native-tls"
```

`aws-lc-sys` is denied at the *version* that only `s3-simple` pulls, not as
a crate, because §3.6 may legitimately land on aws-lc as the single
provider. `openssl-sys` and `native-tls` are denied outright: neither has
ever been in this graph and both would be a TLS-stack decision arriving by
accident.

Enforced by a new `make bans-check` running `cargo deny check bans`, wired
into the same check as `license-check`. `cargo deny check licenses` is
unaffected, which is what [deny.toml:44-47](../../deny.toml) requires.

### 3.6 The TLS provider, as its own decision

After §3.3, two edges remain (§2.4). Each is a separate question:

| Option | `axum-server` | `rustls` in the fork | Effect |
|---|---|---|---|
| **A — ring only** · *taken 2026-09-24 (M3)* | `["tls-rustls-no-provider"]` | drop `prefer-post-quantum` | `cargo tree -i aws-lc-sys` empty; no PQ hybrid key exchange available; two C builds gone |
| **B — keep PQ, drop the duplicate** | `["tls-rustls-no-provider"]` | keep `prefer-post-quantum` | one `aws-lc-sys` (0.43.0) remains; PQ groups available to an aws-lc provider that is not installed |
| **C — switch to aws-lc** | unchanged | unchanged | drop the `ring` provider install in `plurx-core`; one provider, one C build; a change to what the process negotiates |

The evidence that decides it: A and B are behaviour-neutral only if the
installed default provider really is `ring` at every TLS entry point
(`plurx-core`'s explicit install, hiqlite's `start_node`, axum-server's
`bind_rustls`, and both `reqwest` clients). M3's first job is a test that
asserts the installed provider is `ring` and that no code path reaches TLS
before `install_default_crypto_provider`. If that holds, A is a pure
subtraction and is the recommendation; if it does not, the finding is larger
than a dependency cut and belongs in a security plan, not this one.

`axum-server`'s `tls-rustls` is required for `RustlsConfig`,
`bind_rustls` and `from_tcp_rustls`, which the fork calls at
[tls.rs:2, 85, 97](../../vendor/hiqlite/src/tls.rs),
[server/proxy/mod.rs:75](../../vendor/hiqlite/src/server/proxy/mod.rs) and
[start.rs:178, 267](../../vendor/hiqlite/src/start.rs). Whether
`tls-rustls-no-provider` alone exposes all four is the first thing M3 must
compile, not assume.

**Option A taken, 2026-09-24 (M3, [#503](http://forge.lan:3000/noirr/plurx/pulls/503)).** Re-verified at build time,
with two corrections. *There were three routes to `aws-lc-rs`, not two.* With
`tls-rustls` and `prefer-post-quantum` gone, `cargo tree -e features -i
aws-lc-rs` still reached it through `tokio-rustls` feature `default` — 0.26's
defaults are `logging`, `tls12` and `aws_lc_rs`, and the fork declared the
crate with `features = ["ring"]` alone. It is now `default-features = false`
with `logging`, `ring` and `tls12`. *The duplicate count does not move.* M1's
correction had already left a single `aws-lc-sys`, so A removes a crate, not
a duplicate: `cargo tree -d --workspace` stays at 43 rows, while the
workspace lock loses six packages (`aws-lc-rs`, `aws-lc-sys`, `cmake`,
`dunce`, `fs_extra`, `jobserver`; 510 → 504 `[[package]]` entries and 419 →
413 unique normal/build crate versions against `0e2c3fd47`) and with them the
aws-lc CMake/C build. `tls-rustls-no-provider` alone compiles every
`RustlsConfig`, `bind_rustls` and `from_tcp_rustls` call site.

The provider premise held. Every TLS entry point already installs `ring`
(`plurx-core`'s `install_default_crypto_provider`, hiqlite's `start_node`,
its proxy and `http_client`), and `installed_provider_is_ring` pins that the
installed provider has ring's cipher suites and key-exchange groups with no
`X25519MLKEM768`. `prefer-post-quantum` only reorders the aws-lc provider's
groups, so dropping it changes nothing the process negotiates. With `ring`
the only compiled provider, rustls now also selects it unaided on any path
that reaches TLS before an explicit install; `tests/rustls_single_provider.rs`
requires exactly that in a fresh process and panics as soon as a second
provider is compiled. The fork's optional `s3` and `full` configurations still
resolve `aws-lc-rs` through the `reqwest` `rustls` feature cryptr and
`s3-simple` select; plurx builds neither. The license allow-list lost
`CC0-1.0`, which only `dunce` used.

### 3.7 `semantic-search` as a build-time feature, and the compile that must not drift

Three parts, in dependency order:

**(a) Tokenizer backend.** `tokenizers = { default-features = false,
features = ["fancy-regex"] }`, removing `onig` + `onig_sys` and their C
build. The assessment requires an equivalence benchmark first
(correction 17): tokenize a fixed corpus — the library's own titles,
overviews and taglines from a lab snapshot, plus a Unicode edge set — with
both backends and assert identical token id sequences. Not "similar";
identical, because the embedding is a function of the ids and a divergence
would silently change search results. If they diverge on any input, (a) does
not land and (b) and (c) still can.

**Build-time correction, 2026-09-24 (M4, [#503](http://forge.lan:3000/noirr/plurx/pulls/503)): (a) cannot land as
written.** `candle-core` 0.11.0, the newest release, declares `tokenizers`
with `features = ["onig"]` unconditionally on every non-wasm target, and
`tokenizers` 0.22.2 uses `onig` whenever that feature is on (its
`utils/mod.rs` compiles the `fancy-regex` backend only under
`all(feature = "fancy-regex", not(feature = "onig"))`). Cargo unions
features, so plurxd asking for `fancy-regex` would keep `onig`/`onig_sys` and
their C build, add `fancy-regex` 0.14 as a *third* version of that name
(§2.6's "without adding a crate name" holds only for the name — tokenizers
0.22 requires `^0.14` while the graph has 0.18 and 0.19), and change nothing
at runtime. `onig` leaves the graph only with (b), which compiles the whole
candle stack out of the lean configuration, or with a candle release that
stops forcing the backend. M4's evidence is the gate for that day, and it is
stronger than a corpus: the pinned `tokenizer.json` (sha256 `be50c362…`) is
`BertNormalizer` + `BertPreTokenizer` + `WordPiece` + `TemplateProcessing`,
and none of those consults tokenizers' `SysRegex` — only `Split`,
`ByteLevel` and `Replace` do — so the backend cannot reach an id for any
input. Standalone builds of tokenizers 0.22.2 with each backend encode the
fixture corpus to byte-identical ids; that comparison is committed as
[`tests/workspaces/tokenizer-backends`](../../tests/workspaces/tokenizer-backends/Cargo.toml) and
runs as `make tokenizer-backends` (§5.5).

**(b) The feature.** `semantic-search = ["dep:candle-core", "dep:candle-nn",
"dep:candle-transformers", "dep:tokenizers"]` in
[plurxd/Cargo.toml](../../crates/plurxd/Cargo.toml), with
`library_search::semantic` behind `#[cfg(feature = "semantic-search")]` and
the call site degrading to the existing FTS path when absent.

This is a build-time feature, not a runtime switch, which is the distinction
the crate's own comment draws
([plurxd/Cargo.toml:11-17](../../crates/plurxd/Cargo.toml)): the
`live-hls-recovery` flag was deleted because "nothing in the Makefile,
Dockerfile, deploy or scripts ever passed `--no-default-features`, so the
switch decided nothing while hiding ~100 code sites". The rule that follows
from that note, and that this plan is bound by: **a cargo feature is
admissible only when a named lane actually builds each side of it, and a
required check compiles the shipped side.** Whether semantic search *runs*
stays a runtime setting, unchanged.

**(c) The compile that ships.** With the feature non-default:

- `Dockerfile:21` becomes `cargo build --locked --release -p plurxd
  --features semantic-search`.
- The main fast lane's Rust gate
  ([main-fast-lane.yml:127-130](../../.forgejo/workflows/main-fast-lane.yml))
  gains a second step: `cargo check --locked -p plurxd --features
  semantic-search`. Required, not optional — this is correction 17 and it is
  non-negotiable.
- A text contract in [tests/operations](../../tests/operations) asserts the
  Dockerfile's feature list and the fast lane's feature list are the same
  string, so the two configurations cannot diverge silently. The repo
  already asserts Dockerfile strings
  (`test_contracts.py` pins `dockerfile.count("&& apt-get clean") == 2`), so
  this is the established mechanism.

With (c) in place the feature does not create a new shipped configuration:
it creates a *second, smaller* configuration that CI also builds, and the
shipped one keeps a required compile. If the measurement in M0 shows the
saving is small — the runner cache is persistent and candle rebuilds only
when its inputs change — then (b) and (c) are not worth their complexity and
the milestone stops after (a). That decision is data, not preference, and
M0 produces the data before M5 is written.

**Decision (2026-09-26, [#558](http://forge.lan:3000/noirr/plurx/pulls/558), numbers in §5.1's "As measured"): (b) and (c) are not taken.**
The saving is small where the gate spends time, and (c) spends it back:

- *The gate's own command does not get faster.* A cold
  `cargo check --workspace --locked --all-targets` took 102.6 s shipped and
  101.6 s lean in the same run. The build is bound by
  `plurx-core` → `plurxd` (about 90 s of units in series: plurx-core's
  23 s check, then plurxd's 65 s check-test), and the
  candle/tokenizers subtree compiles beside that path; its slowest unit is
  `candle-transformers` at 7.2 s.
- *A warm-cache PR pays for plurxd, not candle.* With the persistent runner
  cache, what a typical PR compiles is plurxd itself, relinked: 82.1 s
  shipped against 85.9 s lean for the binary, 94.6 s against 101.0 s for the
  unit lane's test binary. No saving outside the noise.
- *The real saving is CPU-seconds and disk, and (c) gives both back.* Lean
  cuts the summed unit time of a cold workspace check by about 91 s (54 s of
  wall time at `CARGO_BUILD_JOBS=1`) and the build-plus-test target by 1.1 GB
  of 6.2 GB. But (c) requires a second check of plurxd with the feature, and
  flipping the feature re-checks shared crates (plurx-core, hiqlite) under a
  different feature set, so the persistent cache would hold *both*
  configurations and the lane would do strictly more work. The semantic
  module's own tests would also leave `make unit` unless the lane built a
  second test binary, another ~95 s warm.
- *The onig C build is not a measurable cost.* `onig_sys` is not among the
  twelve slowest units of either shipped run (parallel or serial); every
  one of those takes at least 3.6 s.

So `onig` stays until a candle release stops forcing `tokenizers/onig`
(§3.7(a)). The lean column came from a measurement-only probe, `73acf4feb`
on `plan/K-08-3-lean-probe`, which made the four inference crates optional
behind a non-default `semantic-search` feature; the branch was deleted after
the run and nothing from it is merged. To re-measure (for example after a
candle upgrade), dispatch `.forgejo/workflows/k08-build-measure.yml` on any
branch; it measures both sides whenever plurxd has that feature.

**(d) The rayon pool, bounded without touching the global one.** The review
proposes `rayon::ThreadPoolBuilder::new().num_threads(2).build_global()`.
`build_global` reconfigures the process-wide pool and fails if anything has
already initialised it; the assessment's disposition is explicit that "a
process-wide Rayon pool change also affects other Rayon users". So instead:

```rust
// a pool owned by the embedder, entered only for inference
static EMBED_POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
let pool = EMBED_POOL.get_or_init(|| {
    rayon::ThreadPoolBuilder::new()
        .num_threads(EMBED_THREADS)   // 2, measured in M5
        .thread_name(|i| format!("plurx-embed-{i}"))
        .build()
        .expect("embed pool")
});
pool.install(|| model.forward(&input))
```

`install` switches the calling thread's registry for the duration, so gemm's
internal `par_iter` runs on this pool and the global pool is never built.
`rayon` becomes a direct dependency of `plurxd`, gated by the same feature.

**As built (2026-09-26, [#558](http://forge.lan:3000/noirr/plurx/pulls/558)).** `on_embed_pool` in
[semantic.rs](../../crates/plurxd-app/src/library_search/semantic.rs) wraps the
whole of `Encoder::embed` (tokenize and forward). Two things were checked in
candle 0.11.0's source first. Its CPU matmul passes gemm
`Parallelism::Rayon(get_num_threads())`, and gemm-common runs those tasks as
`(0..n).into_par_iter()` on the *current* registry, so `install` does bound
them; `n` is still the physical core count, which only sets how finely the
work is split. candle also has a pool of its own (`utils::candle_pool`), but
it is entered only through `Device::with_context`, which plurxd never calls,
and the `barrier_pool` threads serve quantized and flash-attention kernels
that the BERT path does not use. A pool that cannot be built is an error
(semantic search reports `unavailable`, text search is untouched), not the
sketch's `expect`. There is no feature, so `rayon` is a plain dependency;
it was already in the graph at 1.12.0 through candle, so the lock gains an
edge and no package.

`EMBED_THREADS = 2` is a chosen CPU bound, not the fastest pool size, and
its cost is measured. `embed_thread_scaling` (ignored) embeds the 136-line
fixture corpus on pools of 1, 2, 4, 8 and all CPUs and asserts every size
gives the same vectors. Its timings mean something only with the inference
crates optimized, as a release build has them. The dev and test profiles
leave candle and gemm at opt-level 0, and nothing in the tree changes that
for them, so the measurement is run as the test's doc comment says:

```text
PLURX_TEST_MINILM_DIR=<verified model dir> cargo test --locked -p plurxd \
  --bin plurxd --config 'profile.dev.package."*".opt-level=3' \
  embed_thread_scaling -- --ignored --nocapture
```

Milliseconds per text on lab3 (16 CPUs). "Two keep" is the 2-thread
throughput as a fraction of the best size in the same run:

| Run | Load average | 1 | 2 | 4 | 8 | 16 | Two keep |
|---|---|---|---|---|---|---|---|
| Sole review of #558, the command above | not recorded | 35.6 | 25.7 | 22.4 | 19.5 | 20.7 | 76% |
| Review disposition, run 1 | 2.3 before, 3.2 after | 34.6 | 23.0 | 19.9 | 18.0 | 18.7 | 78% |
| Review disposition, run 2 | 3.2 before, 4.0 after | 34.0 | 23.7 | 20.1 | 18.0 | 17.6 | 74% |
| Review disposition, just after a build | 2.5 before, 6.2 after | 38.7 | 26.8 | 24.7 | 21.7 | 23.6 | 81% |
| Review disposition, final gate run with the other two model tests | not recorded | 34.7 | 24.1 | 21.5 | 20.6 | 20.7 | 86% |
| Same command without the `--config` override | 6.2 after | 801.8 | 360.3 | 225.0 | 166.0 | 128.5 | 28% |

So, optimized, two threads keep three quarters or more of the best
throughput (74% to 86% across five runs). Eight threads are the fastest
or level with sixteen, because a title-length input gives gemm
little to split. The price of the bound is 3.5 to 6 ms per text (23 to
27 ms instead of 18 to 22 ms), far inside `related`'s 2 s timeout. In
exchange, one forward pass can take at most two cores from a concurrent
transcode. Without the override the curve is still falling at sixteen
threads and argues the opposite choice, so an unoptimized run is not
evidence about this setting.

The first pass recorded 45.5, 37.0, 34.8, 34.7 and 36.1 ms per text ("two
threads keep 94%") at load average 2 to 4 with the inference crates at
opt-level 3. That optimization was applied outside the tree and the
command was not written down, so that run cannot be reproduced from the
committed test. The sole review found that; the table above replaces it.

### 3.8 What this plan does not do

No settings key. No metric. No recipe identity or cache-digest change:
nothing here reaches a transcode recipe, a manifest digest or a cache key.
The one user-visible surface that could move is semantic search, and (a)'s
equivalence benchmark is there precisely to prove it does not.

## 4. Guardrails (non-goals)

- **Added lines are churn, not fork size** (F-hist-12 and
  F-build-ops-codehealth-5 rows: "Gross patch insertions across history are
  not net divergence from upstream"). Honoured: this plan quotes no
  `+15k`/`+78k` figure. The ledger's unit is *patches* (15 + 3 + 1), and M1's
  acceptance is a reproducible diff against the pristine 0.14.0 release, not
  a `git log --shortstat`.
- **Security fixes are backportable** (F-sc-11 row: "they are not
  categorically unavailable because the dependency is forked"). Honoured:
  §3.1 says upstream *and* own, and §3.2's `Kind` column is what makes a
  backport findable. The existing `scripts/vendor-audit-lock` already
  restores registry provenance for the advisory scan and stays.
- **Ownership does not require renaming or abandoning upstreaming**
  (F-hist-12 row). Honoured by §3.1 and correction 4.
- **Verify the whole resolved graph and the optional backup/S3
  combinations** (F-build-ops-codehealth-6 row). Honoured by §5.2's
  enumeration rather than a single `cargo tree` run.
- **Choosing a provider is a decision with a feature matrix, not a name
  ban** (same row). Honoured by §3.6's three-option table and by §3.5
  banning `aws-lc-sys =0.39.1` rather than `aws-lc-sys`.
- **Preserve the shipped compilation** (correction 17). Honoured by §3.7(c),
  including the text contract that pins the two feature lists to the same
  string.
- **Benchmark tokenizer equivalence** (correction 17). Honoured by
  §3.7(a), with identical token ids as the bar and an explicit "then (a)
  does not land" branch.
- **Do not reconfigure the global rayon pool** (F-build-ops-codehealth-7
  row). Honoured by §3.7(d)'s scoped pool and `install`.
- **Package size and idle RSS gains need measurements**
  (F-build-ops-codehealth-7 row). Honoured: M0 measures before M5 decides,
  and §3.7(c) says the milestone may stop after (a).
- **No in-code runtime feature gate.** `semantic-search` is a build-time
  feature whose both sides a named lane builds (§3.7(b)); whether semantic
  search runs stays the existing runtime setting.
- **No runtime behaviour change.** Every cut is a dependency the process
  never calls. §3.6 is the only place that could break the rule, which is
  why its first acceptance check is a provider assertion.

## 5. Milestones

One draft PR per milestone into `main` under the fast lane. M1 and M2 are
independent of M3–M5 and can land first.

### 5.1 M0 — the baseline both halves are judged against

No production change. A short markdown table appended to this document with
three measurements, each taken twice (cold cache, warm cache) on a lab
runner:

1. `cargo tree -d --workspace` — 42 versions / 19 names on `0f02b7ea`.
2. `cargo check --workspace --locked --all-targets` wall time.
3. `cargo check --locked -p plurxd --no-default-features` wall time, as a
   stand-in for the post-(b) lean lane, plus `du -sh target/debug` for both.

Acceptance: the table exists in this document with six numbers and the
runner's identity, and the M5 decision in §3.7(c) cites it.

**As measured (2026-09-26, [#558](http://forge.lan:3000/noirr/plurx/pulls/558)).** Taken on the fast Rust gate's own
runner class and container rather than by the prompt below, through the
dispatch-only [`k08-build-measure.yml`](../../.forgejo/workflows/k08-build-measure.yml)
running [`scripts/k08-build-measure`](../../scripts/k08-build-measure).
Runner: `gha-media1-general-01`…`04` are four runners on one host, `media1`
(`nproc` 16), with labels `self-hosted, Linux, X64, lab, general, high-cpu`
and container `ubuntu:24.04`; rustc 1.97.1. *Cold* is a fresh target
directory with the registry already fetched, and *warm* is the same command
repeated at once. Run [3272](http://forge.lan:3000/noirr/plurx/actions/runs/3272) measured
`eb7e3b061` (main `abb6fe647` plus the workflow). Run
[3278](http://forge.lan:3000/noirr/plurx/actions/runs/3278) measured the lean probe `73acf4feb` (§3.7(c)
decision) and the shipped configuration again in the same job. Other
fast-lane runs were active on media1 during both, so the four runners were
sharing 16 cores. The same configuration's plurxd check took 82.4 s in one
run and 103.1 s in the other, so read any difference under about 20 s as
noise. plurxd has no default features, so on `main` item 3's
`--no-default-features` builds exactly the shipped plurxd.

| § item | Measure | Shipped (3272) | Shipped (3278) | Lean probe (3278) |
|---|---|---|---|---|
| 1 | `cargo tree -d --workspace` rows | 43 | 43 | 34 |
| 2 | workspace check, cold | 110.7 s | 102.6 s | 101.6 s |
| 2 | workspace check, warm | 0.9 s | 0.2 s | 0.2 s |
| 3 | `-p plurxd` check, cold | 82.4 s | 103.1 s | 69.0 s |
| 3 | `-p plurxd` check, warm | 0.3 s | — | 0.2 s |
| 6 | target after the workspace check | 836M | 836M | 683M |
| 6 | target after the plurxd check | 765M | 765M | 601M |
| 2, `CARGO_BUILD_JOBS=1` | workspace check, cold / warm | 318.4 s / 0.3 s | — | 264.5 s / 0.4 s |
| — | summed unit time of the cold workspace check (`--timings`) | 427.1 s (serial job 317.6 s) | — | 336.0 s (serial job 263.7 s) |
| — | of which the candle/tokenizers subtree (59 packages, 66 units) | 37.3 s, 8.7% (serial 24.8 s, 7.8%) | — | 0 |
| — | `cargo build -p plurxd`, cold | 185.4 s | 165.0 s | 194.4 s |
| — | the same after touching `main.rs` (warm-cache PR) | 109.2 s | 82.1 s | 85.9 s |
| — | unit-lane test binary (`cargo test --no-run -p plurxd --bin plurxd`) | 225.6 s | 149.6 s | 153.5 s |
| — | the same after touching `main.rs` | 121.7 s | 94.6 s | 101.0 s |
| 6 | target after build + test binary | 6.2G | 6.2G | 5.1G |

The subtree is every package the workspace resolves only through plurxd's
four inference dependencies (from `cargo metadata`), and its time is summed
from the `--timings` report. The twelve slowest units of the shipped cold
check are plurxd (65.4 s check-test, 40.4 s check), plurx-core (30.0 s,
23.2 s), `lz4-sys`'s build script (11.3 s), plurx-cluster-check (8.6 s,
7.3 s), `candle-transformers` (7.2 s, the only subtree unit among them),
`libsqlite3-sys`'s build script (7.2 s), plurx-core's `store_contract` test
(6.7 s), openraft (6.2 s) and `serde_derive` (5.2 s).

```text
GPT prompt (build host): On the lab runner that normally runs the fast Rust
gate, with <sha> checked out: (1) `cargo clean && time cargo check
--workspace --locked --all-targets`, (2) `time cargo check --workspace
--locked --all-targets` again immediately (warm), (3) `cargo clean && time
cargo check --locked -p plurxd --no-default-features`, (4) the same warm,
(5) `cargo tree -d --workspace | grep -cE '^[a-z]'`, (6) `du -sh target`.
Give me all six numbers plus `nproc` and the runner label. Then repeat (1)
and (2) with `CARGO_BUILD_JOBS=1` so I can see how much of the cold time is
the C builds (aws-lc-sys, onig_sys) rather than parallel Rust codegen.
```

### 5.2 M1 — the cryptr edge and the scoped vendor override

§3.3 and §3.4 in one PR, because the second is only safe after the first.

Acceptance, all four commands:

```bash
cargo tree -i s3-simple --offline                 # error: nothing depends on it
cargo tree -i quinn --offline                     # error: nothing depends on it
cargo tree -i aws-lc-sys@0.39.1 --offline         # error: nothing depends on it
cargo tree -d --workspace --offline | grep -cE '^[a-z]'   # 42 -> 38 or fewer
```

plus the combination enumeration, which is the assessment's requirement:

```bash
for f in "" "backup" "s3" "backup,s3" "cache" "dashboard" "full"; do
  cargo tree --manifest-path vendor/hiqlite/Cargo.toml \
    --no-default-features --features "auto-heal,macros,sqlite${f:+,$f}" \
    -i s3-simple --offline >/dev/null 2>&1 \
    && echo "s3-simple present with [$f]" || echo "absent with [$f]"
done
```

`absent` for the empty and `cache`/`dashboard` rows; `present` for every row
containing `backup` or `s3`, which proves the feature still works for a
downstream user.

Presence is not the whole acceptance, and treating it as such is the defect
the sole adversarial review found. Each `present` row must also resolve the
vendored override rather than registry 0.8.0:

```bash
for f in "backup" "s3" "backup,s3" "full"; do
  cargo tree --locked --manifest-path vendor/hiqlite/Cargo.toml \
    --no-default-features --features "auto-heal,macros,sqlite,$f" -i quick-xml
done                                   # quick-xml v0.41.0 <- s3-simple (path)
cargo tree --locked --manifest-path vendor/hiqlite/Cargo.toml \
  --no-default-features --features auto-heal,macros,sqlite,backup \
  -i aws-lc-sys@0.39.1                 # error: did not match any packages
```

and `python3 -m unittest tests.operations.test_hiqlite_patch_ledger` must be
green, because `ForkBackupGraphPolicyCase` is what holds that resolution
after the PR closes: it reads `vendor/hiqlite/Cargo.lock` — which pins every
optional dependency of every feature, selected or not — and judges it against
`deny.toml`'s own ban list and the `quick-xml` advisory floor. `cargo deny`
cannot do that job: it only ever sees the workspace graph, and the workspace
does not enable `backup`.

`make unit`, `make hiqlite-vendor-clippy` and
`make cluster-wal-check` green; `cargo deny check licenses` green (the
license set shrinks, and the allow-list must shrink with it — §2.5's own
rule that "an allow-list that permits more than the build actually uses
stops being evidence of anything").

### 5.3 M2 — the ledger, the ban, and the architecture rows

§3.2, §3.5 and the ARCHITECTURE §6/§7/§9 edits. No dependency change.

Acceptance: `make bans-check` green and, with `vendor/s3-simple` restored in
a scratch commit, red on `aws-lc-sys =0.39.1`; the ledger tables exist with
a `Kind` and a `Drop condition` for all 19 patches and an upstream URL for
every row whose `Kind` is `generic bug`;
`python3 -m unittest discover -s tests/operations -p 'test_*.py'` green,
including the new ledger-table contract; `docs/ARCHITECTURE.md` no longer
contains the string "openraft fallback is the same shape" or "(spike)".

### 5.4 M3 — the TLS provider decision

The provider assertion first, then whichever of §3.6's A/B/C it licenses.

Acceptance: `cargo test -p plurx-core cluster::migration::tests::installed_provider_is_ring`
green; the chosen option's row in §3.6 is marked as taken with the date; if
A, `cargo tree -i aws-lc-sys --offline` errors and
`cargo tree -d --workspace --offline | grep -cE '^[a-z]'` drops by two more;
`make cluster-wal-check` and `make cluster-check` green, because this touches
the transport's TLS configuration and the three-voter lane is the only place
that proves it still handshakes.

### 5.5 M4 — the tokenizer equivalence benchmark

§3.7(a)'s benchmark only. No manifest change yet.

Acceptance: `cargo test -p plurxd-app --lib library_search::semantic::tests::tokenizer_backends_agree
-- --ignored` compares `onig` and `fancy-regex` token ids over the fixture
corpus and prints the corpus size; the PR body records pass or the first
divergence. On divergence, M5 drops (a) and says so.

**As built (2026-09-25, #503 review):** no plurxd test can compare the two
backends, because `candle-core` 0.11.0 forces `tokenizers/onig` (§3.7(a)
correction) and every plurxd build therefore runs `onig`. The acceptance is
met by two parts instead:

- `tokenizer_backends_agree` (ignored; `PLURX_TEST_MINILM_DIR`) is the
  structural check (the pinned tokenizer has no `Split`, `ByteLevel` or
  `Replace` component, the only users of the regex backend) plus an `onig`
  regression pin against `testdata/tokenizer_corpus.ids`.
- `make tokenizer-backends PLURX_TEST_MINILM_DIR=<dir>` is the comparison.
  [`tests/workspaces/tokenizer-backends`](../../tests/workspaces/tokenizer-backends/Cargo.toml) is
  a separate workspace that depends only on `tokenizers` =0.22.2, with its
  lock aligned to the root lock except for `fancy-regex` 0.14.0. The target
  builds it once per backend. Both builds encode the same corpus the plurxd
  test does: the fixture file, the shared
  `testdata/tokenizer_programmatic_inputs.rs` and any
  `PLURX_TEST_TOKENIZER_CORPUS`. Each build must reproduce the recorded ids.
  The target then checks that the `fancy-regex` graph holds no `onig_sys`
  and `cmp`s the two outputs.

### 5.6 M5 — the feature, the lanes, and the pool

§3.7(b), (c) and (d), only if M0's numbers justify (b) and M4 passed for
(a).

**As built (2026-09-26, [#558](http://forge.lan:3000/noirr/plurx/pulls/558)):** (d) only. M0's numbers decline (b)
and (c) (§3.7(c) decision), and (a) was already blocked by candle, so there
is no feature, no second lane configuration and no Dockerfile change.
Acceptance for what landed: `inference_runs_on_its_own_bounded_pool` shows
inference, and a `par_iter` fanned out inside it, running on two
`plurx-embed-*` threads, and it fails when `on_embed_pool` calls `work()`
directly (`current_num_threads()` is then the global pool's). `rg -n
'build_global' crates/` is empty. `embed_thread_scaling`, run with the
optimized-dependencies command in §3.7(d), holds the thread-count
measurement. The fleet check is the prompt after the original
acceptance below, which it supersedes.

Original acceptance: `cargo check --locked -p plurxd --features semantic-search`
green; `cargo check --locked -p plurxd` green with `semantic.rs` compiled
out and library search still answering through FTS
(`cargo test -p plurxd library_search` green in both configurations);
`python3 -m unittest discover -s tests/operations -p 'test_*.py'` green
including the Dockerfile/fast-lane feature-string contract; the before/after
of M0's measurements 2 and 3 in the PR body; and `rg -n 'build_global'
crates/` empty.

```text
GPT prompt (fleet): With <sha> built as the Docker image and deployed to
media1, confirm semantic search still answers: search the library for three
phrases that only a semantic match finds (not literal title substrings) and
give me the top five results for each, plus `curl -s
localhost:32400/metrics | grep -i semantic` if any family exists, and the
container's RSS from `docker stats --no-stream` before and after the three
searches. Then tell me the image size from `docker images` and compare it
with the previous tag.
```

The prompt above assumed (b). What actually landed is (d), and this is the
prompt that checks it:

```text
GPT prompt (fleet): On media1, once the image containing <merge sha> is
deployed, record the plurx container's RSS (`docker stats --no-stream`),
then enable semantic search (Settings -> Search -> "Enable embedded
semantic search") and wait until the search dialog's model line leaves
"downloading"/"loading". While it says "indexing": (1) inside the
container, `for t in /proc/1/task/*; do cat $t/comm; done | sort | uniq -c`
(use the plurxd PID if it is not 1) and give me the full output; I expect
exactly two `plurx-embed-0`/`plurx-embed-1` threads and no burst of
unnamed rayon workers. (2) `top -H -b -n 3 -d 5 -p <that pid>` and give me
the %CPU of every plurx-embed thread and the process total. (3) Once the
line says "ready", give me the RSS again and the indexed count. (4) Search
three phrases that only a semantic match finds (not literal title
substrings) and give me the top five results for each. If semantic search
was already enabled on media1, say so and do (1)-(4) after a restart.
```

### 5.7 M6 — upstream

Open the issues/PRs of §3.1 and fill the `Upstream` column. Not gated on any
of the above.

Acceptance: every `generic bug` row in the three ledgers has a URL, and this
document's Execution log records which were accepted, rejected or ignored.

**M6 reconciliation, 2026-09-30 ([#642](http://forge.lan:3000/noirr/plurx/pulls/642)).**
The current ledgers contain ten generic rows: Hiqlite 1, 8, 9, 10, 11, 17
and 19, plus WAL 1, 2 and 3. One has a verified accepted mechanism; nine
still say `pending M6`. The nine-row statements in §5.8 and the September 21
Execution log are dated historical counts, not today's M6 inventory.

WAL 2 now links [upstream PR 357](https://github.com/sebadob/hiqlite/pull/357),
merged as
[`5e93f594bb955449616bcf8f4f6128998944ec42`](https://github.com/sebadob/hiqlite/commit/5e93f594bb955449616bcf8f4f6128998944ec42).
The [released v0.15.0 source](https://github.com/sebadob/hiqlite/blob/v0.15.0/hiqlite-wal/src/metadata.rs)
matches the same-directory staging and single-rename repair of the
remove/create gap on POSIX. It uses `sync_data()` and best-effort Unix
directory sync; [the local repair](../../vendor/hiqlite-wal/src/metadata.rs)
uses file `sync_all()` and requires Linux directory `sync_all()` success.
This is an accepted mechanism receipt, not full patch or durability
equivalence or permission to drop the patch. The
[v0.15.0 release](https://github.com/sebadob/hiqlite/releases/tag/v0.15.0)
warns of a breaking cache migration and forbids a rolling upgrade. This
continuation performs no upgrade, patch removal or dependency/provider change.

The bounded official scan read the latest 100 all-state issue/PR identities
and relevant public discussions/released source. It established no exact
disposition for the other nine rows. [Issue 372](https://github.com/sebadob/hiqlite/issues/372)
reports node-by-id lookup, only part of Hiqlite 1: duplicate durable-id
rejection remains unverified, so that combined row stays pending. Related
changes and broad closed reports do not establish accepted, rejected or
ignored dispositions, and a bounded scan cannot rule out older submissions.

Next, the owner reconciles any existing submissions and extracts row-specific
upstream-only reproductions from the existing ledger regressions, recording
version/features, expected/observed results and disposition. Local regression
references and source inspection are not newly executed upstream
reproductions. Private-source disclosure and public filing/commenting require
explicit owner authority; no public write or private-code publication occurred
in this continuation. M6 remains incomplete. M5 (d)'s §5.6 fleet acceptance is
separate; declined (b)/(c) and candle's forced `onig` boundary are unchanged.

**M6 source reconciliation and preparation correction, 2026-10-03.**
The September 30 receipt above remains historical evidence. An expanded
read-only public title/body scan covered all 367 accessible all-state issue/PR
identities (pages of 100/100/100/67, then an empty page), with relevant merged
diffs and immutable upstream source
[`e0a6a8e9bdde7afb97156eef13a6e93574324feb`](https://github.com/sebadob/hiqlite/tree/e0a6a8e9bdde7afb97156eef13a6e93574324feb).
It found no complete exact disposition for another pending row. This is not
an exhaustive claim about comments, discussions, private advisories or
external-owner submissions; the owner still reconciles any such filing before
submitting a duplicate.

Two accepted **partial** fixes are now identified precisely in the ledgers:
[Hiqlite row 1](../../vendor/hiqlite/PLURX-PATCH.md) maps PR 368's durable-id
lookup but not duplicate rejection; [WAL row 3](../../vendor/hiqlite-wal/PLURX-PATCH.md)
maps PR 367's changed-start-range memo guard but not complete mmap incarnation
or reader/path-reuse serialization. Both combined rows remain `pending M6`.
WAL 2 remains the one accepted complete mechanism; nine rows remain incomplete.
Related upstream fixes are not newly submitted Plurx reproductions, full
patch equivalence, upgraded dependencies or permission to remove a patch.

**Hiqlite 17 preparation oracle.** The October 3 nine-row extraction proposal
incorrectly expected "backup without S3" to exclude `cryptr/s3`. That is not
this patch's contract: §2.1 and §3.3 preserve the existing backup↔S3 feature
cycle, so enabling either must retain the supported backend. Preserve that
proposal as a dated, unexecuted artifact; use this corrected oracle for its
future public-source specimen. Pin the public version, feature graph and
dependency resolution, then compare no-default `sqlite` and `cache` cluster
controls with **both backup and S3 off** against backup-enabled and
explicit-S3-enabled controls. Only the both-off controls must exclude
`cryptr/s3` and its S3 dependencies; both enabled controls must retain the
backend. An empty-feature external-state-machine-only graph does not exercise
the real cluster edge and cannot replace those controls. No graph command or
upstream reproduction was executed by this correction, and no public filing
or private-source disclosure was made. M6 and the separate M5 (d) acceptance
remain open.

**M1 ledger continuation, 2026-10-08.** The previously disclosed October 4
source-classification gap is reconciled as owned Plurx policy: Hiqlite row 25
names the bounded snapshot observations, RPC budgets and all configuration,
transport, API, client and shared-handle plumbing; WAL rows 5 and 6 name runtime
status (including the existing normal Tokio `macros` feature placement) and
stopped-node payload-free inspection. The ledgers now have 25 and 6 rows,
including 17 and 3 Plurx policies. All four formerly unledgered source files
move to `patched`; both `unledgered` tables and the test's permitted-gap sets
are empty. Formatting/upstream digest pins, Rust sources, manifests' dependency
features and lockfiles are unchanged. This metadata continuation adds no
runtime or upstream execution evidence: the nine incomplete generic rows in
§5.7 and the separate pool/runtime acceptance remain open. Existing ledger
regressions must be validated by the coordinated batch; changing their data
constants is not a pure-documentation test waiver.

**H19 public constructor mechanism, 2026-10-08.** One fresh-process toy
included the unchanged [public HTTP constructor at
`18e3e71be1b40465f82e1f26f17b7d1bfcc6995d`](https://github.com/sebadob/hiqlite/blob/18e3e71be1b40465f82e1f26f17b7d1bfcc6995d/hiqlite/src/http_client.rs)
(SHA256 `cc81e32d5f5a0b2754d2787cd741cce65fd33cc2103280442326bf898e8c3f0c`).
Its resolved Reqwest 0.13.5 / Rustls 0.23.45 version and complete feature
arrays matched the retained ordinary public `sqlite` and `cache` metadata;
the toy's only feature was `default`, with `webpki-roots` off. Reqwest's
declared AWS-LC fallback built the client without installing a process-wide
default: before and after were both `false`. No request, DNS, remote client,
node, SQL or application provider installation occurred.

The first admitted setup stopped at offline lock generation (missing
`encoding_rs`), with zero build/runtime; it was not a TLS negative. A
separately reviewed setup repair retained the two prior actual pinned 1.97.1
version successes, resolved one public-index toy lock, admitted every
source/version/checksum against the public whitelist, and fetched only its
55 missing archives (6,658,751 B), not the full reference's 113 absent
archives. One build took 42.073 s and the one never-before-run constructor
returned with exit 0 in 0.277 s. Terminal 08:42:12.578908 UTC / 64.703 s,
SHA256 `2ced5d568b1d3c41f1257048ae42371ea95bcb1e6903e196a87c487faa8c9e0d`;
lock `1787926874f68a35befe3c30fad1eb0060e90b9a6b348cfb3145faa14fff4d0a`;
binary `05fdc5655d101c0d0b64f29f45a7af7fca14c0e92cb3dff8aee3e197ac8c4baf`
was identical before/after. All 59 commands returned 0 with recorded reaping,
owned-group absence and no cleanup gaps. The private bounded source/raw
packet manifest is
`9aa50c9b4c76f6bdbc7dd0147bae80aa1a3a212755eff8fd76995150525aaac1`;
no dependency cache, target or executable bytes are duplicated in that packet.

**Delegated owner disposition:** do not file a generic missing-default-provider
panic against this tested ordinary current-public constructor graph. A
detached `rustls-no-provider` graph without its supported provider fallback
has Reqwest's documented caller-install prerequisite and is not that graph.
This is positive constructor/declaration-mechanism evidence, not whole Hiqlite,
historical 0.14, private M3 ring policy, other configurations, end-to-end TLS or
maintainer acceptance. Row 19 remains `pending M6`; its kind/drop condition,
the nine incomplete generic rows, M6's formal dispositions and M5 (d)'s fleet
acceptance remain unchanged. No public filing, upgrade or patch removal.

**M6 current inventory and row 26 receipt, 2026-10-13.** The current ledgers
contain eleven generic rows: Hiqlite 1, 8, 9, 10, 11, 17, 19 and 26, plus
WAL 1, 2 and 3. Hiqlite 26 was added in `d2c32394d`; the earlier ten-row
inventory is historical. Two rows now have verified accepted mechanisms:
WAL 2 and Hiqlite 26. The same nine combined rows remain pending; partial
Hiqlite 1 / WAL 3 and the H19 constructor boundary are not reclassified.

**Row 28 added, 2026-11-14.** The ledgers now contain twelve generic rows:
Hiqlite 1, 8, 9, 10, 11, 17, 19, 26 and 28, plus WAL 1, 2 and 3. Hiqlite 28
(lease idle Raft client connections instead of dialing per `new_client`) is
`pending M6`, so ten combined rows are pending; the eleven-row inventory above
is historical.

**Hiqlite 32 and WAL 7 added, 2026-11-15.** The ledgers now contain fourteen generic rows:
Hiqlite 1, 8, 9, 10, 11, 17, 19, 26, 28 and 32, plus WAL 1, 2, 3 and 7. Hiqlite 32
and WAL 7 (keep the SQLite writer and the WAL writer alive when a reply's
receiver is gone) are `pending M6`, so twelve combined rows are pending; the
twelve-row inventory above is historical.

**Hiqlite 34 and 35 reconciled, 2026-11-19.** The dead-core teardown repairs
from 2026-11-18 are generic row 34. They stop the SQL writer even if the WAL
shutdown fails, return errors when the writer has stopped and remove failed
snapshot images and journals. The 2026-11-17 listener fix is row 35. It retains
caller-owned listeners through startup without releasing and rebinding their
reserved addresses. Both are pending M6. The ledgers then contained
sixteen generic rows, with fourteen pending and two accepted.

**Rows 41 and 43 added, 2026-12-27.** The ledgers then contained
eighteen generic rows, with sixteen pending and two accepted. Hiqlite 41 keeps the old leader's client
stream until it has answered what it accepted, instead of failing those
requests when another one is forwarded. Hiqlite 43 holds a committed entry that
a node's own storage refuses, instead of recording it as applied.

**Rows 47 and 48 added, 2026-12-31.** The ledgers now contain twenty generic rows,
with eighteen pending and two accepted. Hiqlite 47 lets a retried promotion
finish one that stopped between its joint and uniform entries. Hiqlite 48
proposes only the node being promoted, so a removal that stopped half way does
not get its node's vote back.

[Upstream PR 374](https://github.com/sebadob/hiqlite/pull/374) merged on
2026-10-05 as
[`80a3c2c60c920917d8e7f775557030cf515fe331`](https://github.com/sebadob/hiqlite/commit/80a3c2c60c920917d8e7f775557030cf515fe331).
The [v0.15.2 release](https://github.com/sebadob/hiqlite/releases/tag/v0.15.2)
resolves to `18e3e71be1b40465f82e1f26f17b7d1bfcc6995d`. Its
[accepted-stream helper](https://github.com/sebadob/hiqlite/blob/18e3e71be1b40465f82e1f26f17b7d1bfcc6995d/hiqlite/src/network/tcp_socket.rs)
calls `set_nodelay(true)`; its
[listener source](https://github.com/sebadob/hiqlite/blob/18e3e71be1b40465f82e1f26f17b7d1bfcc6995d/hiqlite/src/start.rs)
wires that helper into both Raft and API, before TLS or through plain-stream
`tap_io`. This matches row 26's generic mechanism; it is not a runtime test or
the local staged-startup policy. The retained source SHA256 values are
`90214c004fbb70bf759b88ddda8f4f1d9a0a3c081fc62d0d3339be7c3b2841a0`
(socket helper, 2,617 B) and
`eac6bd1168af7f34bf97cd1d4741133db0c5ebf46bb7e9dea2dbef7586a68d58`
(listener, 15,382 B). The official PR state, merged diff, tag identity and
released source were read without authentication or public writes.

`HiqlitePatchLedgerCase.test_upstream_disposition_inventory_includes_the_listener_fix`
pins all eleven rows, the two real URLs and the nine pending dispositions.
Its first run failed on the unrecorded row 26 URL. No older reproduction,
denied H8/H9/WAL1 action, provider constructor, dependency build or fleet
measurement was replayed. No public filing, upgrade or patch removal occurred;
M6 and M5 (d)'s separate fleet acceptance remain open.

### 5.8 2026-09-21 implementation boundary

The safe source-only boundary is M1 plus the locally provable portion of M2.
Paul Junod is the named fork owner. The crate remains named `hiqlite`, every
retained patch has a ledger row and drop condition, and the dependency policy
rejects the retired `aws-lc-sys = 0.39.1` plus accidental OpenSSL/native-TLS
stacks. Generic rows say `pending M6` until a real public link exists; a label
is not substituted for external coordination.

The default workspace graph moved from 47 to 43 duplicate-version rows at
base `9deb58a2` versus `5c87d1895`. `s3-simple`, `quinn`, and
`aws-lc-sys = 0.39.1` have no root reverse dependency. The fork's optional
feature matrix reports S3 absent for the empty, `cache`, and `dashboard`
configurations, and present for `backup`, `s3`, `backup,s3`, and `full`.
This removes only the cryptr edge. The `axum-server/tls-rustls` and
`rustls/prefer-post-quantum` routes to the surviving aws-lc version remain
unchanged pending M3's provider proof.

**2026-09-22 correction (sole adversarial review of #432).** The boundary
above was stated for the *workspace* graph and was true of it, but the review
was right that it did not hold for the configuration the fork still
advertises. Every `present` row in that matrix resolved registry `s3-simple`
0.8.0, and with it `quick-xml` 0.39.4 (RUSTSEC-2026-0194, RUSTSEC-2026-0195)
and the `aws-lc-sys` 0.39.1 this branch's own `deny.toml` forbids. §3.4 now
records what replaced the outright deletion: `vendor/s3-simple` is retained
with two dependency-only patches that mirror upstream s3-simple 0.9.0, and
`vendor/hiqlite/Cargo.toml` carries its own `[patch.crates-io]` row so those
patches apply wherever `backup`/`s3` is enabled. Every `present` row now
resolves `quick-xml` 0.41.0 through the path copy,
`cargo tree -i aws-lc-sys@0.39.1` matches no package in that graph, and
`quinn` is gone from it as well. `tests/operations/test_hiqlite_patch_ledger.py`
holds the result against `deny.toml` and the advisory floor.

The remaining milestones are evidence-bound rather than safe assumptions:

- **M0 needs:** cold/warm timings and target size from the named lab runner;
  the source-only compiler VM is not that runner.
- **M2/M6 need:** public upstream issues or pull requests for the nine generic
  ledger rows. No upstream credential or issue authority was available in
  this session.
- **M3 needs:** the installed-provider test and three-voter transport evidence
  before either surviving aws-lc edge can move.
- **M4 needs:** the lab library corpus and both tokenizer backends for exact id
  equivalence.
- **M5 needs:** M0's cost result and M4's equivalence result; no build feature,
  runtime gate, or Developer setting was added speculatively.

*2026-09-24: the M3 and M4 bullets above are superseded — see §3.6, §3.7(a)
and the Execution log.*

## 6. Verification and rollout

Fast lane per PR. M1 and M3 additionally need `make cluster-check`, because
they change what the replicated transport links against; M2 and M5 need the
operations contract suite. Nothing here changes a running binary's
behaviour, so a mixed fleet is not a consideration and rollback is a revert
— except M5, whose Docker image drops the semantic module if the feature
flag is wrong, which is exactly why §3.7(c)'s text contract exists.

Order: M0 → (M1, M2 in either order) → M3 → M4 → M5 → M6. M1 before M3
because M3's duplicate count is measured against M1's result; M4 before M5
because M5 (a) is conditional on it.

## 7. Open questions

1. Who owns the fork? §3.2's table needs a name in its header and this plan
   will not invent one.
2. Upstream status of the 15 + 3 patches — the review's own open question 4,
   still unanswered from code: "are any of the 15 patches in flight
   upstream, and what release is upstream on now (verified 0.14 in
   2026-07)?" M6 answers it by opening them; nothing before M6 depends on
   the answer.
3. §3.6 option C (switch to aws-lc) is listed for completeness and is not
   recommended, because it changes what the process negotiates and
   `install_default_crypto_provider`'s comment records why `ring` was chosen.
   Confirm it stays unrecommended, or it needs its own security review.
4. `vendor/rust_decimal` is patched
   ([Cargo.toml:152](../../Cargo.toml)) and has no `PLURX-PATCH.md` in the
   set the review reads. It should get one under §3.2's format, or the
   reason it does not need one should be written down. Not in scope here;
   flagged.
5. The vendor clippy lane builds the fork with `cache` enabled
   ([Makefile:158](../../Makefile)) while production does not. That is a
   fourth configuration, and by §3.7's own rule it should either be the
   production set or be justified. Whose plan?
6. Whether the `fancy-regex` duplicate (0.18 via candle-transformers, 0.19
   via jsonschema) collapses after M5's backend swap, or whether candle
   pins 0.18 regardless. M5's `cargo tree -d` answers it; if it does not
   collapse, that is one more name on the M0 baseline and not a defect.
   *2026-09-26 (M0):* the lean probe's graph has 34 duplicate rows against
   43, but (b) was declined (§3.7(c)), so the shipped graph stays at 43 and
   the question stays open until candle stops forcing `onig`.

---

## Execution log

**2026-10-13 evidence continuation** (`none:openai:2026-10-13`,
`codex://threads/01a0c165-d718-73a1-93e9-e81380017705`,
`codex/architecture-acceptance-receipts`): root reconciles only the objective
row 26 accepted/released receipt and current inventory above. Original
authors, policies, failures and pending combined rows remain. Independent
review and the current documentation PR gate are separate from public-source
acceptance; no K-08 closure, private-code publication or runtime action.

Executing sessions append one row per milestone PR (see the
[work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) for the
claim protocol). **Model** is the runtime's exact model identifier;
**Session** is the session id or URL; the same two values are commit
trailers `Agent-Model:` / `Agent-Session:` on every commit of the branch.

| Date | Model | Session | Milestone | PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | claim | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | Claimed K-08 from `9deb58a2`; opened the whole-plan draft before implementation. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M0 | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | needs: cold/warm workspace and lean-lane timings plus target size on the normal lab runner; not replaced with source-only VM measurements. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M1 · `a94c71a9e` | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | Root graph no longer contains `s3-simple`, `quinn`, or `aws-lc-sys = 0.39.1`; duplicate rows 47 → 43. All seven optional-feature combinations preserve S3 exactly when `backup`/`s3` requires it. Rust 1.97.1 checks cover the shipped core and optional backup fork configurations. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M2 · `5c87d1895` | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | Named Paul Junod as owner; recorded 16 + 3 patch kinds/drop conditions; added drift contracts and dependency bans. `cargo-deny` 0.20.2 reports bans/licenses green and rejects the base graph's banned 0.39.1 version. Generic upstream URLs remain pending M6. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M3 | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | needs: ring-provider assertion plus three-voter transport evidence. Both surviving aws-lc routes are mapped and deliberately unchanged. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M4 | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | needs: lab library snapshot and exact onig/fancy-regex token-id comparison. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M5 | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | needs: M0 cost and M4 equivalence results. No speculative build/runtime gate was added. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M6 | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | needs: public upstream issue/PR coordination for nine generic bugs; the ledgers expose `pending M6` until real URLs exist. |
| 2026-09-22 | claude-opus-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M1 review fix | [#432](http://forge.lan:3000/noirr/plurx/pulls/432) | Sole-review P1: the advertised `backup`/`s3` graph still resolved registry `s3-simple` 0.8.0, `quick-xml` 0.39.4 and `aws-lc-sys` 0.39.1. Retained `vendor/s3-simple` with the quick-xml 0.41 bump plus removal of its four unreferenced aws-lc/quinn edges, and moved the override into `vendor/hiqlite/Cargo.toml`'s own `[patch.crates-io]`. Fork lock now resolves `quick-xml` 0.41.0 through the path copy, one `aws-lc-sys` (0.42.0), no `quinn`. `ForkBackupGraphPolicyCase` pins it and fails on the pre-fix tree. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | claim | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | Second pass claimed from `0e2c3fd47` on `plan/K-08-2` for the server-side remainder (M3, M4, and what M5 the evidence licenses). |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M3 · `204af802c` | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | §3.6 option A taken. Three routes cut in `vendor/hiqlite/Cargo.toml` (the third, `tokio-rustls` defaults, found at build time); ledger patch 20. `cargo tree -i aws-lc-rs` and `-i aws-lc-sys` match nothing; duplicate rows stay 43 (M1 had already removed the second `aws-lc-sys`); lock 510 → 504 packages. `installed_provider_is_ring`, `rustls_single_provider` and `hiqlite_tls_provider` green; restoring the pre-M3 manifest makes `rustls_single_provider` panic ("rustls could not pick a provider on its own") and `RingOnlyProviderGraphCase` fail on both the lock and the manifest. THIRD-PARTY-NOTICES loses the six rows, `deny.toml` loses `CC0-1.0`. Gate exit codes are in the PR body. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M4 · `f0a3747bd` | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | `tokenizer_backends_agree` (ignored; `PLURX_TEST_MINILM_DIR`): pinned tokenizer has no regex-backed component; 143 fixture inputs / 2094 ids recorded on `onig` in `testdata/tokenizer_corpus.ids`, and a standalone tokenizers 0.22.2 build on `fancy-regex` (no `onig_sys` in its graph) produced byte-identical ids. A changed recorded id fails the test at the first divergence. (a) itself is blocked by `candle-core` 0.11.0's unconditional `tokenizers/onig` (§3.7(a) correction). Optional corroboration, not a gate: the lab-corpus run below. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M5 | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | needs: M0. (a) cannot land (see M4); onig leaves only with (b). (b), (c) and (d) wait on M0's cost numbers per §3.7(c); no speculative feature, gate or setting was added. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M0 | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | needs: the §5.1 GPT prompt run on a fast-lane runner (`gha-media1-general-01`…`04`, labels `self-hosted, Linux, X64, lab, general, high-cpu`) at the PR head; the lab3 build host is not that runner and was under load from concurrent builds. M5 cites the numbers. |
| 2026-09-24 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M6 | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | unchanged: needs public upstream issues/PRs for the generic rows (owner). Patch 20 is `plurx policy` and has no upstream row. |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | review ([comment 4628](http://forge.lan:3000/noirr/plurx/pulls/503#issuecomment-4628)) | [#503](http://forge.lan:3000/noirr/plurx/pulls/503) | Three P2 findings, all taken. (1) The M4 two-backend run had used an uncommitted scratch crate, and the in-tree test's doc comment claimed a comparison it cannot make. The harness is now `tests/workspaces/tokenizer-backends` + `make tokenizer-backends` (§5.5 "As built"), and the programmatic inputs moved to a file both include. It reproduced the result: onig and fancy-regex identical over 143 inputs / 2094 ids, no `onig_sys` in the fancy-regex graph; one changed recorded id makes it exit non-zero. (2) THIRD-PARTY-NOTICES §4 summary and crate counts recomputed from `cargo metadata` (496 after merging main), and the `deny.toml` aws-lc comment rewritten. `LicenseNoticesCase` now holds the summary and every stated count to the full list. (3) `vendor/hiqlite/PLURX-PATCH.md`'s removal rule now separates the eight upstream-retirable rows from the twelve `plurx policy` rows, which only an owner decision retires. `test_the_removal_condition_can_be_met` pins it. The ARCHITECTURE §9 risk row's stale "Sixteen" count was corrected with it. |
| 2026-09-26 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | claim | [#558](http://forge.lan:3000/noirr/plurx/pulls/558) | Third pass claimed from `abb6fe647` on `plan/K-08-3` for M0 and M5 (b)-(d). |
| 2026-09-26 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M0 · runs [3272](http://forge.lan:3000/noirr/plurx/actions/runs/3272), [3278](http://forge.lan:3000/noirr/plurx/actions/runs/3278) | [#558](http://forge.lan:3000/noirr/plurx/pulls/558) | Measured on `gha-media1-general` (host `media1`, 16 CPUs, shared with concurrent fast-lane runs) by the dispatch-only `k08-build-measure.yml`, which has no push, pull_request or schedule trigger and is not a required check. Shipped: 43 duplicate rows, cold workspace check 110.7 s / 102.6 s, warm 0.9 s / 0.2 s, plurxd check 82.4 s / 103.1 s, 836M; `CARGO_BUILD_JOBS=1` 318.4 s. The candle/tokenizers subtree is 8.7% of summed unit time and off the critical path. Table in §5.1. |
| 2026-09-26 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M5 (d) · `65334fed8` | [#558](http://forge.lan:3000/noirr/plurx/pulls/558) | `on_embed_pool`: inference runs on two named `plurx-embed` threads through `install`; the global pool is never built. `inference_runs_on_its_own_bounded_pool` passes, and fails with the pool bypassed (`current_num_threads()` is not 2). `embed_thread_scaling`: 45.5 / 37.0 / 34.8 / 34.7 / 36.1 ms per text at 1 / 2 / 4 / 8 / 16 threads. `rg build_global crates/` is empty. Fleet check: the (d) GPT prompt in §5.6. |
| 2026-09-26 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M5 (b), (c) | [#558](http://forge.lan:3000/noirr/plurx/pulls/558) | Declined on M0's numbers (§3.7(c) decision): cold workspace check 102.6 s shipped vs 101.6 s lean, warm-cache plurxd rebuild 82.1 s vs 85.9 s, and (c)'s required second check would make the lane do more work, not less. Lean probe `73acf4feb` was measurement only; its branch is deleted. `onig` stays until candle stops forcing it. |
| 2026-09-26 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M6 | [#558](http://forge.lan:3000/noirr/plurx/pulls/558) | Unchanged: needs public upstream issues/PRs for the generic rows (owner). |
| 2026-09-27 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | review ([comment 5513](http://forge.lan:3000/noirr/plurx/pulls/558#issuecomment-5513)) | [#558](http://forge.lan:3000/noirr/plurx/pulls/558) | One P2, taken. The M5 (d) row's thread-scaling numbers were measured at opt-level 3 applied outside the tree, and a plain run of the committed test (opt-level 0) gives 802 / 360 / 225 / 166 / 129 ms per text, which argues for more threads. The exact command (`--config 'profile.dev.package."*".opt-level=3'`) is now in the test's doc comment and ignore reason and in §3.7(d), and it was rerun that way four times on the merged head: two threads keep 74% to 86% of the best throughput, not 94%. `EMBED_THREADS = 2` is now described as a chosen CPU bound whose cost is measured (3.5 to 6 ms per text), not a near-optimum. No code behaviour changed. |
| 2026-09-30 | gpt-6.1-sol | agent:/root/k08_upstream_receipt_sol61 | M6 accepted-mechanism receipt | [#642](http://forge.lan:3000/noirr/plurx/pulls/642) | Claim checkpoint `2e01577d4` from exact effort base `b952246a97375909b396e0ef4588a8d138578286`. WAL 2 links accepted upstream PR 357 and released source; stronger local durability and all drop conditions remain. Ten generic rows reconcile to one verified accepted mechanism and nine pending exact matches/submissions. No upstream reproduction, public write, upgrade, patch removal or fleet acceptance. Original authors/history retained; root coordinator manages the sole independent review and exact-current Effort gate/integration. |
| 2026-10-03 | gpt-6.1-sol | agent:/root/union_independent_review_sol61 | M6 evidence-only preparation | not submitted | Isolated source branch from current effort `74b73a9b1f24537a6f96b36f61467f85a6edb9ae`; §5.7 and two ledger receipts record accepted partial Hiqlite 1 / WAL 3 fixes and correct the unexecuted Hiqlite 17 extraction oracle without changing backup↔S3. All counts, pending rows, kinds, drop conditions and earlier receipts remain. No Rust, compiler, test, runtime, AUTO, public submission, upgrade or patch removal; independent review and exact-source documentation checks remain unexecuted. |
| 2026-10-08 | gpt-6.1-sol | agent:/root/remaining_requirements_audit_sol61 | H19 constructor mechanism | not submitted | One source-included public `18e3e71b` constructor on the ordinary provider feature projection returned without application provider installation; exact lock/graph/binary and both separate setup outcomes retained in §5.7. No replay of prior version successes or controls, whole-Hiqlite/0.14/private M3 qualification, public submission, upgrade, removal or M6 completion. Source handoff goes to the authorized batch coordinator; this author does not commit, publish or merge. |

M4 lab-corpus corroboration (optional; the structural result already covers
every input):

```text
GPT prompt (fleet): On media1, list every library section through the
Plex-compatible API (GET /library/sections, then /library/sections/<id>/all
with an admin X-Plex-Token), and write the non-empty `title`, `summary` and
`tagline` attribute values of every item, one per line with embedded newlines
replaced by spaces, to a UTF-8 file. Copy it to lab3 as
~/work/k08-library-corpus.txt and report its line count. Nothing else.
```

Then, from a checkout on lab3:
`make tokenizer-backends PLURX_TEST_MINILM_DIR=<dir holding the pinned tokenizer.json> PLURX_TEST_TOKENIZER_CORPUS=$HOME/work/k08-library-corpus.txt`.
It runs both backends over the fixture plus that file and exits non-zero on
any divergence. (The 2026-09-24 M4 run used an uncommitted scratch crate,
`~/work/k08-tokcmp`, which no longer exists; the committed harness replaces
it.)
