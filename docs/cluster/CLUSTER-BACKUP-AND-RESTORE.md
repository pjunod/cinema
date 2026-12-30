# Cluster backup and restore — one consistent cut, restored somewhere else first

**Status:** in progress · **Executes:** §2.3, S4, F-sc-4,
F-build-ops-codehealth-2 (the brief's "F-build-2") from
[ARCHITECTURE-REVIEW-2026-09-20.md](../reviews/ARCHITECTURE-REVIEW-2026-09-20.md)
· **Written:** 2026-09-20 against `main` @ `88a3957a`

**Board:** row on the [work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) — claim there before starting; record model and session id there and in the Execution log below.

Read [OPERATIONS.md](../OPERATIONS.md) "Rolling back a deploy" first (it is
the gap this closes), then §2 here for what the tree already gives you, then
execute §5 as logical milestones in the one whole-plan draft PR required by
the work board. The deliverable is
the procedure, not the mechanism: a backup nobody has restored is a file. If a
step seems to require copying Raft log or snapshot directories between nodes,
inventing a force-new-cluster command around them, or restoring straight onto
the production data directory, stop and flag it — every one of those is a
listed non-goal (§4).

**Correction to the review:** four things the review states about the
vendored `backup` feature are not what the tree does.

1. `backup` cannot be enabled without `s3` today. The feature graph is
   `backup = ["dep:cron", "s3", "sqlite"]` and `s3 = ["backup"]`
   ([Cargo.toml:48-50, 97](../../vendor/hiqlite/Cargo.toml)), and
   [backup.rs:298-304, 319](../../vendor/hiqlite/src/backup.rs) reads
   `node_config.s3_config`, a field that only exists under
   `#[cfg(feature = "s3")]` ([config.rs:135-136](../../vendor/hiqlite/src/config.rs)).
   Deleting the `cryptr features = ["s3"]` edge at line 190-192 is necessary
   but not sufficient; three `cfg` gates in `backup.rs` and the `backup`
   feature list itself must change too (§5.1).
2. `QueryWrite::Backup` is `#[cfg(feature = "backup")]` *inside the
   replicated enum*
   ([state_machine.rs:202-211](../../vendor/hiqlite/src/store/state_machine/sqlite/state_machine.rs)).
   Turning the feature on moves `RTT` from discriminant 5 to 6 in every
   serialized log entry. A rolling deploy with the feature half-enabled would
   mis-decode `RTT` entries — the entry `trigger_db_snapshot` and the vendored
   restore path both write. The variant must be un-gated before any binary
   with the feature reaches a voter.
3. `Client::backup()` is a *replicated* entry
   ([client/backup.rs:36-56](../../vendor/hiqlite/src/client/backup.rs)):
   every voter's writer thread runs an in-place `VACUUM` and then
   `VACUUM main INTO` ([writer.rs:621-687](../../vendor/hiqlite/src/store/state_machine/sqlite/writer.rs)),
   with apply queued behind it on every node at once. That is S2's stall,
   cluster-wide, twice. The review's "enable the vendored `backup` feature as
   the mechanism" is therefore narrowed here: the artefact is built from one
   node's Raft snapshot (§3.1), which the writer already produces at one
   logical cut, and the vendored feature is not required by any milestone.
4. The tree already has the portable-image builder the review asks for:
   `snapshot_hiqlite_state_machine`
   ([migration.rs:1342-1368](../../crates/plurx-core/src/cluster/migration.rs))
   copies the state machine with the rusqlite `Backup` API, deletes
   `_metadata`, checkpoints and canonicalizes the journal, and
   `verify_state_machine_snapshot_identity` (`:1371-1402`) checks
   `settings.instance.id`. The single-voter readdress path builds a one-voter
   Raft around exactly such an image. Restore reuses that path rather than
   writing a second one. *(Corrected 2026-10-11, drill F4: restore reused the
   directory build but not the readdress path's join snapshot, so a restored
   voter's new Raft log — which cannot replay the image — was all a joiner was
   sent, and joiners became voters with an empty database. The first boot of
   a restored sole voter now publishes a snapshot covering the image, with
   the log beneath it purged, before it serves (`materialize_join_snapshot`
   in migration.rs, shared with readdress), and join-token issue and redeem
   answer `restored_image_not_transferable` while a node with a restore
   generation still has an unpurged log.)*

## 1. Objective

An operator with three dead disks, one surviving disk, or a data directory
that a migration hotfix has just wedged can get the household back: users,
tokens, API keys, settings, libraries and files, watch and reading state, DVR
schedules and recordings metadata, library channels, Trakt links, and the
credential key that unseals them — from an artefact that lives on a different
machine, restored first onto an isolated instance, then promoted, with the
old cluster unable to come back by accident. Measured, not asserted: RPO and
RTO recorded from a drill on realistic data.

## 2. Contract today

Re-verify every line and path below at build time.

### 2.1 What a Raft snapshot is, and why it is one logical cut

The state-machine writer is a single thread consuming a `flume::bounded(1)`
channel ([writer.rs:143](../../vendor/hiqlite/src/store/state_machine/sqlite/writer.rs)).
Apply sends one request per entry and awaits it
([state_machine.rs:1131-1146, 1256-1270](../../vendor/hiqlite/src/store/state_machine/sqlite/state_machine.rs)).
A snapshot request runs on that same thread:

```rust
// vendor/hiqlite/src/store/state_machine/sqlite/writer.rs:503-536
WriterRequest::Snapshot(SnapshotRequest { snapshot_id, path, ack }) => {
    sm_data.last_snapshot_id = Some(snapshot_id.to_string());
    persist_metadata(&conn, &sm_data).expect("Metadata persist to never fail");
    match create_snapshot(&conn, path) {            // VACUUM main INTO '{path}'
        Ok(_) => { /* PRAGMA optimize */ ack.send(Ok(SnapshotResponse { meta: sm_data.clone() })) }
        Err(err) => ack.send(Err(StorageError::IO { .. })),
    }
}
```

`sm_data` holds `last_applied_log_id` and `last_membership`; `persist_metadata`
writes them into the `_metadata` table *inside* the database immediately
before the copy, and nothing applies while the copy runs. The image, the
`_metadata` row inside it, and the `SnapshotMeta` the builder returns
([snapshot_builder.rs:101-120](../../vendor/hiqlite/src/store/state_machine/sqlite/snapshot_builder.rs))
therefore agree by construction. That is the property assessment correction
4 requires, and it is why the backup artefact is derived from a snapshot and
not from a read-pool `VACUUM INTO` (which would be an off-writer cut, S2's
open design question — see
[RAFT-SNAPSHOT-CADENCE-AND-CONSISTENT-CUT.md](RAFT-SNAPSHOT-CADENCE-AND-CONSISTENT-CUT.md)).

The published file is `<data_dir>/hiqlite/state_machine/snapshots/<uuid>`,
named by the `current` pointer file
([snapshot_builder.rs:20-24](../../vendor/hiqlite/src/store/state_machine/sqlite/snapshot_builder.rs)).
A local trigger already exists:

```rust
// vendor/hiqlite/src/client/mgmt.rs:160-173 (plurx patch)
pub async fn trigger_db_snapshot(&self) -> Result<u64, Error> {
    let state = self.inner.state.as_ref().ok_or_else(|| Error::Connect(
        "database snapshot trigger requires a local node client".to_owned()))?;
    let applied = state.raft_db.raft.client_write(QueryWrite::RTT).await?.log_id.index;
    state.raft_db.raft.trigger().snapshot().await?;
    Ok(applied)
}
```

It writes one `RTT` entry (so the cut is at or after `applied`) and builds
locally. `SelectedStore.local_client` ([migration.rs:230](../../crates/plurx-core/src/cluster/migration.rs))
is that local client.

### 2.2 Identity and key material on disk

| File (under `storage.data_dir`) | Owner | Restore treatment |
|---|---|---|
| `hiqlite/state_machine/db/plurx.db` | replicated state machine | restored from the image |
| `hiqlite/activation.json` | `ActivationMarker` (`migration.rs:162-179`): `cluster_id`, `replicated_schema_version`, `admitted_role`, table digests | rewritten from the manifest |
| `hiqlite-activated.json` | breadcrumb (`migration.rs:194-207`) | rewritten |
| `node.id` | node identity (`cluster.rs:100-140`) | **new** — the restored voter is a new node |
| `membership.json` | `LocalMembership` (`membership.rs:1318-1330`) | **new** single-voter record |
| `secret_raft`, `secret_api`, `activity_http_signing_key` | hiqlite auth and peer signing (`migration.rs:74-78`) | **new** — this is the fence (§3.4) |
| `credentials.key` | `secrets::CREDENTIAL_KEY_FILENAME` (`secrets.rs:38`); unseals Trakt rows | restored from the archive, or supplied |
| `hiqlite/telemetry.db` | node-local playback telemetry | not restored |
| `hiqlite/logs/`, `hiqlite/state_machine/snapshots/` | Raft log and snapshots | **never copied**; rebuilt around the image |
| `plurx.db`, `migration/` | frozen pre-activation source | left alone; irrelevant after restore |

`cluster_id` is `settings.instance.id` inside the database
(`ClusterIdentity`, [cluster.rs:33-44](../../crates/plurx-core/src/cluster.rs));
clients key saved servers on `instance_id` from `/api/v1/server`, and
`shared_cache_id` is combined with it. It is **kept** on restore. Fencing is
done with the secrets, not by minting a new instance id (§3.4).

The credential key is opened through a census of sealed rows
([cluster.rs:97-121](../../crates/plurx-core/src/cluster.rs)): a database with
sealed Trakt rows and a key file whose id does not match refuses to start
and names the key it wants. Restore inherits that refusal for free.

### 2.3 What is derived, node-local, or dead after a restore

| State | Where | After restore |
|---|---|---|
| `items_fts`, `classification_fts` | inside the image; derived (`hiqlite_catalog.rs:1-5`) | ride along; `rebuild_search_index` if the integrity check flags them |
| `transcode_cache_recipes/locations`, `offline_packages`, fragment-index heads | replicated rows naming `node_id`s | rows for node ids not in the new cluster are tombstoned by the existing node-removal reconciliation; bytes are gone with the nodes |
| `media_sessions*`, `job_leases`, `cluster_operation_leases`, `cluster_node_*` | replicated wall-clock coordination | truncated at restore — they describe a dead cluster's leases |
| `cluster_nodes` | membership projection | every old row tombstoned (`removed_at`); the new voter heartbeats itself in |
| DVR recording files, cache/offline bytes, subtitle cache | node-local under `cache_dir`, `dvr.root` | not in the artefact; recording rows keep their paths and are remapped with media roots |
| library `root_fingerprint` | replicated | reset for every library whose paths were remapped (operator-verified replacement, `store/mod.rs:2874-2876`) |

### 2.4 Media roots

`libraries.paths` is a JSON array of absolute roots; `files.path` is absolute
and `UNIQUE` (`sqlite/mod.rs:112-131`); DVR recording rows carry absolute
paths under `dvr.root`. A host that mounts the same NAS at a different prefix
needs all three rewritten before the first scan, or the vanished-file pass
sees an empty root — which the fingerprint guard refuses, but only after the
operator has a confusing failure instead of a restore.

### 2.5 Leader-singleton jobs and metrics

`acquire_cluster_job` ([job_lease.rs:261-290](../../crates/plurxd-base/src/job_lease.rs))
gates on `may_run_cluster_jobs` (a learner never wins) and takes a 90 s lease
renewed every 30 s. Every cluster-wide resource is enumerated in
`CLUSTER_SINGLETON_RESOURCES` ([state.rs:10282-10288](../../crates/plurxd/src/state.rs));
adding one without listing it fails that test. `/metrics` already renders
`plurx_raft_snapshot_seconds{operation,outcome}` and
`plurx_store_operation_seconds{class,outcome}`
([system.rs:4761-4782](../../crates/plurxd/src/http/system.rs)).

## 3. Change

### 3.1 The artefact

A directory, not a single file, so the key can carry its own mode:

```text
plurx-backup-<UTC yyyymmddThhmmssZ>-<cluster_id[..12]>/     mode 0700
├── manifest.json        schema_version=1, cluster_id, node_id that built it,
│                        built_at_unix_ms, binary version::LONG,
│                        replicated_schema_version (from activation.json),
│                        raft_cut { term, index, membership voters/learners },
│                        image_sha256, image_bytes, integrity_check="ok",
│                        table_counts {users, tokens, libraries, items, files,
│                          watch_state, dvr_schedules, library_channels},
│                        credential_key_id (or null)
├── plurx.db             portable image: `_metadata` deleted, journal DELETE,
│                        checkpointed — byte-identical treatment to
│                        snapshot_hiqlite_state_machine
├── credentials.key      mode 0600, copied verbatim (absent when the node has
│                        no key, which the manifest says)
└── SHA256SUMS
```

Build sequence, run by the node holding the `backup:cluster` job lease:

1. Refuse unless `may_run_cluster_jobs()` and this node's
   `apply_lag_entries == 0` from the passive Raft metrics (a lagging image
   is a worse RPO than waiting one tick).
2. Anchor the cut: `applied` is the log index of one no-op write sent
   through the forwarding write path (`execute_acked`), which the leader
   commits whichever voter holds the lease. `trigger_db_snapshot`'s `RTT`
   anchor is leader-only, so a follower holding the lease could not build
   (CLUSTER-DRILLS-2026-10-11 F1).
3. Wait until this replica has applied through `applied`, trigger only its
   own snapshot (`trigger_local_db_snapshot`), and poll
   `metrics_db().snapshot` until `last_log_id.index >= applied`. Every step
   spends the one original budget.
4. Read `snapshots/current`, **open the named file immediately** and copy
   from the open descriptor — `snapshots_cleanup` may unlink a superseded
   snapshot while the copy runs; an open fd survives that on Linux.
5. In the staging copy (`<data_dir>/backups/staging/`): read `_metadata`,
   decode `StateMachineData`, require `last_applied_log_id.index >= applied`,
   record term/index/membership into the manifest, then `DELETE FROM
   _metadata`, `PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE`,
   `PRAGMA integrity_check` (must be exactly `ok`), `fsync`.
6. Copy `credentials.key`, write `manifest.json` and `SHA256SUMS`, `fsync`
   the directory, then `rename` into the destination (same filesystem) or
   stream to it and verify the sums after the write when it is a mount.
7. Set `plurx_backup_last_success_seconds` and prune to `backup.keep`.

The snapshot this triggers is a real snapshot: it resets the node's
`logs_until_snapshot` clock and purges log up to it. Once a night on one node
that is the intended cost; it is why the job is a singleton and why S2's
cadence work measures with this job enabled.

### 3.2 Settings and readiness (no in-code gate)

Three replicated settings under Settings → Developer, all advisory-listed,
none blocking anything else:

| Key | Meaning | Default |
|---|---|---|
| `backup.destination` | absolute directory the artefact is written to | empty = the job does not run |
| `backup.schedule_utc` | `HH:MM` once a day, UTC | `02:30` |
| `backup.keep` | artefacts retained at the destination | `14` |

Readiness list entries (advisory): destination exists and is writable by the
daemon; destination `statvfs` fsid differs from `data_dir`'s (off-node or at
least off-disk — a copy beside the same three disks does not cover site
loss); free space ≥ 2 × current image size; last success age < 26 h.

