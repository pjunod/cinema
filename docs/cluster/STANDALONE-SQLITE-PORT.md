# Standalone SQLite — port onto the cluster facade

**Status:** built · The native default and cluster build both have compile
checks. The effort holds the promotion gate and warm rebuild evidence.
**Effort:** `E-0E89B1BBA5`, superseding [PR #1397](http://forge.lan:3000/noirr/plurx/pulls/1397).
**Integration branch:** `effort/standalone-sqlite-v2`, cut from main `957e0cd8b`.

## 1. Goal and scope

An unclustered install refused playback with "this node has lost quorum
serving authority" because standalone ran a one-voter Hiqlite/Raft database
unconditionally. Paul's direction (2026-11-04/07): standalone is genuinely
SQLite-only, Raft and quorum checks belong only to an explicitly configured
cluster, cluster code stays separable, the default standalone build carries no
Hiqlite, Hiqlite-WAL or OpenRaft, and build time is measured before and after.

**Out of scope (Paul, 2026-11-29):** converting existing single-node Hiqlite
data. Only two standalone installs exist and they hold test libraries. A
standalone build checks for a completed activation and matching private
one-voter membership. It checks the committed roster in a scratch copy of the
closed state machine and its WAL. It records the files to move before retiring the root
intact into `retired-cluster-<millis>/`. On interruption, the next standalone
boot finishes those moves before opening a fresh native database. The
replicated image and its rollback database stay unopened. A standalone build
refuses explicit cluster configuration and preserves admitted or ambiguous
legacy roots. Also out of scope: physical extraction of cluster crates.

### Storage choices when upgrading

Source installs build the SQLite-only daemon unless the installation is
configured for a cluster or already holds cluster storage (§3 Cargo); pass
`--variant cluster` to `deploy/install` (`-Variant cluster` on Windows) or set
`PLURXD_VARIANT=cluster` to choose it yourself; `make docker-up` decides the
same way for the container it builds. Release packages and published images
include cluster support. On an unconfigured installation,
they open native SQLite unless existing storage has cluster admission. If the daemon identifies a legacy private voter, it logs the old
data path and the retirement path, and starts with an empty native library.
Take a backup before upgrading if you need the existing library or its history.

A private legacy voter must have loopback Raft and API addresses. A concrete
network address could come from an old HTTP bind or explicit cluster intent.
The daemon preserves either case as clustered storage. It also refuses to
retire a voter with unverified or unsettled physical resource custody. To
reconcile it, start the cluster-enabled daemon against the same data
directory with `cluster.advertise_host` set to the old voter's loopback
host, such as `127.0.0.1`. Stop the daemon after custody is reconciled and
remove the temporary cluster setting to retry the standalone upgrade.

Allow free space for a copy of the closed replica and its WAL in the data
directory. The inspection reads that copy and leaves the old databases
untouched. An abrupt termination can leave an inspection directory named
`.legacy-authority-*` or `.legacy-custody-*`. With the daemon stopped, verify
that it is an abandoned inspection copy before reclaiming its space.

Use a separate data directory when setting up a cluster after running native
SQLite. A native manifest, unfinished native adoption, or bound database
makes that directory the native installation's authority. Setting cluster
options on that path refuses startup. Native backup and restore preserve
the standalone installation. Moving its data into a cluster requires a
migration tool that this release does not provide.

## 2. Why a port, not a merge

The Codex candidate (`codex/standalone-qualification-repairs` @ `b5d8e9ec1`,
base main `3b93c250a`) predates the cluster facade. It made `MembershipManager`
optional and added about 1,100 `cfg(feature = "cluster")` sites across 77
daemon files. Main has since routed every cluster question through
`state.cluster` (census `CEILING = 0`). Merging main into the candidate
conflicted in 120 files (621 hunks) and would keep a seam main has replaced.
The port carries the candidate's self-contained storage code nearly verbatim
and redoes the daemon wiring at the facade.

## 3. Design

- **Storage (plurx-core `storage/`).** Native directory lock, stable
  `node.id`, storage-mode manifest and durable publication barriers. No
  replication dependency.
- **Native backup and restore (`storage/backup.rs`, slice 1b).** A backup is
  an online SQLite image plus node id, credential key, manifest and checksum
  inventory, published only when complete. Restore is offline, into an empty
  or config-only data directory, journaled in `storage-transition.json`
  (which native startup refuses to bypass) and resumable step by step. The
  staged image gets a new storage generation in the same transaction as the
  sharing fence (`store::sharing::fence_restored_sharing_within`): sharing is
  disabled, exports revoked, invitations cancelled, imports disabled,
  delivery grants revoked, the sharing identity cleared and any purpose keys
  archived under their old identity, because a backup can predate a
  revocation. Ingress custody is kept verbatim. Path remapping, which the
  cluster restore offers, is not part of the native restore.
- **Sharing on native storage.** Receiver custody uses the local Store without
  a membership proof. Native Source startup installs the Source schema and
  purpose keys under the directory lock. The local authority row binds the
  node, accepted-driver registry boot, purpose master fingerprint and storage
  generation. Source mutations and the purpose-key factory recheck that row
  inside their committing transactions. Restore publishes a new storage
  generation and leaves sharing disabled. The next native boot renews the
  authority and installs fresh active keys while preserving archived keys.
  Historical custody and reservations remain in the image. Live Source
  capacity follows the current sharing identity.
  Replicated operations continue to use Raft observations. The Local facade
  exposes Source authority when composed with native storage. Store selection
  in slice 3 connects that path to daemon startup.
- **Facade backends (plurxd `cluster.rs`).** `Cluster` gains a `Local` backend
  and a `Raft` backend. `Local` always answers local serving authority, role
  `Standalone`, no peers; a peer call is local or refused. Every
  `ServingFence`, `MembershipManager`, replication and `hiqlite::` field moves
  into the `Raft` arm behind `cfg(feature = "cluster")`. The census stays at
  zero and additionally forbids cluster-mechanism types outside the backend.
- **Store selection (plurxd bootstrap).** A daemon with default cluster
  settings opens native SQLite. A custom credential-key path works with both
  backends. Explicit cluster settings or durable cluster admission select
  `SelectedStore`, including its interrupted-activation SQLite recovery
  path. Standalone builds reject explicit cluster configuration before
  creating storage directories. Startup holds the same directory lock from
  backend selection through shutdown. The native backup provider uses the
  running SQLite Store, and the existing restore command recognizes native
  archives by their manifest.
- **Cargo.** `cargo build --locked -p plurxd` builds standalone, and that is
  the default for every install path: cluster support is compiled in only for
  an installation that is configured for a cluster (E-1E278B9432, owner
  direction 2026-12-18). `scripts/plurxd-variant` decides, read-only and
  before the build exists, from the same signals the daemon uses at startup:
  the `PLURXD_VARIANT` override, `[cluster]` settings in plurx.toml or
  `PLURX_CLUSTER_*` in the daemon's environment, and the data directory's
  `storage-mode.json`. A data directory with legacy Hiqlite state and no
  manifest, or one it cannot read, selects cluster, because only the daemon
  can tell an admitted voter from a private single node it may retire. The
  source installers (`deploy/install`, `deploy/install.ps1`,
  `scripts/install-linux-source-runtime`, `scripts/build-macos-source-runtime`)
  follow it, and so does `make docker-up` (`--compose`), which passes the
  answer to the Dockerfile's `PLURXD_VARIANT` build argument. A standalone
  image carries no `plurx-cluster-check`; the `tv.plurx.plurxd-variant`
  label names the variant and `scripts/shared-image` keys shared builds by
  it. The point is compile cost: builds that recur skip the cluster graph.
  A release is compiled once per version, so fleet images
  (`scripts/registry-push`) and Linux/macOS/Windows release packages
  (`validation/release_dockerfile.py` `RELEASE_VARIANT`) stay one full
  cluster-capable build that serves every installation and every in-app
  update; a second release variant would double release compiles and split
  the signed update cohort (owner decision 2026-12-18). Cluster builds also choose native SQLite for
  unconfigured roots without cluster admission. A standalone build given
  cluster configuration refuses to start (`CLUSTER_BUILD_REQUIRED`) rather
  than opening the wrong store. The effort and promotion gates compile both
  daemon modes.
  `make standalone-graph-check` checks the default normal and build edges
  of the daemon, controller and tray across all targets. Each graph must omit
  `hiqlite`, `hiqlite-wal` and `openraft`.
- **Test entry points.** `cargo test --locked -p plurxd --test standalone_startup`
  launches the default executable on disposable storage. It scans H.264
  media, serves a direct start and records the start with local authority.
  `make unit` selects the cluster feature for the existing replicated
  fixtures and their SQLite counterparts.

**Where `cfg(feature = "cluster")` may appear:** `cluster.rs` and its
children, store selection in `main.rs`/`state.rs`, plurx-core
`cluster::migration` and `store/hiqlite*`, and `Cargo.toml`. Value types that
handlers need from Hiqlite are re-exported from plurx-core rather than gated in
handlers.

## 4. Slices

Tasks merge into the effort branch after a green `Effort development gate`.

| Slice | Content | Files owned |
|---|---|---|
| 1 | Native storage layer, SQLite connection lifecycle, schema v145, legacy root move-aside | `plurx-core/src/storage/`, `plurx-core/src/store/sqlite/`, `plurx-core/src/lib.rs`, `plurx-core/Cargo.toml` |
| 1b | Native backup/restore with the restore sharing fence; establishes what sharing needs on native storage | `plurx-core/src/storage/backup*`, `plurx-core/src/store/sharing_*`, `plurx-core/src/sharing_source_sessions.rs` |
| 1c | Local Source authority and native Source schema (see §3) | `plurx-core/src/sharing_source_sessions.rs`, `plurx-core/src/store/sharing_*`, `plurx-core/src/store/sqlite/native_*`; facade hand-out in `plurxd/src/cluster.rs` after slice 2 |
| 2 | Facade `Local`/`Raft` backends; census rule for backend-only types | `plurxd/src/cluster.rs`, `plurxd/src/cluster/` |
| 3 | Store selection and bootstrap; cluster-config refusal; remaining direct `hiqlite::` users | `plurxd/src/main.rs`, `plurxd/src/state.rs`, `plurxd/src/startup*.rs`, files still naming `hiqlite::` |
| 4 | Cargo feature flip, both-feature CI, zero-Hiqlite graph check, before/after build measurement | `Cargo.toml` files, `.github/workflows/`, `scripts/build-measure/` |
| 5 | Freeze, merge main, regenerate formal mappings, promotion PR and qualification | effort branch |

Each slice runs its focused regression and the affected compile checks
through the compile VM. The original symptom's regression is a standalone
daemon that serves a real playback start with no cluster configuration.

## 5. Measurement

The before reading is current main with the frozen protocol carried from the
candidate (`cargo build --locked --offline -p plurxd --timings -j4`, Rust
1.97.1, dev debug 2, four CPUs, zero swap; three samples each for no-op,
embedded asset, daemon leaf and shared API edits). The after reading is the
final promoted source on the same host. No cold, release or macOS gain is
claimed from this comparison.
