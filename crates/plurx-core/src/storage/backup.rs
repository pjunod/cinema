//! Portable native SQLite snapshots. This module carries no replication cut.
//!
//! A backup is a directory holding an online-backup image of `plurx.db`, the
//! node identity, the credential key, a manifest and a checksum inventory. It
//! becomes visible only once complete and fsynced.
//!
//! A restore runs offline into an empty (or config-only) data directory under
//! the native directory lock. It journals every step in
//! `storage-transition.json`, which native startup refuses to bypass, so an
//! interrupted restore either resumes exactly or stays refused. The restored
//! image is fenced before it is published: a backup can predate a revocation,
//! so every sharing credential it carries is retired and must be re-paired.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::secrets::{CredentialKey, CREDENTIAL_KEY_FILENAME};
use crate::store::SQLITE_SCHEMA_VERSION;

use super::identity::{LocalIdentity, NODE_ID_FILENAME};
use super::mode::{self, StorageMode};
use super::native::DATABASE_FILENAME;

const BACKUP_STALL_TIMEOUT: Duration = Duration::from_secs(30);
const MANIFEST_LIMIT: u64 = 1024 * 1024;
const MANIFEST_FILENAME: &str = "manifest.json";
pub const NATIVE_BACKUP_PREFIX: &str = "plurx-native-backup-";
const SUMS_FILENAME: &str = "SHA256SUMS";
/// SQLite's rollback journal for the staged image. Only an interrupted
/// fencing transaction in this restore's own unpublished staging leaves one.
const STAGED_JOURNAL_FILENAME: &str = "plurx.db-journal";
const ARCHIVE_FILES: [&str; 4] = [
    MANIFEST_FILENAME,
    DATABASE_FILENAME,
    NODE_ID_FILENAME,
    CREDENTIAL_KEY_FILENAME,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeBackupManifest {
    pub schema_version: u32,
    pub storage_backend: StorageMode,
    pub instance_id: String,
    pub node_id: String,
    pub storage_generation: String,
    pub built_at_unix_ms: i64,
    pub binary_version: String,
    pub sqlite_schema_version: i64,
    pub image_sha256: String,
    pub image_bytes: u64,
    pub integrity_check: String,
    pub table_counts: BTreeMap<String, u64>,
    pub credential_key_id: String,
}

/// Build on the blocking pool while the runtime retains its directory lease.
/// SQLite's online backup includes committed WAL pages and never copies a live
/// database file blindly. Only a complete fsynced archive becomes visible.
pub fn build_native_backup_artifact(
    source: &Path,
    destination: &Path,
    identity: &LocalIdentity,
    credential_key_source: &Path,
    expected_key_id: &str,
    binary_version: &str,
) -> Result<(PathBuf, NativeBackupManifest), StoreError> {
    if !destination.is_absolute() || !destination.is_dir() {
        return Err(invalid(
            "backup destination must be an existing absolute directory",
        ));
    }
    require_file(source)?;
    let key = CredentialKey::load(credential_key_source)
        .map_err(|error| StoreError::Identity(error.to_string()))?;
    if key.id() != expected_key_id {
        return Err(invalid(
            "native backup key differs from the running store's key",
        ));
    }
    let name = format!(
        "{NATIVE_BACKUP_PREFIX}{}-{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        uuid::Uuid::new_v4()
    );
    let staging = destination.join(format!(".{name}.incoming"));
    let published = destination.join(name);
    std::fs::create_dir(&staging)
        .map_err(|error| io("creating backup staging", &staging, error))?;
    #[cfg(unix)]
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| io("protecting backup staging", &staging, error))?;
    let result = (|| {
        let image = staging.join(DATABASE_FILENAME);
        copy_online_image(source, &image)?;
        let facts = image_facts(&Connection::open_with_flags(
            &image,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?)?;
        if facts.identity != *identity {
            return Err(invalid(
                "native backup snapshot has a different application identity",
            ));
        }
        let copied_key = staging.join(CREDENTIAL_KEY_FILENAME);
        copy_private_file(credential_key_source, &copied_key)?;
        let copied = CredentialKey::load(&copied_key)
            .map_err(|error| StoreError::Identity(error.to_string()))?;
        if copied.id() != key.id()
            || file_sha256(credential_key_source)? != file_sha256(&copied_key)?
        {
            return Err(invalid(
                "native backup credential key changed while copying",
            ));
        }
        write_private_file(
            &staging.join(NODE_ID_FILENAME),
            format!("{}\n", identity.node_id).as_bytes(),
        )?;
        let manifest = NativeBackupManifest {
            schema_version: 1,
            storage_backend: StorageMode::Sqlite,
            instance_id: identity.instance_id.clone(),
            node_id: identity.node_id.clone(),
            storage_generation: facts.generation,
            built_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|duration| i64::try_from(duration.as_millis()).ok())
                .ok_or_else(|| invalid("native backup clock is invalid"))?,
            binary_version: binary_version.to_owned(),
            sqlite_schema_version: facts.schema_version,
            image_sha256: file_sha256(&image)?,
            image_bytes: std::fs::metadata(&image)
                .map_err(|error| io("reading backup size", &image, error))?
                .len(),
            integrity_check: "ok".to_owned(),
            table_counts: facts.table_counts,
            credential_key_id: copied.id().to_owned(),
        };
        let mut encoded = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| invalid(format!("encoding native backup manifest: {error}")))?;
        encoded.push(b'\n');
        write_private_file(&staging.join(MANIFEST_FILENAME), &encoded)?;
        write_private_file(
            &staging.join(SUMS_FILENAME),
            checksum_inventory(&staging)?.as_bytes(),
        )?;
        mode::sync_directory(&staging)?;
        super::durability::rename(&staging, &published)
            .map_err(|error| io("publishing native backup", &published, error))?;
        mode::sync_directory(destination)?;
        Ok((published.clone(), manifest))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// Copy a consistent image of a live WAL database with SQLite's online
/// backup, then settle it into a single self-contained file.
fn copy_online_image(source: &Path, image: &Path) -> Result<(), StoreError> {
    copy_online_image_with_steps(source, image, std::thread::yield_now)
}

fn copy_online_image_with_steps(
    source: &Path,
    image: &Path,
    mut after_step: impl FnMut(),
) -> Result<(), StoreError> {
    let source = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    source.busy_timeout(Duration::from_millis(250))?;
    let mut target = Connection::open(image)?;
    target.pragma_update(None, "synchronous", "FULL")?;
    #[cfg(target_os = "macos")]
    target.pragma_update(None, "fullfsync", true)?;
    {
        // Begin and read from one WAL snapshot. Without a retained read
        // transaction SQLite restarts the incremental copy after other writes.
        let snapshot = source.unchecked_transaction()?;
        snapshot.query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
            row.get::<_, i64>(0)
        })?;
        let backup = Backup::new(&snapshot, &mut target)?;
        let mut last_progress = Instant::now();
        loop {
            if last_progress.elapsed() >= BACKUP_STALL_TIMEOUT {
                return Err(invalid(
                    "native online backup made no progress for 30 seconds",
                ));
            }
            match backup.step(128)? {
                StepResult::Done => break,
                StepResult::More => {
                    last_progress = Instant::now();
                    after_step();
                }
                StepResult::Busy | StepResult::Locked => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    return Err(invalid(
                        "native online backup returned an unknown progress state",
                    ))
                }
            }
        }
    }
    target.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")?;
    drop(target);
    super::durability::sync_regular(image)
        .map_err(|error| io("syncing native backup image", image, error))
}