### 3.3 CLI

- `plurxd cluster backup --server … --token-file … [--output DIR]` — asks the
  running voter to build one artefact now, through the same job lease, and
  prints the manifest. Admin route `POST /api/v1/cluster/backups`.
- `plurxd restore --archive DIR --data-dir NEW_DIR [--remap OLD=NEW]...
  [--credential-key FILE] [--advertise-host H]` — **offline**, refuses if the
  daemon lock is held or `NEW_DIR/hiqlite` exists. Verifies sums and
  `integrity_check`, applies remaps, then builds the one-voter directory
  exactly as the readdress path does: image → `state_machine/db/plurx.db`,
  new `node.id`, new `membership.json` (voter, bootstrap = itself), new
  `secret_raft`/`secret_api`/`activity_http_signing_key`, `activation.json`
  from the manifest, `hiqlite-activated.json`. Prints what it minted and what
  the operator must now retire.
- `plurxd restore --verify --archive DIR` — sums + integrity + key/census
  agreement, no writes.

### 3.4 Fencing the old cluster

The new voter has new `secret_raft`/`secret_api`, so no surviving old voter
can replicate with it or be admitted by it, and every old `membership.json`
names peers that no longer answer with the same secret. That is the
mechanical fence. The procedural fence is written into the runbook and
enforced by the restore command's output: before clients are pointed at the
restored instance, every surviving old node is stopped and rejoins like any
new node from a new data directory: one created empty and owned by the
service user, holding only a copy of `plurx.toml`, put at the configured path
while the old directory is moved aside as a retired copy, with a fresh join
token where `join_token_file` points (docs/OPERATIONS.md "Backing up and
restoring an activated cluster" has the six steps). *(Corrected 2026-10-11,
drill F3: this said to rename only `hiqlite/` to `hiqlite.retired-<UTC>`.
Startup refuses that directory — `hiqlite-activated.json` without `hiqlite/`
is the "already activated, refusing to re-import" case — before it reads
`join_token_file`, and a join refuses a directory that still holds
`plurx.db`. Moving the whole directory aside without carrying `plurx.toml`
over does not work either: production keeps the configuration inside the
data directory, and Docker recreates a missing bind source owned by root.)* `restore` additionally binds one parameter,
`settings.cluster.restore_generation = <built_at_unix_ms>`, into the image
before activation so the Cluster page can say "restored from
2026-09-20T02:30Z artefact" and a support bundle can prove which lineage a
node is on.

