# Standalone SQLite — port onto the cluster facade

**Status:** open — slices 1 and 2 merged. Slice 1b is in verification.
**Owner:** Claude (Opus 5.5), effort `E-0E89B1BBA5`, taking over the Codex effort
behind [PR #1397](http://forge.lan:3000/noirr/plurx/pulls/1397).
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
standalone build that finds such a root moves it aside intact into
`retired-cluster-<millis>/` and starts empty native storage; nothing is
opened, rewritten or deleted. A standalone build given cluster configuration
refuses to start. Also out of scope: physical extraction of cluster crates.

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
- **Sharing on native storage (slice 1b finding).** Receiver sharing works on
  `SqliteStore` today: catalogue, locator and progress reads go through
  `sharing::Backend`, and `register_receiver_ingress` takes no membership
  proof when the store is not replicated, so the facade's `Local` backend
  answers `ReceiverMembers::observe` with `None`. Source sharing does not:
  `SourceAdmissionMembers` and `PurposeKeyMembers` are Raft membership
  observations, purpose keys are installed only by the cluster coordinator,
  and the Source schema guard DDL comes from the Hiqlite fork. A standalone
  install therefore cannot be a sharing Source until slice 1c, which is a
  **known regression against today's single-node installs** and blocks
  promotion unless Paul accepts it. Source sharing does not need a cluster;
  it was not ported in 1b because its authority has to be designed against
  main's guards rather than copied from the candidate.
- **Local Source authority (slice 1c).** Native open, under the directory
  lock, writes one row naming this boot and the purpose master fingerprint.
  Every Source write and purpose-key installation adds a guard that this row
  still names its boot and master, which fences a restored or replaced image
  and a key change. A core `SourceAuthority` enum (`Replicated` under the
  cluster feature, `Local` always) is dispatched in the store, the native
  schema creates the Source tables directly with a core-owned copy of the
  dispatch-guard DDL, and the facade's `Local` backend hands the authority
  out from `SourceMembers::observe`.
- **Facade backends (plurxd `cluster.rs`).** `Cluster` gains a `Local` backend
  and a `Raft` backend. `Local` always answers local serving authority, role
  `Standalone`, no peers; a peer call is local or refused. Every
  `ServingFence`, `MembershipManager`, replication and `hiqlite::` field moves
  into the `Raft` arm behind `cfg(feature = "cluster")`. The census stays at
  zero and additionally forbids cluster-mechanism types outside the backend.
- **Store selection (plurxd bootstrap).** Standalone opens the native store;
  a configured cluster opens `SelectedStore`. The decision is made once,
  before producers and listeners exist.
- **Cargo.** plurxd `default = []`, `cluster = ["plurx-core/hiqlite-store",
  "dep:hiqlite", "dep:hiqlite-wal"]`. CI builds both. A check proves the
  default normal/build graph names no `hiqlite`, `hiqlite-wal` or `openraft`.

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