fn read_backup_manifest(archive: &Path) -> Result<Vec<u8>, StoreError> {
    let path = archive.join(MANIFEST_FILENAME);
    require_file(&path)?;
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|file| file.take(MANIFEST_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|error| io("reading native backup manifest", &path, error))?;
    if bytes.len() as u64 > MANIFEST_LIMIT {
        return Err(invalid("native backup manifest exceeded its size limit"));
    }
    Ok(bytes)
}

/// Identify the archive format from its bounded manifest. Verification and
/// restore still validate the complete native inventory before using it.
pub fn is_native_backup_artifact(archive: &Path) -> Result<bool, StoreError> {
    let bytes = read_backup_manifest(archive)?;
    let manifest: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("decoding backup manifest: {error}")))?;
    Ok(manifest
        .get("storage_backend")
        .and_then(serde_json::Value::as_str)
        == Some("sqlite"))
}

/// Verify without migrating or writing the image. Native startup separately
/// performs the complete sealed-material census before it may serve a restore.
pub fn verify_native_backup_artifact(archive: &Path) -> Result<NativeBackupManifest, StoreError> {
    let bytes = read_backup_manifest(archive)?;
    let manifest: NativeBackupManifest = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("decoding native backup manifest: {error}")))?;
    if manifest.schema_version != 1
        || manifest.storage_backend != StorageMode::Sqlite
        || manifest.built_at_unix_ms <= 0
        || manifest.integrity_check != "ok"
        || manifest.sqlite_schema_version > SQLITE_SCHEMA_VERSION
    {
        return Err(invalid("unknown native backup format, backend or schema"));
    }
    let sums_path = archive.join(SUMS_FILENAME);
    require_file(&sums_path)?;
    if std::fs::metadata(&sums_path)
        .map_err(|error| io("checking native hash inventory", &sums_path, error))?
        .len()
        > 1024
    {
        return Err(invalid(
            "native backup checksum inventory exceeded its bound",
        ));
    }
    let sums = std::fs::read_to_string(&sums_path)
        .map_err(|error| io("reading native backup hashes", &sums_path, error))?;
    if sums != checksum_inventory(archive)? {
        return Err(invalid("native backup checksum inventory differs"));
    }
    let image = archive.join(DATABASE_FILENAME);
    if file_sha256(&image)? != manifest.image_sha256
        || std::fs::metadata(&image)
            .map_err(|error| io("reading backup image size", &image, error))?
            .len()
            != manifest.image_bytes
    {
        return Err(invalid("native backup image hash or size differs"));
    }
    let connection = Connection::open_with_flags(
        &image,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let facts = image_facts(&connection)?;
    if facts.schema_version != manifest.sqlite_schema_version
        || facts.generation != manifest.storage_generation
        || facts.identity.instance_id != manifest.instance_id
        || facts.identity.node_id != manifest.node_id
        || facts.table_counts != manifest.table_counts
    {
        return Err(invalid(
            "native backup manifest does not describe its image",
        ));
    }
    let node = std::fs::read_to_string(archive.join(NODE_ID_FILENAME))
        .map_err(|error| invalid(format!("reading native backup node identity: {error}")))?;
    if node.trim() != manifest.node_id {
        return Err(invalid("native backup node identity differs"));
    }
    let key = CredentialKey::load(&archive.join(CREDENTIAL_KEY_FILENAME))
        .map_err(|error| StoreError::Identity(error.to_string()))?;
    if key.id() != manifest.credential_key_id {
        return Err(invalid("native backup credential key differs"));
    }
    Ok(manifest)
}

