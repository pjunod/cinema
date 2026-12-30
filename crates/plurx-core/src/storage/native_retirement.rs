//! Recognize a completed private legacy activation without opening its live databases.
//! Publish a durable move list before changing the old root's authority markers.

use std::fs::{self, Metadata};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::cluster::migration::{
    ActivatedSourceRecord, ActivationMarker, ACTIVATED_SOURCE_FILENAME as ACTIVATED,
    HIQLITE_ACTIVE_DIRNAME as ACTIVE,
};
use crate::cluster::SINGLE_VOTER_RAFT_ID;
use crate::error::StoreError;

use super::identity::{read_node_id, NODE_ID_FILENAME};
use super::mode::{owned_path, publish_record, read_record, sync_directory};
use super::native::{NativeDirectoryLock, DATABASE_FILENAME};

const INTENT: &str = "native-legacy-retirement.json";
const MEMBERSHIP: &str = "membership.json";
const RESOURCE_CUSTODY: &str = "resource-custody";
const LEGACY_EVIDENCE: [&str; 10] = [
    ACTIVE,
    ACTIVATED,
    MEMBERSHIP,
    "migration",
    "hiqlite.incoming",
    "hiqlite.before-readdress",
    "hiqlite-activation.in-progress",
    "hiqlite-readdress.json",
    "secret_raft",
    "secret_api",
];
// Move the stale source first. Keep the external activation proof until last
// so an old cluster-capable binary cannot reimport it mid-retirement.
const RETIRE_ENTRIES: [&str; 11] = [
    DATABASE_FILENAME,
    "plurx.db-wal",
    "plurx.db-shm",
    "plurx.db-journal",
    RESOURCE_CUSTODY,
    "migration",
    ACTIVE,
    MEMBERSHIP,
    "secret_raft",
    "secret_api",
    ACTIVATED,
];

/// Prefix of the directory that receives a retired private singleton.
pub const RETIRED_CLUSTER_PREFIX: &str = "retired-cluster-";

#[derive(Deserialize, PartialEq, Eq)]
struct Peer {
    raft_id: u64,
    raft_address: String,
    api_address: String,
}