### 3.5 Remapping

`--remap /srv/media=/mnt/nas/media` rewrites, in one transaction on the
staged image, `files.path` (prefix match on a path boundary), each element
of `libraries.paths`, and DVR recording paths, then resets
`root_fingerprint` for every library touched. A remap that would make two
`files.path` values collide aborts with both paths named. The command
prints counts per table.

### 3.6 Order of restore, always

Isolated instance first — a lab node or the container drill with a fresh
`data_dir` and a loopback bind — log in with a restored admin token, open
Home, open a title's detail page, check DVR schedules and Trakt link status,
run `plurxd restore --verify`. Only then the production sequence: stop the
survivor(s), retire their directories, restore on the designated first
voter with the production `advertise_host`, start, `curl /readyz`, rejoin
the others with new join tokens, re-run scans so vanished-file detection
sees the remapped roots.

## 4. Guardrails (non-goals)

- **No copying of `hiqlite/logs/` or `snapshots/` between nodes, and no
  force-new-cluster around copied Raft files** (§2.3 of the review;
  F-sc-4 "not an accepted product restore procedure by itself"). The
  vendored `HQL_BACKUP_RESTORE` path wipes the data directory of every node
  whose id is not 1 (`backup.rs:277-284`) and assumes node 1 becomes leader;
  it is not used.