fn checksum_inventory(directory: &Path) -> Result<String, StoreError> {
    let mut sums = String::new();
    for name in ARCHIVE_FILES {
        let path = directory.join(name);
        require_file(&path)?;
        sums.push_str(&format!("{}  {name}\n", file_sha256(&path)?));
    }
    Ok(sums)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeRestoreReport {
    pub instance_id: String,
    pub node_id: String,
    pub source_built_at_unix_ms: i64,
    pub storage_generation: String,
}

/// Steps of one restore, in order. Each is journaled only after the step it
/// names is durable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RestorePhase {
    /// The archive is being copied into this restore's private staging and
    /// fenced there. Nothing outside staging has changed.
    Staging,
    /// The fenced image is complete in staging, with its new generation and
    /// content fingerprint recorded.
    Prepared,
    /// The fenced image is the root's `plurx.db`. From here the root database
    /// belongs to this restore and is never copied over again; startup
    /// validation may migrate it.
    DatabaseCopied,
    /// The native manifest names the restored generation.
    ManifestPublished,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreJournal {
    version: u32,
    operation: String,
    phase: RestorePhase,
    source: NativeBackupManifest,
    staging: String,
    credential_key_target: PathBuf,
    key_existed_before_restore: bool,
    generation: Option<String>,
    target_fingerprint: Option<String>,
}

/// Offline fresh-root restore, or explicit resumption of that exact owned
/// restore. Unknown files, changed archives and divergent native data refuse
/// without replacing any application state.
pub async fn restore_native_backup_artifact(
    archive: &Path,
    data_dir: &Path,
    credential_key_override: Option<&Path>,
) -> Result<NativeRestoreReport, StoreError> {
    let manifest = verify_native_backup_artifact(archive)?;
    let directory_lock = super::native::NativeDirectoryLock::try_acquire(data_dir)?;
    let root = directory_lock.data_dir().to_path_buf();
    let key_target = restore_key_target(&root, credential_key_override)?;
    let journal_path = root.join(mode::TRANSITION_FILENAME);
    let mut journal = match mode::read_record::<RestoreJournal>(&journal_path)? {
        Some(journal) => {
            if journal.version != 1
                || journal.operation != "restore_native"
                || journal.source != manifest
                || journal.credential_key_target != key_target
            {
                return Err(invalid(
                    "pending restore belongs to a different archive, operation or key destination",
                ));
            }
            if journal.key_existed_before_restore && journal.phase <= RestorePhase::Prepared {
                validate_restore_key(archive, &key_target, &manifest)?;
            }
            journal
        }
        None => {
            for entry in std::fs::read_dir(&root)
                .map_err(|error| io("reading restore root", &root, error))?
            {
                let entry = entry.map_err(|error| io("reading restore entry", &root, error))?;
                if entry.file_name() != super::native::DIRECTORY_LOCK_FILENAME
                    && entry.file_name() != "plurx.toml"
                {
                    return Err(invalid(
                        "native restore requires an empty/config-only data directory",
                    ));
                }
            }
            let key_existed_before_restore = match std::fs::symlink_metadata(&key_target) {
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => {
                    return Err(io("checking restore credential key", &key_target, error))
                }
            };
            if key_existed_before_restore {
                validate_restore_key(archive, &key_target, &manifest)?;
            }
            let journal = RestoreJournal {
                version: 1,
                operation: "restore_native".into(),
                phase: RestorePhase::Staging,
                source: manifest.clone(),
                staging: format!(".native-restore-{}", uuid::Uuid::new_v4()),
                credential_key_target: key_target.clone(),
                key_existed_before_restore,
                generation: None,
                target_fingerprint: None,
            };
            mode::publish_record(&journal_path, &journal)?;
            journal
        }
    };
    if !journal
        .staging
        .strip_prefix(".native-restore-")
        .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok())
    {
        return Err(invalid("pending restore has an invalid staging owner"));
    }
    let staging = mode::owned_path(&root, Path::new(&journal.staging))?;
    validate_restore_root(&root, &journal)?;
    if !staging.exists() {
        std::fs::create_dir(&staging)
            .map_err(|error| io("creating restore staging", &staging, error))?;
    }
    #[cfg(unix)]
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| io("protecting restore staging", &staging, error))?;
    validate_restore_staging(&staging, journal.phase)?;
    if journal.phase == RestorePhase::Staging {
        stage_and_fence(archive, &root, &staging, &manifest, &mut journal)?;
        mode::publish_record(&journal_path, &journal)?;
    }
    let generation = journal
        .generation
        .as_deref()
        .filter(|value| uuid::Uuid::parse_str(value).is_ok())
        .ok_or_else(|| invalid("restore has no qualified target generation"))?
        .to_owned();
    let active = mode::StorageManifest::read(&root)?;
    if let Some(active) = &active {
        if active.mode != StorageMode::Sqlite
            || active.instance_id != manifest.instance_id
            || active.node_id != manifest.node_id
            || active.generation != generation
        {
            return Err(invalid(
                "another native authority was accepted during restore",
            ));
        }
        active.validate_sqlite(&root)?;
    }
    if journal.phase == RestorePhase::Prepared {
        if journal.key_existed_before_restore {
            validate_restore_key(archive, &key_target, &manifest)?;
        } else {
            copy_owned_restore_file(&staging.join(CREDENTIAL_KEY_FILENAME), &key_target)?;
        }
        if let Some(parent) = key_target.parent() {
            mode::sync_directory(parent)?;
        }
        copy_owned_restore_file(
            &staging.join(NODE_ID_FILENAME),
            &root.join(NODE_ID_FILENAME),
        )?;
        copy_owned_restore_file(
            &staging.join(DATABASE_FILENAME),
            &root.join(DATABASE_FILENAME),
        )?;
        mode::sync_directory(&root)?;
        // The copy is checked against the prepared content before the root
        // database is declared this restore's. Afterwards, startup validation
        // may legitimately migrate it, so the fingerprint is not rechecked.
        let expected = journal
            .target_fingerprint
            .as_deref()
            .ok_or_else(|| invalid("restore has no target content binding"))?;
        let image = Connection::open_with_flags(
            root.join(DATABASE_FILENAME),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let facts = image_facts(&image)?;
        if facts.generation != generation
            || facts.identity.instance_id != manifest.instance_id
            || facts.identity.node_id != manifest.node_id
            || restore_content_fingerprint(&image)? != expected
        {
            return Err(invalid(
                "restored database diverged; refusing to overwrite accepted native writes",
            ));
        }
        drop(image);
        journal.phase = RestorePhase::DatabaseCopied;
        mode::publish_record(&journal_path, &journal)?;
        restore_test_crash(RestorePhase::DatabaseCopied)?;
    } else if !root.join(DATABASE_FILENAME).is_file() {
        return Err(invalid("restored database disappeared"));
    }
    validate_restore_key(archive, &key_target, &manifest)?;
    let node = std::fs::read_to_string(root.join(NODE_ID_FILENAME))
        .map_err(|error| invalid(format!("reading restored node: {error}")))?;
    if node.trim() != manifest.node_id {
        return Err(invalid("restored node identity differs"));
    }
    let identity = LocalIdentity {
        instance_id: manifest.instance_id.clone(),
        node_id: manifest.node_id.clone(),
    };
    if journal.phase < RestorePhase::ManifestPublished {
        // The complete sealed-material census runs before the manifest names
        // this generation, and again on the final open below.
        let parts = super::native::open_parts_at_retaining(
            &root,
            &key_target,
            Some(Arc::new(directory_lock.clone())),
        )
        .await?;
        if parts.identity != identity {
            return Err(invalid(
                "restored identity differs after startup validation",
            ));
        }
        mode::finish_native_adoption(&root, &identity, &generation)?;
        drop(parts);
        journal.phase = RestorePhase::ManifestPublished;
        mode::publish_record(&journal_path, &journal)?;
        restore_test_crash(RestorePhase::ManifestPublished)?;
    }
    std::fs::remove_file(&journal_path)
        .map_err(|error| io("completing restore transition", &journal_path, error))?;
    mode::sync_directory(&root)?;
    let (_, _, parts) =
        super::native::open_validated_native_parts(&root, &key_target, &directory_lock).await?;
    drop(parts);
    if validate_restore_staging(&staging, RestorePhase::ManifestPublished).is_ok() {
        if let Err(error) = std::fs::remove_dir_all(&staging) {
            tracing::warn!(%error, "completed native restore staging cleanup is pending");
        }
    } else {
        tracing::warn!("completed restore staging contains an unknown file; preserving it");
    }
    mode::sync_directory(&root)?;
    Ok(NativeRestoreReport {
        instance_id: identity.instance_id,
        node_id: identity.node_id,
        source_built_at_unix_ms: manifest.built_at_unix_ms,
        storage_generation: generation,
    })
}