#[derive(Deserialize)]
struct Membership {
    version: u32,
    cluster_id: String,
    node_id: String,
    raft_id: u64,
    local: Peer,
    bootstrap: Vec<Peer>,
    join_token_digest: Option<String>,
    role: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Retirement {
    version: u32,
    millis: u64,
    entries: Vec<String>,
}

/// Existing cluster or uncertain legacy authority belongs to the clustered
/// startup path. Missing evidence only permits native adoption on a clean root.
pub fn has_cluster_admission(lock: &NativeDirectoryLock) -> Result<bool, StoreError> {
    let root = lock.data_dir();
    Ok(!legacy_retirement_in_progress(root)?
        && legacy_evidence_exists(root)?
        && private_singleton(root)?.is_none())
}

pub fn legacy_retirement_in_progress(root: &Path) -> Result<bool, StoreError> {
    Ok(metadata(&root.join(INTENT))?.is_some())
}

fn legacy_evidence_exists(root: &Path) -> Result<bool, StoreError> {
    for name in LEGACY_EVIDENCE {
        if metadata(&owned_path(root, Path::new(name))?)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn private_singleton(root: &Path) -> Result<Option<Membership>, StoreError> {
    for name in [
        "hiqlite.incoming",
        "hiqlite.before-readdress",
        "hiqlite-activation.in-progress",
        "migration/hiqlite-activation.in-progress",
        "hiqlite-readdress.json",
        "hiqlite/state_machine/lock",
    ] {
        if metadata(&owned_path(root, Path::new(name))?)?.is_some() {
            return Ok(None);
        }
    }
    let image = owned_path(root, Path::new("hiqlite/state_machine/db/plurx.db"))?;
    if !metadata(&image)?.is_some_and(|meta| meta.is_file()) {
        return Ok(None);
    }
    let activation = owned_path(root, Path::new("hiqlite/activation.json"))?;
    let Some(activation): Option<ActivationMarker> = read_record(&activation)? else {
        return Ok(None);
    };
    let Some(receipt): Option<ActivatedSourceRecord> = read_record(&root.join(ACTIVATED))? else {
        return Ok(None);
    };
    let Some(membership): Option<Membership> = read_record(&root.join(MEMBERSHIP))? else {
        return Ok(None);
    };
    let node = root.join(NODE_ID_FILENAME);
    let node_id = match read_node_id(&node) {
        Ok(id) => id,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failure(&node, error)),
    };
    let private_records = activation.validate().is_ok()
        && activation.admitted_role.is_none()
        && activation.cluster_id == receipt.cluster_id
        && activation.source_backup_sha256 == receipt.source_backup_sha256
        && membership.version == 1
        && membership.cluster_id == receipt.cluster_id
        && membership.node_id == node_id
        && membership.raft_id == SINGLE_VOTER_RAFT_ID
        && membership.role.as_deref().unwrap_or("voter") == "voter"
        && membership.join_token_digest.is_none()
        && membership.local.raft_id == membership.raft_id
        && [
            &membership.local.raft_address,
            &membership.local.api_address,
        ]
        .into_iter()
        .all(|address| {
            address
                .parse::<SocketAddr>()
                .is_ok_and(|address| address.ip().is_loopback())
        })
        && membership.bootstrap.as_slice() == std::slice::from_ref(&membership.local);
    if private_records && replica_copy_has_only_local_admission(root, &membership)? {
        return Ok(Some(membership));
    }
    Ok(None)
}

/// The bootstrap roster can lag committed joins. Inspect a copy of the closed
/// state machine and, if present, its WAL. SQLite can create or rebuild its
/// own sidecars in the scratch directory without touching either old image.
fn replica_copy_has_only_local_admission(
    root: &Path,
    membership: &Membership,
) -> Result<bool, StoreError> {
    const DB_DIR: &str = "hiqlite/state_machine/db";
    let source = owned_path(root, Path::new(DB_DIR))?;
    let journal = owned_path(&source, Path::new("plurx.db-journal"))?;
    if metadata(&journal)?.is_some() {
        return Ok(false);
    }
    let scratch = tempfile::Builder::new()
        .prefix(".legacy-authority-")
        .tempdir_in(root)
        .map_err(|error| failure(root, error))?;
    for name in [DATABASE_FILENAME, "plurx.db-wal"] {
        let from = source.join(name);
        if entry_exists(&from, name)? {
            fs::copy(&from, scratch.path().join(name)).map_err(|error| failure(&from, error))?;
        }
    }
    let copy = Connection::open_with_flags(
        scratch.path().join(DATABASE_FILENAME),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let identity: Option<String> = copy
        .query_row(
            "SELECT value FROM settings WHERE key = 'instance.id'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if identity.as_deref() != Some(membership.cluster_id.as_str()) {
        return Ok(false);
    }
    let local_only = copy.query_row(
        "SELECT count(*) = 1 AND count(CASE WHEN node_id = ?1 AND raft_id = ?2 AND removed_at IS NULL
                                            AND raft_address = ?3 AND api_address = ?4
                                            THEN 1 END) = 1 FROM cluster_nodes",
        (&membership.node_id, SINGLE_VOTER_RAFT_ID as i64, &membership.local.raft_address, &membership.local.api_address),
        |row| row.get::<_, bool>(0),
    )?;
    if !local_only {
        return Ok(false);
    }
    for (table, filter) in [
        ("cluster_node_join_staging", ""),
        (
            "cluster_join_tokens",
            " WHERE state IN ('issued', 'redeeming')",
        ),
        ("cluster_node_removals", ""),
    ] {
        let present = copy.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get::<_, bool>(0),
        )?;
        if present
            && copy.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table}{filter})"),
                [],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

enum LegacyStartup {
    NoLegacy,
    ClusterOwned,
    Retired(PathBuf),
}

/// Classify and, when proven private, retire old storage under the caller's
/// retained daemon lock. A native open then sees no legacy files to copy again.
pub fn prepare_legacy_root_for_native(lock: &NativeDirectoryLock) -> Result<bool, StoreError> {
    let root = lock.data_dir();
    match prepare_legacy_startup(root)? {
        LegacyStartup::ClusterOwned => Ok(false),
        LegacyStartup::NoLegacy => Ok(true),
        LegacyStartup::Retired(retired) => {
            tracing::warn!(data_dir = %root.display(), retired = %retired.display(),
                "moved a single-node cluster data root aside; standalone starts with empty native storage");
            Ok(true)
        }
    }
}

fn prepare_legacy_startup(root: &Path) -> Result<LegacyStartup, StoreError> {
    let intent = match read_record::<Retirement>(&root.join(INTENT))? {
        Some(intent) => intent,
        None => {
            if !legacy_evidence_exists(root)? {
                return Ok(LegacyStartup::NoLegacy);
            }
            let Some(membership) = private_singleton(root)? else {
                return Ok(LegacyStartup::ClusterOwned);
            };
            start_retirement(root, &membership)?
        }
    };
    Ok(LegacyStartup::Retired(finish_retirement(root, &intent)?))
}

#[cfg(test)]
fn retire_legacy_cluster_root(root: &Path) -> Result<Option<PathBuf>, StoreError> {
    match prepare_legacy_startup(root)? {
        LegacyStartup::NoLegacy => Ok(None),
        LegacyStartup::ClusterOwned => Err(failure(
            root,
            "legacy cluster ownership is incomplete or admitted",
        )),
        LegacyStartup::Retired(path) => Ok(Some(path)),
    }
}

fn start_retirement(root: &Path, membership: &Membership) -> Result<Retirement, StoreError> {
    let custody = root.join(RESOURCE_CUSTODY);
    if entry_exists(&custody, RESOURCE_CUSTODY)? {
        crate::resource_custody::verify_settled_legacy_installation(
            &custody,
            &membership.node_id,
            &membership.cluster_id,
        )
        .map_err(|error| failure(&custody, error))?;
    }
    let mut entries = Vec::new();
    for name in RETIRE_ENTRIES {
        if entry_exists(&root.join(name), name)? {
            entries.push(name.to_owned());
        }
    }
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .ok_or_else(|| failure(root, "invalid clock for legacy retirement"))?;
    let intent = Retirement {
        version: 1,
        millis,
        entries,
    };
    let retired = retirement_path(root, &intent);
    if metadata(&retired)?.is_some() {
        return Err(failure(
            &retired,
            "legacy retirement destination already exists",
        ));
    }
    publish_record(&root.join(INTENT), &intent)?;
    Ok(intent)
}

fn finish_retirement(root: &Path, intent: &Retirement) -> Result<PathBuf, StoreError> {
    let expected: Vec<_> = RETIRE_ENTRIES
        .into_iter()
        .filter(|name| intent.entries.iter().any(|entry| entry == name))
        .collect();
    if intent.version != 1
        || intent.entries != expected
        || ![ACTIVE, ACTIVATED, MEMBERSHIP]
            .iter()
            .all(|name| expected.contains(name))
    {
        return Err(failure(root, "invalid legacy retirement intent"));
    }
    let retired = retirement_path(root, intent);
    let retired_exists = entry_exists(&retired, ACTIVE)?;
    let mut moves = Vec::new();
    for name in RETIRE_ENTRIES {
        let from = root.join(name);
        let to = retired.join(name);
        match (
            expected.contains(&name),
            entry_exists(&from, name)?,
            entry_exists(&to, name)?,
        ) {
            (true, true, false) => moves.push((from, to)),
            (true, false, true) | (false, false, false) => {}
            _ => return Err(failure(&from, "unexpected legacy retirement inventory")),
        }
    }
    if !retired_exists {
        fs::create_dir(&retired).map_err(|error| failure(&retired, error))?;
        sync_directory(root)?;
    }
    for (from, to) in moves {
        super::durability::rename(&from, &to).map_err(|error| failure(&from, error))?;
    }
    // A prior invocation may have been interrupted between rename and fsync.
    sync_directory(root)?;
    sync_directory(&retired)?;
    let completed = retired.join(INTENT);
    if metadata(&completed)?.is_some() {
        return Err(failure(
            &completed,
            "legacy retirement completion record already exists",
        ));
    }
    super::durability::rename(&root.join(INTENT), &completed)
        .map_err(|error| failure(&completed, error))?;
    Ok(retired)
}

fn retirement_path(root: &Path, intent: &Retirement) -> PathBuf {
    root.join(format!("{RETIRED_CLUSTER_PREFIX}{}", intent.millis))
}

fn entry_exists(path: &Path, name: &str) -> Result<bool, StoreError> {
    let Some(meta) = metadata(path)? else {
        return Ok(false);
    };
    let valid = if matches!(name, ACTIVE | "migration" | RESOURCE_CUSTODY) {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if !valid || meta.file_type().is_symlink() {
        return Err(failure(
            path,
            "legacy retirement path has an unexpected type",
        ));
    }
    Ok(true)
}

fn metadata(path: &Path) -> Result<Option<Metadata>, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failure(path, error)),
    }
}