- **`instance.id` is not changed.** Clients and shared-cache identity depend
  on it. Fencing is by secrets and retirement (§3.4).
- **The artefact is never built off-writer** from a read-pool connection.
  Until S2's single-cut design ships, the only consistent cut is the writer's
  own snapshot (§2.1).
- **The vendored `backup` feature is not enabled in `Cargo.toml:38`** until
  §5.1's enum un-gating is merged and the fleet is on it; `Client::backup()`
  is not called by any milestone (replicated in-place `VACUUM`).
- **No restore onto a live data directory.** `restore` refuses a held daemon
  lock and an existing `hiqlite/`.
- **The credential key is never written into the SQLite image** and never
  travels without its 0600 mode; the destination must be as protected as
  `data_dir` (readiness says so).
- **Nothing here changes recipe identity or cache digests.** Cache rows for
  vanished nodes are tombstoned through the existing removal reconciliation,
  not rewritten.
- **A Raft snapshot is not a backup** (not portable across cluster
  identities); the artefact strips `_metadata` precisely so it is.

How each assessment disposition is honoured: schema/version check →
manifest `replicated_schema_version` + the existing newer-schema refusal;
encrypted data/key handling → `credentials.key` copied with mode and matched
by the sealed-row census at start; cluster identity reset/fencing → §3.4;
off-node retention → readiness fsid check + `backup.keep`; recovery of
users/settings/watch state → drill acceptance in §5.5 reads them back.

## 5. Milestones

### 5.1 M1 — fork hygiene: `backup` without `s3`, stable wire format

In `vendor/hiqlite/Cargo.toml`: `backup = ["dep:cron", "sqlite"]`,
`s3 = ["backup", "cryptr/s3"]`, `[dependencies.cryptr] default-features =
false` with no `features`. In `backup.rs`: gate the three `s3_config` uses
and `BackupSource::S3` behind `#[cfg(feature = "s3")]`. In
`state_machine.rs:208-209`: remove the `cfg` from the `Backup` variant (keep
the `cfg` on the *handler* at `:1201`, which returns an error when the
feature is off). Record all three in `PLURX-PATCH.md`. Plurx's own feature
list stays `["auto-heal", "macros", "sqlite"]`.

Acceptance: `cargo tree -d -p plurxd | grep -E 'aws-lc-sys|reqwest|s3-simple'`
shows one `reqwest`, no `aws-lc-sys` duplicate and no `s3-simple`;
`cargo check -p hiqlite --no-default-features --features sqlite,backup` and
`--features sqlite,backup,s3` both pass; `make hiqlite-vendor-clippy` green;
a new vendored unit test serializes `QueryWrite::RTT` with and without
`--features backup` and asserts identical bytes.

### 5.2 M2 — the artefact builder and `plurxd cluster backup`