fn validate_restore_key(
    archive: &Path,
    key_target: &Path,
    manifest: &NativeBackupManifest,
) -> Result<(), StoreError> {
    let key =
        CredentialKey::load(key_target).map_err(|error| StoreError::Identity(error.to_string()))?;
    if key.id() != manifest.credential_key_id
        || file_sha256(key_target)? != file_sha256(&archive.join(CREDENTIAL_KEY_FILENAME))?
    {
        return Err(invalid(
            "restore credential key differs; refusing to replace it",
        ));
    }
    Ok(())
}

fn restore_key_target(root: &Path, requested: Option<&Path>) -> Result<PathBuf, StoreError> {
    let default_key = root.join(CREDENTIAL_KEY_FILENAME);
    let requested = requested.unwrap_or(&default_key);
    let parent = requested
        .parent()
        .filter(|path| path.is_dir())
        .ok_or_else(|| invalid("restore credential-key parent must exist"))?;
    let target = std::fs::canonicalize(parent)
        .map_err(|error| io("resolving key parent", parent, error))?
        .join(
            requested
                .file_name()
                .ok_or_else(|| invalid("restore credential-key filename is absent"))?,
        );
    for name in [
        DATABASE_FILENAME,
        NODE_ID_FILENAME,
        mode::MANIFEST_FILENAME,
        mode::TRANSITION_FILENAME,
        mode::ADOPTION_FILENAME,
        "plurx.toml",
        super::native::DIRECTORY_LOCK_FILENAME,
    ] {
        if target == root.join(name) {
            return Err(invalid("restore credential key collides with native state"));
        }
    }
    Ok(target)
}