fn failure(path: &Path, reason: impl std::fmt::Display) -> StoreError {
    StoreError::Migration(format!("legacy storage at {}: {reason}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_retirement_resumes_after_every_rename_boundary() {
        let active_image = "hiqlite/state_machine/db/plurx.db";
        for move_count in 0..=RETIRE_ENTRIES.len() + 1 {
            let data = tempfile::tempdir().expect("legacy root");
            let root = data.path();
            crate::testfixtures::legacy_private_singleton(root);
            fs::create_dir(root.join("migration")).expect("old migration history");
            for name in [
                "plurx.db-wal",
                "plurx.db-shm",
                "plurx.db-journal",
                "secret_raft",
                "secret_api",
            ] {
                fs::write(root.join(name), b"legacy fixture bytes").expect("old optional entry");
            }
            let original = fs::read(root.join(active_image)).expect("legacy replica bytes");
            let lock = NativeDirectoryLock::try_acquire(root).expect("legacy lock");
            assert!(!has_cluster_admission(&lock).expect("private singleton"));
            let membership = private_singleton(root)
                .expect("legacy authority")
                .expect("private voter");
            let intent = start_retirement(root, &membership).expect("publish intent");
            let retired = retirement_path(root, &intent);
            if move_count != 0 {
                fs::create_dir(&retired).expect("create retirement destination");
            }
            for name in intent.entries.iter().take(move_count.saturating_sub(1)) {
                super::super::durability::rename(&root.join(name), &retired.join(name))
                    .expect("simulate interruption after move");
            }
            drop(lock);
            let lock = NativeDirectoryLock::try_acquire(root).expect("restart lock");
            assert!(legacy_retirement_in_progress(root).expect("pending retirement"));
            assert!(!has_cluster_admission(&lock).expect("resume as native"));
            assert_eq!(
                retire_legacy_cluster_root(root).expect("resume"),
                Some(retired.clone())
            );
            assert!(!legacy_retirement_in_progress(root).expect("completed retirement"));
            assert!(retire_legacy_cluster_root(root)
                .expect("clean restart")
                .is_none());
            assert!(retired.join(INTENT).is_file());
            assert!(!root.join(ACTIVE).exists());
            assert!(!root.join(DATABASE_FILENAME).exists());
            assert_eq!(
                fs::read(retired.join(active_image)).expect("retired replica bytes"),
                original
            );
            assert_eq!(
                fs::read(retired.join(DATABASE_FILENAME)).expect("retired rollback bytes"),
                b"preserve the rollback source"
            );
        }
    }

    #[test]
    fn native_retirement_preserves_all_live_paths_if_old_intent_omits_custody() {
        let data = tempfile::tempdir().expect("legacy root");
        let lock = NativeDirectoryLock::try_acquire(data.path()).expect("legacy lock");
        let root = lock.data_dir();
        crate::testfixtures::legacy_private_singleton(root);
        let membership = private_singleton(root)
            .expect("legacy evidence")
            .expect("private voter");
        let intent = start_retirement(root, &membership).expect("publish old intent");
        fs::create_dir(root.join(RESOURCE_CUSTODY)).expect("custody omitted by prior version");

        assert!(prepare_legacy_root_for_native(&lock).is_err());
        assert!(root.join(DATABASE_FILENAME).is_file());
        assert!(root.join(ACTIVE).is_dir());
        assert!(root.join(RESOURCE_CUSTODY).is_dir());
        assert!(!retirement_path(root, &intent).exists());
    }

    #[test]
    fn native_retirement_routes_a_dns_cluster_to_cluster_startup() {
        let data = tempfile::tempdir().expect("legacy root");
        let root = data.path();
        crate::testfixtures::legacy_private_singleton(root);
        let path = root.join(MEMBERSHIP);
        let original = fs::read_to_string(&path).expect("fixture membership");
        let advertised = original.replace("127.0.0.1:", "voter.example:");
        fs::write(&path, advertised).expect("persist advertised membership");
        let lock = NativeDirectoryLock::try_acquire(root).expect("legacy lock");
        assert!(has_cluster_admission(&lock).expect("classify the DNS-addressed voter"));
        assert!(retire_legacy_cluster_root(root).is_err());
        assert!(root.join(ACTIVE).is_dir());
    }

    #[test]
    fn native_retirement_requires_the_canonical_marker_and_copied_instance_identity() {
        let data = tempfile::tempdir().expect("legacy root");
        let root = data.path();
        crate::testfixtures::legacy_private_singleton(root);
        let lock = NativeDirectoryLock::try_acquire(root).expect("legacy lock");
        let path = root.join("hiqlite/activation.json");
        let original = fs::read(&path).expect("read legacy activation record");
        let mut marker: serde_json::Value =
            serde_json::from_slice(&original).expect("decode activation record");
        marker["table_hashes"] = serde_json::json!([]);
        fs::write(&path, marker.to_string()).expect("write incomplete activation proof");
        assert!(has_cluster_admission(&lock).expect("preserve unverified activation"));
        assert!(retire_legacy_cluster_root(root).is_err());

        fs::write(&path, original).expect("restore complete activation proof");
        let copied_image_path = root.join("hiqlite/state_machine/db/plurx.db");
        let fixture = Connection::open(copied_image_path).expect("change example replica identity");
        fixture
            .execute(
                "UPDATE settings SET value = 'foreign-cluster' WHERE key = 'instance.id'",
                [],
            )
            .expect("replace example replica identity");
        drop(fixture);
        assert!(has_cluster_admission(&lock).expect("classify identity mismatch"));
        assert!(retire_legacy_cluster_root(root).is_err());
        assert!(root.join(ACTIVE).is_dir());
        assert!(!legacy_retirement_in_progress(root).expect("no retirement intent"));
    }

    #[test]
    fn native_retirement_preserves_ambiguous_and_admitted_authorities() {
        let data = tempfile::tempdir().expect("legacy root");
        let root = data.path();
        let lock = NativeDirectoryLock::try_acquire(root).expect("legacy lock");
        let migration = root.join("migration");
        fs::create_dir(&migration).expect("interrupted import directory");
        fs::write(migration.join("hiqlite-activation.in-progress"), b"pending")
            .expect("activation attempt record");
        fs::write(root.join(DATABASE_FILENAME), b"authoritative source")
            .expect("existing SQLite source");
        assert!(has_cluster_admission(&lock).expect("classify preserved legacy root"));
        assert!(retire_legacy_cluster_root(root).is_err());
        assert_eq!(
            fs::read(root.join(DATABASE_FILENAME)).expect("unmoved SQLite source"),
            b"authoritative source"
        );

        crate::testfixtures::legacy_private_singleton(root);
        assert!(has_cluster_admission(&lock).expect("classify preserved legacy root"));
        fs::remove_file(migration.join("hiqlite-activation.in-progress"))
            .expect("remove simulated attempt");

        let membership_path = root.join(MEMBERSHIP);
        let old_membership = fs::read(&membership_path).expect("fixture membership");
        let mut membership: serde_json::Value =
            serde_json::from_slice(&old_membership).expect("decode fixture membership");
        membership["bootstrap"][0]["raft_id"] = 2.into();
        fs::write(&membership_path, membership.to_string())
            .expect("write stale roster test record");
        assert!(has_cluster_admission(&lock).expect("classify preserved legacy root"));
        assert!(retire_legacy_cluster_root(root).is_err());

        fs::write(&membership_path, old_membership).expect("restore original test roster");
        fs::remove_file(root.join(ACTIVATED)).expect("remove simulated activation proof");
        assert!(has_cluster_admission(&lock).expect("classify preserved legacy root"));
        assert!(retire_legacy_cluster_root(root).is_err());
        assert!(root.join(ACTIVE).is_dir());
        assert!(root.join(DATABASE_FILENAME).is_file());
    }
}

#[cfg(test)]
#[test]
fn native_retirement_preserves_a_peer_visible_only_in_the_copied_wal() {
    let data = tempfile::tempdir().expect("legacy root");
    let root = data.path();
    crate::testfixtures::legacy_private_singleton(root);
    let lock = NativeDirectoryLock::try_acquire(root).expect("legacy lock");
    let image = root.join("hiqlite/state_machine/db/plurx.db");
    let legacy = Connection::open(&image).expect("legacy test fixture writer");
    legacy
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
         INSERT INTO cluster_nodes VALUES ('previous-admission', 2, 123, 'node.example:32401', 'node.example:32402');",
        )
        .expect("admit and remove a peer after the bootstrap roster was written");
    let original = fs::read(&image).expect("legacy image bytes");
    let wal = image.with_extension("db-wal");
    let original_wal = fs::read(&wal).expect("legacy WAL bytes");
    assert!(has_cluster_admission(&lock).expect("refuse historical admission"));
    assert!(retire_legacy_cluster_root(root).is_err());
    assert_eq!(fs::read(&image).expect("legacy image bytes"), original);
    assert_eq!(fs::read(wal).expect("preserved WAL bytes"), original_wal);
    drop(legacy);
}