`crates/plurxd/src/backup.rs` (new): the §3.1 sequence behind
`acquire_cluster_job("backup:cluster")`; add the resource to
`CLUSTER_SINGLETON_RESOURCES`; admin route + CLI; `plurx_backup_last_success_seconds`
(gauge, no labels), `plurx_backup_runs_total{outcome="ok"|"error"|"skipped"}`,
`plurx_backup_artifact_bytes`. Schedule loop reads `backup.schedule_utc`
and `backup.destination` with `get_setting_pair` once per minute.

Acceptance: `cargo test -p plurxd backup::` covers: manifest agrees with the
image's `_metadata` before deletion; a superseded snapshot unlinked mid-copy
still yields a verified artefact (test unlinks after open); `integrity_check`
≠ `ok` fails the run and leaves no artefact at the destination; two nodes
ticking simultaneously produce one artefact (lease); a learner never builds.
`make cluster-store-check` unchanged.

### 5.3 M3 — `plurxd restore` and `--remap`

Extract the one-voter directory build from `readdress_single_voter_if_needed`
into a shared helper both call; implement §3.3/§3.5. `restore --verify`
runs the sealed-row census against the archive's key.

Acceptance: `cargo test -p plurx-core cluster::migration::restore_` : a
restored directory starts as a sole voter, `instance.id` unchanged,
`cluster_nodes` holds only the new node, all lease/session tables empty,
`restore_generation` set; a remap test moves `/srv/media` → `/mnt/nas/media`
and asserts `files.path`, `libraries.paths`, DVR paths and fingerprint
reset; a wrong-key archive refuses with the census message; an archive whose
`replicated_schema_version` is newer than the binary refuses with the
existing newer-schema text.

### 5.4 M4 — container-smoke drill

Extend [`scripts/container-smoke`](../../scripts/container-smoke): after the
first readiness probe, create a user and a library through the API, run
`plurxd cluster backup --output /var/lib/plurx/backups`, start a **second**
container with an empty volume, run `plurxd restore --archive … --data-dir
/var/lib/plurx`, start it, and assert the same `instance_id`, the user logs
in, and the library lists.

Acceptance: `make container-smoke` green locally and in the `container`
scope lane; the script's runtime increase is recorded in the PR body.

### 5.5 M5 — fleet drills and RPO/RTO (GPT)

Two drills on the lab (lab1–lab3 as voters, `nas` as destination):

- **One-node loss.** Power off lab2. Confirm the nightly artefact still
  builds from a surviving voter (`plurx_backup_last_success_seconds`
  advances) and that lab2 comes back by rejoining, not by restore.
- **Majority loss.** Power off lab1 and lab2. Restore the latest artefact
  onto lab4 as an isolated instance, verify per §3.6, then perform the
  production sequence with lab3 as the retired survivor rejoining.

Record `RPO = artefact age at the moment of loss` and `RTO = wall time from
"restore begins" to `/readyz` 200 plus rejoin complete`, with DB size, in
`benchmarks/evidence/backup-restore-<sha>.json`.

Acceptance: the evidence file exists with both drills and both numbers;
OPERATIONS.md's "no automated … backup" paragraph is replaced by the
runbook (docs PR, same milestone).

```text
GPT prompt (fleet, needs SSH to lab1–lab4 and nas):
On the lab cluster running <sha>, set backup.destination to
/mnt/nas/plurx-backups, backup.schedule_utc to now+5 min, wait for
plurx_backup_last_success_seconds to advance on exactly one voter, and copy
the manifest.json here. Then: (1) stop plurxd on lab2, wait for the next
artefact, confirm it built on a surviving voter, start lab2 and confirm it
rejoins without any restore step; (2) stop lab1 and lab2, on lab4 with an
empty /srv/plurx run `plurxd restore --archive <latest> --data-dir
/srv/plurx --advertise-host 10.42.0.14`, start it, log in with a token that
existed before the loss, open Home and one title, report DVR schedule count
and Trakt link status; then rejoin lab3 with the six steps in
docs/OPERATIONS.md (a new empty directory owned by the service user holding
only a copy of `plurx.toml`, the old one moved aside, a fresh join token from
lab4). Report:
DB size, artefact bytes, minutes from restore start to /readyz 200, minutes
to lab3 voter again, and anything the restore command told you to do that
you did not expect.
```

## 6. Verification and rollout

Fast lane per PR: `make unit`; M1 adds `make hiqlite-vendor-clippy`; M2/M3
add `cargo test -p plurxd backup::` and `cargo test -p plurx-core
cluster::migration::restore_`; M4 adds `make container-smoke`. Node/Python
gate: `tests/operations/test_docs_index.py` for the README row and
`test_contracts.py` if `scripts/container-smoke` is asserted there.

Rollout: M1 first and alone (a vendored wire-format-neutral patch, deployed
to every voter before M2 ships — the un-gated variant makes a later feature
flip safe). M2 lands with `backup.destination` empty everywhere, then the
setting is filled on the lab, then media1. M3 has no runtime effect until
invoked. Rollback of any milestone is a redeploy of the previous image; no
schema changes are introduced (`restore_generation` is a settings row).

## 7. Open questions

1. Should `credentials.key` travel in the archive at all, or should the
   archive carry only its id and the operator restore the key from their
   own secret store? The former makes the drill self-contained; the latter
   makes a stolen destination less valuable. Default here: in the archive,
   0600, with the readiness item saying the destination is a secret.
2. `backup.keep` counts artefacts; is a time-based retention (days) wanted
   too? The vendored cleanup is day-based.