/// Copy the archive into this restore's staging and fence it there. A crash
/// anywhere in here leaves only staging changed; resumption recopies any file
/// that differs from the archive, so the fence always applies to a pristine
/// image.
fn stage_and_fence(
    archive: &Path,
    root: &Path,
    staging: &Path,
    manifest: &NativeBackupManifest,
    journal: &mut RestoreJournal,
) -> Result<(), StoreError> {
    // A rollback journal here belongs to an interrupted fence of this staged
    // image. The image is recopied below, so the journal is discarded with it.
    let hot_journal = staging.join(STAGED_JOURNAL_FILENAME);
    if hot_journal.exists() {
        require_file(&hot_journal)?;
        let image = staging.join(DATABASE_FILENAME);
        if image.exists() {
            require_file(&image)?;
            std::fs::remove_file(&image)
                .map_err(|error| io("discarding interrupted staged image", &image, error))?;
        }
        std::fs::remove_file(&hot_journal)
            .map_err(|error| io("discarding staged rollback journal", &hot_journal, error))?;
    }
    for name in ARCHIVE_FILES.iter().copied().chain([SUMS_FILENAME]) {
        let source = archive.join(name);
        let target = staging.join(name);
        if target.exists() && file_sha256(&target)? != file_sha256(&source)? {
            // Only this journal's unpublished staging file is repairable.
            require_file(&target)?;
            std::fs::remove_file(&target)
                .map_err(|error| io("replacing owned staging file", &target, error))?;
        }
        if !target.exists() {
            copy_private_file(&source, &target)?;
        }
    }
    if verify_native_backup_artifact(staging)? != *manifest {
        return Err(invalid("restore archive changed during staging"));
    }
    let generation = mode::begin_native_adoption(root)?;
    let mut image = Connection::open(staging.join(DATABASE_FILENAME))?;
    image.pragma_update(None, "synchronous", "FULL")?;
    #[cfg(target_os = "macos")]
    image.pragma_update(None, "fullfsync", true)?;
    let transaction = image.transaction()?;
    // One transaction: the image never carries the new generation unfenced.
    crate::store::sharing::fence_restored_sharing_within(&transaction)?;
    let changed = transaction.execute(
        "UPDATE storage_identity SET generation=?1 WHERE singleton=1 AND instance_id=?2 AND node_id=?3 AND generation=?4",
        rusqlite::params![
            generation,
            manifest.instance_id,
            manifest.node_id,
            manifest.storage_generation
        ],
    )?;
    if changed != 1 {
        return Err(invalid(
            "restore source generation was not the verified generation",
        ));
    }
    transaction.commit()?;
    restore_test_crash(RestorePhase::Staging)?;
    image.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")?;
    let fingerprint = restore_content_fingerprint(&image)?;
    drop(image);
    super::durability::sync_regular(&staging.join(DATABASE_FILENAME))
        .map_err(|error| io("syncing prepared native restore", staging, error))?;
    mode::sync_directory(staging)?;
    mode::sync_directory(root)?;
    journal.generation = Some(generation);
    journal.target_fingerprint = Some(fingerprint);
    journal.phase = RestorePhase::Prepared;
    Ok(())
}