3. Whether `plurxd cluster backup` should also be reachable without an admin
   token from the local socket for cron use on hosts without Settings
   access — not planned; the schedule setting covers the fleet case.
4. F-hist-style question for §5.5: the majority-loss drill retires lab3's
   directory even though it held committed writes newer than the artefact.
   A "merge the survivor's newer writes" path is deliberately not proposed;
   confirm that is acceptable, since the alternative is a per-table conflict
   design.

---

## Execution log

Executing sessions append one row per milestone PR (see the
[work board](../reviews/ARCHITECTURE-REVIEW-2026-09-20-WORKBOARD.md) for the
claim protocol). **Model** is the runtime's exact model identifier;
**Session** is the session id or URL; the same two values are commit
trailers `Agent-Model:` / `Agent-Session:` on every commit of the branch.

| Date | Model | Session | Milestone | PR | Outcome / evidence |
|---|---|---|---|---|---|
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M1 | [PR #426](http://forge.lan:3000/noirr/plurx/pulls/426) | Wire-stable `QueryWrite::RTT`; `Backup` is reserved *after* the deployed ordinal 5, and the focused old↔new decode regression passes with both `sqlite` and `sqlite,backup`. `backup` builds without S3 and `backup,s3` remains supported. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M2 | [PR #426](http://forge.lan:3000/noirr/plurx/pulls/426) | Implemented the leased snapshot-descriptor builder, schedule/API/CLI, bounded pointer and archive validation, fixed-cardinality metrics, retention, and advisory Developer settings/readiness. Executable acceptance now covers unlink-after-open, integrity-failure cleanup, declared-key disappearance without publication, two-voter lease exclusion, learner refusal, and failure-retriable/success-only schedule fencing. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M3 | [PR #426](http://forge.lan:3000/noirr/plurx/pulls/426) | Implemented offline verify/restore, fresh identity and secret fencing, lineage setting, complete media-session coordination cleanup, transactional file/library/DVR remapping, collision refusal, and the operations procedure. Executable acceptance covers byte-for-byte read-only missing-key verification, wrong-key/newer-schema refusal, production-shape cleanup, and a real snapshot restored and started as the only voter. Decisions: carry the owner-only credential key by default; retain by artefact count; never merge newer writes from a surviving minority. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M4 | [PR #426](http://forge.lan:3000/noirr/plurx/pulls/426) | Pending: the container-smoke extension requires a qualified image and end-to-end daemon start; no container result is inferred from the source-level restore regression. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | M5 | [PR #426](http://forge.lan:3000/noirr/plurx/pulls/426) | Pending fleet-only evidence: no lab1–lab4/NAS drill was run, so no RPO/RTO receipt exists. The exact isolated-first and production fencing procedure is now in `OPERATIONS.md`. |
| 2026-09-21 | gpt-5.6-sol | agent:/root/s01_builder | Sole-review disposition | [PR #426](http://forge.lan:3000/noirr/plurx/pulls/426) | Addressed comment #3366 without a second review: preserved deployed wire ordinals; added DVR remap and all session-ledger cleanup; made key verification load-only and publication fail closed; fenced schedule days only after publication; and replaced the hand-shaped acceptance gap with focused real-store/real-snapshot tests. M4/M5 remain pending exactly as before. |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M4 | [PR #542](http://forge.lan:3000/noirr/plurx/pulls/542) | Done locally, and in-lane on amd64 (2026-09-26 row below); the arm64 in-lane run is pending. `scripts/container-restore-smoke IMAGE` starts the packaged image on an empty loopback-published volume, runs first-run setup, creates an ordinary user and a movies library through the API, runs `plurxd cluster backup --token-file … --output /var/lib/plurx/backups` inside the container (as first written the token was on the `docker exec -e` argv and curl's, and the passwords on curl's; since the 2026-09-26 row no secret is on any command line), stops that source, runs `plurxd restore --verify` and then `plurxd restore --archive … --data-dir /var/lib/plurx` in one-off containers against a second empty volume, proves a second restore over the result is refused, starts the restored volume and asserts the same `instance_id`, that the pre-loss admin token still lists the library, and that both the ordinary user and the admin log in by password. **Decision:** a separate script rather than more lines in `scripts/container-smoke`, because `publish-release.yml` and `scripts/registry-push` also run `container-smoke` against already-qualified release images; the drill belongs to candidate qualification, not publication. `make container-smoke` now runs both scripts, and the `package_smoke` job (the `container`/`release_build` scope lane) runs it as its own step after the stop/start smoke on amd64 and arm64. **Evidence (lab3, amd64, image built from `71d1c1ecd` as `plurx/plurxd:k01-2`):** `scripts/container-smoke` exit 0; `scripts/container-restore-smoke` exit 0 in 18 s wall (the lane's added runtime on this host). Negative control: the same drill against the pre-K-01 image `noirr/plurxd:latest` (built 2026-09-01) exits 1 at `plurxd cluster backup failed`. This row first said the CI `package_smoke` run on this PR would be the in-lane result. That cannot happen: `ci.yml` runs only on `v*` tags and `workflow_dispatch`, and pull requests run `main-fast-lane.yml`, which has no container job. The in-lane result comes from a dispatched `ci.yml` run: [run 3205](http://forge.lan:3000/noirr/plurx/actions/runs/3205); see the 2026-09-26 row. |
| 2026-09-25 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M5 | [PR #542](http://forge.lan:3000/noirr/plurx/pulls/542) | **needs: fleet drills** (GPT, post-merge; exact steps in [§M5 fleet steps](#m5-fleet-steps-2026-09-25) below). Premise re-check: `lab1`-`lab4` and `nas` are not hosts in the current `noirr` inventory (`media1`, `lab6`, `lab4`, `lab3`, per the [2026-09-24 fleet evidence](../reviews/ARCHITECTURE-REVIEW-FLEET-EVIDENCE-2026-09-24.md) §1), and that inventory is the production fleet. The steps therefore split §5.5 into a non-destructive part that GPT can run once this merges and deploys (steps 0-2 and 4: scheduled and on-demand artefacts, and the isolated-first restore on a network-internal throwaway container), step 3's one-voter loss, which stops a production voter, and the production majority-loss drill (part D), which retires a live voter's `hiqlite/`. **Step 3 and part D are not to be run without Paul's explicit go-ahead**; step 3 also needs a healthy, zero-lag quorum checked immediately before (amended 2026-09-26 after the review of #542; the first version called step 3 non-destructive and runnable now). No RPO/RTO receipt exists yet. OPERATIONS.md's runbook (the §5.5 docs half) already landed with M3. |
| 2026-09-26 | claude-opus-5-5 | https://claude.ai/code/session_01AZemhL7Y1nXGWxUGRC2tkK | M4-M5 review disposition | [PR #542](http://forge.lan:3000/noirr/plurx/pulls/542) | Sole review [comment 5262](http://forge.lan:3000/noirr/plurx/pulls/542#issuecomment-5262) raised one P1 and two P2 findings. **P1, in-lane evidence:** `ci.yml` was dispatched (`workflow_dispatch`) on `plan/K-01-2` @ `4165b0939` as [run 3205](http://forge.lan:3000/noirr/plurx/actions/runs/3205) (API run id 3226). `package and smoke (amd64)` (job 35107, task 12426) **passed**: `container smoke passed`, then `container restore smoke passed in 21s` on the CI-built `plurx/plurxd:ci-amd64`. `package and smoke (arm64)` (job 35108) was **never scheduled**: the only runner carrying `ci-arm64`, `gha-macb-linux-arm-01`, is offline, and the backup `maca` VM is not registered. The run was cancelled once the amd64 leg finished, so it would not hold the shared runners for lanes this branch does not touch. In that run, Apple iOS failed two source-scan tests (`testEveryOwnerStopSiteStopsThePlayerBeforeItRaises`, `testTheOwnerStopsThePlayerInExactlyOnePlace`) and Android instrumented failed at `adb` device setup; this branch changes no client file. **M4 is therefore done locally and in-lane on amd64; the arm64 in-lane run is pending.** GPT step (post-merge, once `gha-macb-linux-arm-01` or the `maca` backup is online with `ci-arm64`): dispatch `ci.yml` on `main`, and record `package and smoke (arm64)`'s run id and the `Back up the running image and restore it into a fresh container` step result in a new row here. **P2, secrets on argv:** the drill now keeps both passwords and every bearer token in owner-only files under a private 0700 directory (`--data-binary @file`, `-H @file`, and the in-container token file written over `docker exec -i` stdin); no `docker exec -e`. `test_container_restore_smoke_keeps_secrets_off_every_command_line` runs the real script against recording `docker`/`curl` stand-ins and fails on any argv carrying a secret (proved: it fails on the previous script). An `strace -f -e trace=execve` audit of a real run on lab3 found no password, token or `-e` in any of 105 execs; the only `Bearer` text is `sed`'s header prefix. **P2, M5 safety:** step 3 now needs Paul's explicit go-ahead and, immediately before the stop, `plurxd cluster status --json` exiting 0 with `safe_to_restart_one` plus capacity checks, and stops only the verdict's `candidate_node_id`; step 4 shreds and removes both the restored data dir and the copied artefact. `main` @ `93bfa1169` merged with no conflicts. |

### M5 fleet steps (2026-09-25)

For the GPT session with SSH to the `noirr` nodes, after this PR is merged and
deployed to all four. Record everything in
`benchmarks/evidence/backup-restore-<deployed-sha8>.json` (fields below) and
append one row to the Execution log above through an evidence-only docs PR.
`TOKEN_FILE` is an owner-only (0600) file holding an admin bearer token on the
node where a command runs, and `HEADER_FILE` is an owner-only (0600) file beside
it holding the one line `authorization: Bearer <that token>` for curl's
`-H @HEADER_FILE`. Never pass the token on a command line (no `$(cat …)` in an
argument, no `docker exec -e`): other users see argv in `ps`, and Docker records
an exec's environment. Delete both files when the drill ends.

```text
GPT prompt (fleet; SSH to media1, lab6, lab4, lab3; do NOT run step 3 or part D
without Paul's explicit go-ahead in chat for that step):

0. Preconditions. On every node: `docker exec plurxd plurxd --version` equals the
   deployed main sha; `curl -fsS http://127.0.0.1:32400/readyz`. On one node,
   `docker exec plurxd plurxd cluster status --token-file TOKEN_FILE` and record which
   nodes are voters and which are learners (lab3 was a learner on 2026-09-24).
   Keep `plurxd cluster status --json` output (each node's observation,
   `serving.ready`, `raft.sample_valid`/`watermark_valid`, `raft.apply_lag_entries`
   and the `verdict`) and `curl -fsS -H @HEADER_FILE
   http://127.0.0.1:32400/api/v1/cluster/nodes` (each node's `is_voter`,
   `is_leader` and `reachable`, and `capacity`: `voting_nodes`, `voting_quorum`,
   `voting_failure_tolerance`, `non_voting_replicas`).
   Pick the backup destination: run `docker inspect plurxd --format '{{json .Mounts}}'`
   on each voter and choose a container path on a writable mount that is NOT the
   /var/lib/plurx volume and exists on every voter (a NAS mount if one exists). If no
   such mount exists, stop and report it; do not add mounts. Call it DEST.
1. Scheduled artefact. `curl -fsS -X PUT -H @HEADER_FILE
   -H 'content-type: application/json' http://127.0.0.1:32400/api/v1/settings
   --data '{"backup_destination":"DEST","backup_schedule_utc":"<UTC now+5 min, HH:MM>","backup_keep":14}'`.
   After that minute, read `plurx_backup_last_success_seconds` and
   `plurx_backup_runs_total` from /metrics on EVERY node: exactly one voter must show
   ok=1 and a fresh timestamp; learners must show 0. Copy that artefact's manifest.json
   and `ls -la` of the artefact directory (credentials.key must be 0600, dir 0700).
   Run `docker exec plurxd plurxd restore --verify --archive DEST/<artefact>` and keep
   the JSON.
2. On-demand artefact. On a voter: `docker exec plurxd plurxd cluster backup
   --token-file <in-container 0600 token path> --output DEST`; record wall time,
   artefact bytes (`plurx_backup_artifact_bytes`) and manifest `image_bytes`.
3. One-voter loss (PRODUCTION MUTATION: stops a live voter; only with Paul's
   explicit go-ahead for this step, as part D and as K-02 treats a follower
   restart). With three voters, the cluster tolerates no further failure while
   one is down, so keep the window short.
   Precondition, checked immediately before the stop (repeat step 0's two reads):
   `docker exec plurxd plurxd cluster status --token-file TOKEN_FILE --json` exits 0
   with `"safe_to_restart_one": true` and no blockers. That verdict already requires
   every committed voter to be observed, live, serving-ready, with a fresh Raft
   sample and watermark, `apply_lag_entries` 0 and a healthy WAL; one agreed term
   and leader; one build; and a majority that survives one stop. In addition,
   `/api/v1/cluster/nodes` must show `capacity.voting_nodes` of at least 3,
   `voting_failure_tolerance` of at least 1, every `is_voter` node `reachable`, and
   no learner among the voters. Stop only the verdict's `candidate_node_id`, which is
   never the leader. If any check fails, stop nothing and report both outputs.
   `docker stop plurxd` there. From a surviving voter repeat step 2 and confirm it
   succeeds (quorum still holds). Set backup_schedule_utc to now+3 min and confirm the
   scheduled run builds on a surviving voter. If any surviving voter turns unhealthy
   or stale at any point, `docker start plurxd` on the stopped node at once and
   report. `docker start plurxd` on the stopped node;
   confirm it becomes a voter again via `plurxd cluster status` with no restore step,
   and that every voter is back at `apply_lag_entries` 0.
   Record minutes from start to voter.
4. Isolated-first restore (non-destructive; §3.6). On lab3, with a fresh empty host dir
   R (e.g. /srv/plurx-restore-drill, owned by the container uid) and the latest
   artefact A copied to /srv/plurx-restore-archive:
     docker network create --internal plurx-restore-drill
     T0=$(date +%s)
     docker run --rm -v /srv/plurx-restore-archive:/a:ro -v R:/var/lib/plurx \
       <deployed image> restore --archive /a/<A> --data-dir /var/lib/plurx
     docker run -d --name plurx-restore-drill --network plurx-restore-drill \
       -v R:/var/lib/plurx <deployed image>
   The internal network keeps the restored copy off the tuner, Trakt and the live
   cluster. Poll `http://<its container IP>:32400/readyz` from the host (or from a curl
   container on that network) until 200; RTO_isolated = now - T0. Then with a token
   that existed before the artefact was built: GET /api/v1/server (instance_id must
   equal production's), GET /api/v1/hubs (Home), GET one title's /api/v1/items/<id>,
   count DVR schedules, read Trakt link status in /api/v1/settings. Run
   `restore --verify` on A again. Then `docker rm -f plurx-restore-drill`,
   `docker network rm plurx-restore-drill`. Both R and the copied artefact hold the
   production database (every bearer token) and `credentials.key`, so shred and
   remove both (sudo if the container uid owns them):
     find R /srv/plurx-restore-archive -type f -exec shred -u {} +
     rm -rf R /srv/plurx-restore-archive
   and confirm neither path exists.
5. Report and write the evidence JSON: {sha, date, voters, learners, dest, db_image_bytes,
   artefact_bytes, scheduled_run_node, on_demand_seconds, one_voter_loss:{node,
   backup_ok, rejoin_minutes}, isolated_restore:{artefact, artefact_age_seconds,
   rto_readyz_seconds, instance_id_match, token_ok, home_ok, title_ok, dvr_schedules,
   trakt_linked}, anything the restore command printed that you did not expect}.
   RPO for this non-destructive run = artefact age when step 4 began.

D. Production majority loss (DESTRUCTIVE; only with Paul's explicit go-ahead). Stop two
   voters, restore the latest artefact onto the designated first voter's EMPTY data dir
   with its production --advertise-host, start it, `/readyz` 200, then on every other
   node rejoin with the six steps in docs/OPERATIONS.md "Backing up and restoring an
   activated cluster": stop plurxd, create a new empty data directory owned by the
   service user, copy plurx.toml and nothing else into it, move the old directory aside
   as a retired copy and put the new one at the configured path, write a fresh join
   token where join_token_file points, and start.
   RTO = restore start to /readyz 200 plus last rejoin as voter. Writes newer than the
   artefact on the survivors are discarded by design (§7 Q4).
```