fn validate_restore_root(root: &Path, journal: &RestoreJournal) -> Result<(), StoreError> {
    for entry in std::fs::read_dir(root).map_err(|error| io("reading restore root", root, error))? {
        let entry = entry.map_err(|error| io("reading restore entry", root, error))?;
        let name = entry.file_name();
        let ordinary = [
            super::native::DIRECTORY_LOCK_FILENAME,
            "plurx.toml",
            mode::TRANSITION_FILENAME,
            mode::ADOPTION_FILENAME,
            mode::MANIFEST_FILENAME,
            DATABASE_FILENAME,
            "plurx.db-wal",
            "plurx.db-shm",
            "plurx.db-journal",
            NODE_ID_FILENAME,
        ];
        let key_is_owned = journal.credential_key_target.parent() == Some(root)
            && journal.credential_key_target.file_name() == Some(name.as_os_str());
        if !ordinary.iter().any(|allowed| name == *allowed)
            && name != journal.staging.as_str()
            && !key_is_owned
        {
            return Err(invalid(
                "pending restore root contains an unknown file; preserving it",
            ));
        }
        if entry
            .file_type()
            .map_err(|error| io("reading restore file type", &entry.path(), error))?
            .is_symlink()
        {
            return Err(invalid("pending restore root contains a symbolic path"));
        }
    }
    Ok(())
}

fn validate_restore_staging(staging: &Path, phase: RestorePhase) -> Result<(), StoreError> {
    for entry in
        std::fs::read_dir(staging).map_err(|error| io("reading restore staging", staging, error))?
    {
        let entry = entry.map_err(|error| io("reading staging entry", staging, error))?;
        let name = entry.file_name();
        let known = ARCHIVE_FILES
            .iter()
            .chain([&SUMS_FILENAME])
            .any(|known| name == *known)
            || (phase == RestorePhase::Staging && name == STAGED_JOURNAL_FILENAME);
        if !known
            || !entry
                .file_type()
                .map_err(|error| io("reading staging type", &entry.path(), error))?
                .is_file()
        {
            return Err(invalid(
                "restore staging contains an unknown or nonregular file",
            ));
        }
    }
    Ok(())
}

/// Resume only a known complete file or an exact prefix of this restore's
/// prepared bytes. Arbitrary existing native content is never truncated.
fn copy_owned_restore_file(source: &Path, target: &Path) -> Result<(), StoreError> {
    if !target.exists() {
        return copy_private_file(source, target);
    }
    require_file(target)?;
    if file_sha256(source)? == file_sha256(target)? {
        return Ok(());
    }
    let source_len = std::fs::metadata(source)
        .map_err(|error| io("reading prepared size", source, error))?
        .len();
    let target_len = std::fs::metadata(target)
        .map_err(|error| io("reading restored size", target, error))?
        .len();
    if target_len >= source_len {
        return Err(invalid("restore target contains different accepted bytes"));
    }
    let mut original =
        File::open(source).map_err(|error| io("opening prepared image", source, error))?;
    let mut partial =
        File::open(target).map_err(|error| io("opening partial image", target, error))?;
    let mut left = target_len;
    let mut expected = [0_u8; 64 * 1024];
    let mut actual = [0_u8; 64 * 1024];
    while left > 0 {
        let count = usize::try_from(left.min(expected.len() as u64))
            .map_err(|_| invalid("partial restore bound"))?;
        original
            .read_exact(&mut expected[..count])
            .map_err(|error| io("reading prepared prefix", source, error))?;
        partial
            .read_exact(&mut actual[..count])
            .map_err(|error| io("reading partial prefix", target, error))?;
        if expected[..count] != actual[..count] {
            return Err(invalid("partial restore differs from the prepared prefix"));
        }
        left -= count as u64;
    }
    drop(partial);
    let mut output = OpenOptions::new()
        .append(true)
        .open(target)
        .map_err(|error| io("resuming partial restore", target, error))?;
    std::io::copy(&mut original, &mut output)
        .and_then(|_| output.sync_all())
        .map_err(|error| io("finishing partial restore", target, error))?;
    Ok(())
}

/// Order-independent digest of every table's declaration and rows.
fn restore_content_fingerprint(connection: &Connection) -> Result<String, StoreError> {
    let tables = connection
        .prepare("SELECT name,sql FROM sqlite_master WHERE type='table' ORDER BY name")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut all = Sha256::new();
    for (name, sql) in tables {
        all.update((name.len() as u64).to_be_bytes());
        all.update(name.as_bytes());
        all.update(sql.unwrap_or_default().as_bytes());
        let quoted = name.replace('"', "\"\"");
        let mut statement = connection.prepare(&format!("SELECT * FROM \"{quoted}\""))?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        let mut digests = Vec::new();
        while let Some(row) = rows.next()? {
            let mut digest = Sha256::new();
            for column in 0..columns {
                match row.get_ref(column)? {
                    rusqlite::types::ValueRef::Null => digest.update([0]),
                    rusqlite::types::ValueRef::Integer(value) => {
                        digest.update([1]);
                        digest.update(value.to_be_bytes());
                    }
                    rusqlite::types::ValueRef::Real(value) => {
                        digest.update([2]);
                        digest.update(value.to_bits().to_be_bytes());
                    }
                    rusqlite::types::ValueRef::Text(value) => {
                        digest.update([3]);
                        digest.update((value.len() as u64).to_be_bytes());
                        digest.update(value);
                    }
                    rusqlite::types::ValueRef::Blob(value) => {
                        digest.update([4]);
                        digest.update((value.len() as u64).to_be_bytes());
                        digest.update(value);
                    }
                }
            }
            digests.push(format!("{:x}", digest.finalize()));
        }
        digests.sort_unstable();
        all.update((digests.len() as u64).to_be_bytes());
        for digest in digests {
            all.update(digest.as_bytes());
        }
    }
    Ok(format!("{:x}", all.finalize()))
}

#[cfg(test)]
thread_local! { static RESTORE_CRASH: std::cell::Cell<Option<RestorePhase>> = const { std::cell::Cell::new(None) }; }
fn restore_test_crash(phase: RestorePhase) -> Result<(), StoreError> {
    #[cfg(test)]
    if RESTORE_CRASH.with(|point| point.get() == Some(phase)) {
        RESTORE_CRASH.with(|point| point.set(None));
        return Err(invalid("injected native restore interruption"));
    }
    let _ = phase;
    Ok(())
}

struct ImageFacts {
    schema_version: i64,
    identity: LocalIdentity,
    generation: String,
    table_counts: BTreeMap<String, u64>,
}

fn image_facts(connection: &Connection) -> Result<ImageFacts, StoreError> {
    let integrity = connection
        .prepare("PRAGMA integrity_check")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if integrity != ["ok"] {
        return Err(invalid("native backup image failed integrity_check"));
    }
    if connection
        .prepare("PRAGMA foreign_key_check")?
        .query([])?
        .next()?
        .is_some()
    {
        return Err(invalid("native backup image has dangling foreign keys"));
    }
    let schema_version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if !(1..=SQLITE_SCHEMA_VERSION).contains(&schema_version) {
        return Err(invalid("native backup image has an unknown schema"));
    }
    let replicated: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('_metadata','cluster_meta')",
        [],
        |row| row.get(0),
    )?;
    if replicated != 0 {
        return Err(invalid(
            "replicated image cannot be declared a native backup",
        ));
    }
    let (instance_id, node_id, generation): (String, String, String) = connection
        .query_row(
            "SELECT instance_id,node_id,generation FROM storage_identity WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| invalid("native backup image has no storage identity"))?;
    let instance: Option<String> = connection
        .query_row(
            "SELECT value FROM settings WHERE key='instance.id'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if instance.as_deref() != Some(instance_id.as_str())
        || uuid::Uuid::parse_str(&generation).is_err()
        || instance_id.is_empty()
        || node_id.is_empty()
    {
        return Err(invalid(
            "native backup identity/generation is not bound to its database",
        ));
    }
    let tables = connection
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut table_counts = BTreeMap::new();
    for table in tables {
        let quoted = table.replace('"', "\"\"");
        let count: i64 =
            connection.query_row(&format!("SELECT count(*) FROM \"{quoted}\""), [], |row| {
                row.get(0)
            })?;
        table_counts.insert(
            table,
            u64::try_from(count).map_err(|_| invalid("negative native backup row count"))?,
        );
    }
    Ok(ImageFacts {
        schema_version,
        identity: LocalIdentity {
            instance_id,
            node_id,
        },
        generation,
        table_counts,
    })
}

fn require_file(path: &Path) -> Result<(), StoreError> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| io("inspecting", path, error))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(invalid(format!(
            "{} is not a regular owned file",
            path.display()
        )));
    }
    Ok(())
}

fn copy_private_file(source: &Path, target: &Path) -> Result<(), StoreError> {
    require_file(source)?;
    let mut input = File::open(source).map_err(|error| io("opening", source, error))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut output = options
        .open(target)
        .map_err(|error| io("creating", target, error))?;
    std::io::copy(&mut input, &mut output)
        .and_then(|_| output.sync_all())
        .map_err(|error| io("copying", target, error))?;
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|error| io("creating", path, error))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| io("writing", path, error))
}

fn file_sha256(path: &Path) -> Result<String, StoreError> {
    let mut input = File::open(path).map_err(|error| io("hashing", path, error))?;
    let mut digest = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    loop {
        let read = input
            .read(&mut bytes)
            .map_err(|error| io("hashing", path, error))?;
        if read == 0 {
            break;
        }
        digest.update(&bytes[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn invalid(reason: impl std::fmt::Display) -> StoreError {
    StoreError::Migration(format!("native backup refused: {reason}"))
}
fn io(action: &str, path: &Path, error: impl std::fmt::Display) -> StoreError {
    invalid(format!("{action} {}: {error}", path.display()))
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
