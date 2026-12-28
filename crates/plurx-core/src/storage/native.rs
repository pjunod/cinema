//! Native SQLite bootstrap. No consensus client, membership or vote is created.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use crate::config::Config;
use crate::error::StoreError;
use crate::secrets::{self, CredentialKey};
use crate::store::{SettingsStore, SharingPurposeKeyStore, SharingStore, SqliteStore, Store};

use super::identity::{initialize_local_identity, LocalIdentity};
use super::mode::{StorageManifest, StorageMode};

pub const DATABASE_FILENAME: &str = "plurx.db";
pub const DIRECTORY_LOCK_FILENAME: &str = ".plurxd.lock";
const LOCK_WINDOW: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(50);

/// One directory owner, shared by handles belonging to that same runtime.
/// The lock name is also understood by existing clustered releases.
#[derive(Clone)]
pub struct NativeDirectoryLock {
    _file: Arc<File>,
    data_dir: PathBuf,
}

impl NativeDirectoryLock {
    pub async fn acquire(data_dir: &Path) -> Result<Self, StoreError> {
        let started = tokio::time::Instant::now();
        loop {
            match Self::try_acquire(data_dir) {
                Ok(lock) => return Ok(lock),
                Err(error) if is_lock_busy(&error) && started.elapsed() < LOCK_WINDOW => {
                    tokio::time::sleep(
                        LOCK_RETRY.min(LOCK_WINDOW.saturating_sub(started.elapsed())),
                    )
                    .await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub fn try_acquire(data_dir: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(data_dir)
            .map_err(|error| io("creating data directory", data_dir, error))?;
        let data_dir = std::fs::canonicalize(data_dir)
            .map_err(|error| io("resolving data directory", data_dir, error))?;
        let path = data_dir.join(DIRECTORY_LOCK_FILENAME);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let mut file = options
            .open(&path)
            .map_err(|error| io("opening lock", &path, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| io("reading lock", &path, error))?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(StoreError::Identity(
                    "storage lock refuses reparse points".to_owned(),
                ));
            }
        }
        if !metadata.is_file() {
            return Err(StoreError::Identity(
                "storage lock must be a regular file".to_owned(),
            ));
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                // The kernel lock remains the authority. The bounded PID
                // record only distinguishes a genuine double start from an
                // in-process retained handle in the operator's diagnostic.
                let recorded = file.rewind().ok().and_then(|()| {
                    let mut text = String::new();
                    Read::take(&mut file, 128).read_to_string(&mut text).ok()?;
                    text.trim().parse::<u32>().ok().filter(|pid| *pid != 0)
                });
                let owner = match recorded {
                    Some(pid) if pid == std::process::id() => format!(
                        "still locked inside this plurxd process (recorded pid {pid})"
                    ),
                    Some(pid) => format!(
                        "another plurxd process already owns the data directory (recorded pid {pid})"
                    ),
                    None => "lock holder not recorded".to_owned(),
                };
                return Err(StoreError::Identity(format!(
                    "native storage directory is busy: {owner}: {}",
                    data_dir.display()
                )));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(io("locking", &path, error)),
        }
        // Diagnostic only; the held descriptor is the authority.
        if let Err(error) = file
            .set_len(0)
            .and_then(|()| file.rewind())
            .and_then(|()| writeln!(file, "{}", std::process::id()))
            .and_then(|()| file.flush())
        {
            tracing::debug!(%error, "native storage lock holder diagnostic could not be recorded");
        }
        Ok(Self {
            _file: Arc::new(file),
            data_dir,
        })
    }

    /// Transfer the one owned descriptor to the existing cluster adapter.
    /// Refuse if another runtime handle still owns this directory lease.
    pub fn into_locked_file(self) -> Result<File, StoreError> {
        Arc::try_unwrap(self._file).map_err(|_| {
            StoreError::Identity("storage directory lock still has another live owner".to_owned())
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Keep this directory locked until the process exits, however many
    /// handles are dropped first. See [`retain_lock_until_process_exit`].
    pub fn retain_until_process_exit(&self) -> Result<(), StoreError> {
        retain_lock_until_process_exit(&self._file)
    }
}

/// Leak one duplicate of a held installation lock, so only the kernel releases
/// it, when the process ends.
///
/// Startup reads a newly acquired lock as proof that the previous daemon has
/// exited (`resource_custody::planning_exit`). A graceful shutdown drops the
/// store, and with it every owned handle, while the runtime can still be
/// finishing blocking work; without this the next daemon could start and settle
/// jobs the old one was still touching. Only the daemon calls this: a library
/// caller that reopens a directory in one process must release it by dropping.
pub(crate) fn retain_lock_until_process_exit(file: &File) -> Result<(), StoreError> {
    let retained = file.try_clone().map_err(|error| {
        StoreError::Migration(format!(
            "retaining the installation lock until process exit: {error}"
        ))
    })?;
    std::mem::forget(retained);
    Ok(())
}

fn is_lock_busy(error: &StoreError) -> bool {
    matches!(error, StoreError::Identity(message) if message.starts_with("native storage directory is busy:"))
}

/// Native application services and their lifetime directory lease.
pub struct NativeStoreHandle {
    pub sqlite: Arc<SqliteStore>,
    pub store: Arc<dyn Store>,
    pub identity: LocalIdentity,
    pub credential_key: Arc<CredentialKey>,
    pub data_dir: PathBuf,
    pub directory_lock: NativeDirectoryLock,
    pub source_authority: crate::sharing_source_sessions::LocalSourceAuthority,
    resource_custody_startup_consumed: bool,
}

impl NativeStoreHandle {
    /// Open resource custody once using the lock this runtime actually holds.
    pub fn resource_custody_options(
        &mut self,
        data_dir: PathBuf,
        excluded_roots: Vec<PathBuf>,
        installation: crate::resource_custody::InstallationContext,
    ) -> Result<crate::resource_custody::OpenOptions, StoreError> {
        if self.resource_custody_startup_consumed {
            return Err(StoreError::Migration(
                "resource custody startup owner already consumed".into(),
            ));
        }
        self.resource_custody_startup_consumed = true;
        crate::resource_custody::OpenOptions::from_daemon_startup(
            data_dir,
            excluded_roots,
            installation,
            crate::adaptive_resources::runtime::daemon_owner(
                self.identity.node_id.clone(),
                self.identity.instance_id.clone(),
            ),
            &self.directory_lock._file,
        )
    }
}

pub(crate) struct NativeStoreParts {
    pub sqlite: Arc<SqliteStore>,
    pub store: Arc<dyn Store>,
    pub identity: LocalIdentity,
    pub credential_key: Arc<CredentialKey>,
}

/// Convenience adapter for the present configuration layout. The actual
/// native opener accepts explicit native paths, independent of cluster config.
pub async fn open_native_store(config: &Config) -> Result<NativeStoreHandle, StoreError> {
    open_native_store_at(&config.storage.data_dir, &config.credential_key_path()).await
}

pub async fn open_native_store_locked(
    config: &Config,
    directory_lock: NativeDirectoryLock,
) -> Result<NativeStoreHandle, StoreError> {
    open_native_store_at_locked(
        &config.storage.data_dir,
        &config.credential_key_path(),
        directory_lock,
    )
    .await
}

pub async fn open_native_store_at(
    data_dir: &Path,
    credential_key_path: &Path,
) -> Result<NativeStoreHandle, StoreError> {
    let directory_lock = NativeDirectoryLock::acquire(data_dir).await?;
    open_native_store_at_locked(data_dir, credential_key_path, directory_lock).await
}

pub async fn open_native_store_at_locked(
    data_dir: &Path,
    credential_key_path: &Path,
    directory_lock: NativeDirectoryLock,
) -> Result<NativeStoreHandle, StoreError> {
    let (canonical, generation, parts) =
        open_validated_native_parts(data_dir, credential_key_path, &directory_lock).await?;
    let source_authority = parts
        .sqlite
        .publish_native_source_authority(
            &parts.identity.node_id,
            &generation,
            &parts.credential_key,
        )
        .await?;
    use crate::store::sharing_purpose_keys::PurposeKeyInstallation;
    if crate::store::sharing_purpose_keys::install_native_purpose_keys(
        parts.sqlite.as_ref(),
        &parts.credential_key,
        &source_authority,
    )
    .await?
        != PurposeKeyInstallation::Ready
    {
        return Err(StoreError::Identity(
            "native Source purpose key installation did not retain the boot authority".into(),
        ));
    }
    if !crate::store::sharing_source_sessions::native_layout_ready(parts.sqlite.as_ref()).await? {
        return Err(StoreError::Migration(
            "native Source layout is incomplete".into(),
        ));
    }
    Ok(NativeStoreHandle {
        sqlite: parts.sqlite,
        store: parts.store,
        identity: parts.identity,
        credential_key: parts.credential_key,
        data_dir: canonical,
        directory_lock,
        source_authority,
        resource_custody_startup_consumed: false,
    })
}

/// Validate the image under its directory lease. Offline restore uses this
/// boundary before issuing any new runtime Source or purpose-key authority.
pub(super) async fn open_validated_native_parts(
    data_dir: &Path,
    credential_key_path: &Path,
    directory_lock: &NativeDirectoryLock,
) -> Result<(PathBuf, String, NativeStoreParts), StoreError> {
    let canonical = std::fs::canonicalize(data_dir)
        .map_err(|error| io("resolving data directory", data_dir, error))?;
    if canonical != directory_lock.data_dir {
        return Err(StoreError::Identity(
            "native store received a different directory's lock".to_owned(),
        ));
    }
    let data_dir = canonical.as_path();
    validate_native_authority(directory_lock)?;
    let generation = super::mode::begin_native_adoption(data_dir)?;
    let parts = open_parts_at_retaining(
        data_dir,
        credential_key_path,
        Some(Arc::new(directory_lock.clone())),
    )
    .await?;
    super::mode::finish_native_adoption(data_dir, &parts.identity, &generation)?;
    Ok((canonical, generation, parts))
}

pub use super::native_retirement::{
    has_cluster_admission, legacy_retirement_in_progress, prepare_legacy_root_for_native,
    RETIRED_CLUSTER_PREFIX,
};

/// Decide whether this directory may be opened as native storage.
///
/// A directory with a native manifest must match it. A directory last owned
/// by the single-node replicated runtime is not converted: its entries are
/// renamed, intact, into `retired-cluster-<millis>/` beside them and native
/// storage starts empty. Nothing is opened, rewritten or deleted, so the old
/// root can be restored by renaming it back under a cluster build. The caller
/// has already refused any configured cluster; a member of a real cluster
/// never reaches native storage.
fn validate_native_authority(lock: &NativeDirectoryLock) -> Result<(), StoreError> {
    let data_dir = lock.data_dir();
    match std::fs::symlink_metadata(data_dir.join(super::mode::TRANSITION_FILENAME)) {
        Ok(_) => {
            return Err(StoreError::Migration(
                "storage transition is incomplete; native startup cannot bypass it".to_owned(),
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io("inspecting storage transition", data_dir, error)),
    }
    match StorageManifest::read(data_dir)? {
        Some(manifest) if manifest.mode == StorageMode::Sqlite => {
            if legacy_retirement_in_progress(data_dir)? {
                return Err(StoreError::Migration(
                    "native authority conflicts with unfinished legacy retirement".to_owned(),
                ));
            }
            manifest.validate_sqlite(data_dir)?;
            let path = data_dir.join(super::identity::NODE_ID_FILENAME);
            let node = super::identity::read_node_id(&path)
                .map_err(|error| io("validating committed node identity", &path, error))?;
            if node != manifest.node_id {
                return Err(StoreError::Identity(
                    "committed native node identity does not match its manifest".to_owned(),
                ));
            }
            Ok(())
        }
        Some(_) => Err(StoreError::Migration(
            "this directory is owned by clustered storage".to_owned(),
        )),
        None if prepare_legacy_root_for_native(lock)? => Ok(()),
        None => Err(StoreError::Migration(
            "legacy cluster ownership is incomplete or admitted".to_owned(),
        )),
    }
}

pub(super) async fn open_parts_at_retaining(
    data_dir: &Path,
    credential_key_path: &Path,
    lifetime_guard: Option<Arc<dyn Send + Sync>>,
) -> Result<NativeStoreParts, StoreError> {
    std::fs::create_dir_all(data_dir)
        .map_err(|error| io("creating data directory", data_dir, error))?;
    let sqlite = match lifetime_guard {
        Some(guard) => {
            SqliteStore::open_with_lifetime_guard(&data_dir.join(DATABASE_FILENAME), guard)?
        }
        None => SqliteStore::open(&data_dir.join(DATABASE_FILENAME))?,
    };
    let instance_id = sqlite.instance_id().await?;
    let identity = initialize_local_identity(data_dir, &instance_id)?;
    if identity.node_id != instance_id {
        let legacy_rows = sqlite.local_ownership_rows(&instance_id).await?;
        if legacy_rows > 0 {
            return Err(StoreError::Identity(format!(
                "node.id {} differs from instance.id {instance_id}, but {legacy_rows} cache or offline row(s) still use instance.id; refusing to strand owned bytes", identity.node_id)));
        }
        tracing::warn!(node_id = %identity.node_id, instance_id,
            "using a node-local identity distinct from instance.id");
    }
    let credential_key = open_credential_key_for(credential_key_path, &sqlite, &identity).await?;
    sqlite.migrate_trakt_credentials(&credential_key).await?;
    let sqlite = Arc::new(sqlite);
    Ok(NativeStoreParts {
        store: sqlite.clone(),
        sqlite,
        identity,
        credential_key: Arc::new(credential_key),
    })
}

/// Called only under the native directory owner's startup boundary, so no
/// other process can mint or swap the key file meanwhile. A lost or mismatched
/// key fails before any replacement key can be minted. Standalone has one
/// writer behind the directory lock, so it takes no cluster census claim.
pub(crate) async fn open_credential_key_for(
    path: &Path,
    sqlite: &SqliteStore,
    _identity: &LocalIdentity,
) -> Result<CredentialKey, StoreError> {
    sqlite.inspect_sharing_purpose_material().await?;
    let mut census = sqlite.sealed_trakt_row_census().await?;
    census.merge(sqlite.sharing_sealed_census().await?);
    census.merge(sqlite.sealed_plex_row_census().await?);
    let key = secrets::open_credential_key(path, &census)
        .map_err(|error| StoreError::Identity(error.to_string()))?;
    sqlite.verify_sharing_purpose_material(&key).await?;
    tracing::debug!(key_id = %key.id(), wrapped_rows = census.sealed_rows(),
        "opened the node-local credential key");
    Ok(key)
}

fn io(action: &str, path: &Path, error: impl std::fmt::Display) -> StoreError {
    StoreError::Identity(format!("{action} {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn directory_lock_refuses_symlinks_without_truncating_the_target() {
        let directory = tempfile::tempdir().expect("native directory");
        let target = directory.path().join("must-stay");
        std::fs::write(&target, b"preserve").expect("sentinel");
        std::os::unix::fs::symlink(&target, directory.path().join(DIRECTORY_LOCK_FILENAME))
            .expect("lock symlink");
        assert!(NativeDirectoryLock::try_acquire(directory.path()).is_err());
        assert_eq!(
            std::fs::read(&target).expect("preserved sentinel"),
            b"preserve"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_resource_custody_retains_the_directory_lock_until_its_owner_drops() {
        use crate::resource_custody::InstallationContext;

        let root = crate::test_tempdir().expect("native store directory");
        let mut handle = open_native_store_at(root.path(), &root.path().join("credentials.key"))
            .await
            .expect("native store");
        let options = handle
            .resource_custody_options(
                root.path().to_owned(),
                Vec::new(),
                InstallationContext::FirstInstallation,
            )
            .expect("custody options from the real owner");
        assert!(handle
            .resource_custody_options(
                root.path().to_owned(),
                Vec::new(),
                InstallationContext::FirstInstallation
            )
            .is_err());
        handle.sqlite.close().await.expect("close native store");
        drop(handle);
        assert!(NativeDirectoryLock::try_acquire(root.path()).is_err());
        drop(options);
        assert!(NativeDirectoryLock::try_acquire(root.path()).is_ok());
    }

    #[tokio::test]
    async fn native_store_restarts_with_the_same_identity_and_excludes_other_daemons() {
        let directory = tempfile::tempdir().expect("native directory");
        let key = directory.path().join("credentials.key");
        let first = open_native_store_at(directory.path(), &key)
            .await
            .expect("native boot");
        let identity = first.identity.clone();
        assert!(NativeDirectoryLock::try_acquire(directory.path()).is_err());
        assert!(!directory.path().join("hiqlite").exists());
        drop(first);
        let restarted = open_native_store_at(directory.path(), &key)
            .await
            .expect("native restart");
        assert_eq!(restarted.identity, identity);
    }

    #[tokio::test]
    async fn native_boot_refuses_missing_key_for_linked_plex_account() {
        use crate::domain::PlexAccountLink;
        use crate::secrets::PlexSecret;

        let root = crate::test_tempdir().expect("native directory");
        let key_path = root.path().join("credentials.key");
        let lock = NativeDirectoryLock::acquire(root.path())
            .await
            .expect("native directory lock");
        // Open the image before runtime purpose keys are installed so the
        // Plex link is the only sealed credential the next boot will find.
        let (_, _, parts) = open_validated_native_parts(root.path(), &key_path, &lock)
            .await
            .expect("validate native image");
        assert_eq!(
            parts
                .sqlite
                .sharing_sealed_census()
                .await
                .expect("read native sharing credential census")
                .sealed_rows(),
            0
        );
        assert_eq!(
            parts
                .sqlite
                .sealed_trakt_row_census()
                .await
                .expect("read native Trakt credential census")
                .sealed_rows(),
            0
        );
        let user = parts
            .store
            .create_user("plex-user", "hash", false)
            .await
            .expect("user");
        let account_uuid = "test-account";
        let token = parts
            .credential_key
            .seal_plex(
                PlexSecret::Account {
                    user_id: user.id,
                    account_uuid,
                },
                "test-token",
            )
            .expect("seal test token");
        parts
            .store
            .put_plex_account(&PlexAccountLink {
                user_id: user.id,
                account_uuid: account_uuid.into(),
                username: "plex-user".into(),
                token,
                linked_at_ms: 1,
                last_checked_at_ms: 0,
                last_error: None,
            })
            .await
            .expect("link account");
        drop(parts);
        drop(lock);

        std::fs::remove_file(&key_path).expect("remove the test credential key");
        assert!(matches!(
            open_native_store_at(root.path(), &key_path).await,
            Err(StoreError::Identity(message)) if message.contains("1 stored outbound credential")
        ));
        assert!(!key_path.exists());
    }

    #[tokio::test]
    async fn cloned_native_writers_retain_the_directory_lease_after_handle_drop() {
        let directory = tempfile::tempdir().expect("native directory");
        let handle =
            open_native_store_at(directory.path(), &directory.path().join("credentials.key"))
                .await
                .expect("native startup");
        let sqlite = Arc::clone(&handle.sqlite);
        let store = Arc::clone(&handle.store);
        drop(handle);
        assert!(NativeDirectoryLock::try_acquire(directory.path()).is_err());
        store
            .put_setting("lease.test", "retained writer")
            .await
            .expect("original writer remains owned");
        drop(store);
        assert!(
            NativeDirectoryLock::try_acquire(directory.path()).is_err(),
            "raw SQLite owner also pins authority"
        );
        drop(sqlite);
        let next = NativeDirectoryLock::try_acquire(directory.path())
            .expect("last writer drop releases ownership");
        drop(next);
    }

    #[tokio::test]
    async fn committed_native_identity_loss_or_mismatch_refuses_without_rewriting_data() {
        for missing in [true, false] {
            let root = tempfile::tempdir().expect("identity fixture");
            let key = root.path().join("credentials.key");
            let handle = open_native_store_at(root.path(), &key)
                .await
                .expect("native authority");
            drop(handle);
            let database =
                std::fs::read(root.path().join(DATABASE_FILENAME)).expect("committed image");
            let master = std::fs::read(&key).expect("master key");
            let node = root.path().join(super::super::identity::NODE_ID_FILENAME);
            if missing {
                std::fs::remove_file(&node).expect("missing node fixture");
            } else {
                std::fs::write(&node, uuid::Uuid::new_v4().to_string())
                    .expect("wrong node fixture");
            }
            assert!(open_native_store_at(root.path(), &key).await.is_err());
            assert_eq!(
                std::fs::read(root.path().join(DATABASE_FILENAME)).expect("unchanged image"),
                database
            );
            assert_eq!(std::fs::read(&key).expect("unchanged master"), master);
            assert_eq!(node.exists(), !missing);
        }
    }

    #[tokio::test]
    async fn a_single_node_cluster_root_is_moved_aside_intact_and_native_starts_empty() {
        let directory = tempfile::tempdir().expect("native directory");
        let data = directory.path();
        crate::testfixtures::legacy_private_singleton(data);
        let replica = "hiqlite/state_machine/db/plurx.db";
        let activation = "hiqlite-activated.json";
        let original_replica = std::fs::read(data.join(replica)).expect("original replica");
        let original_activation =
            std::fs::read(data.join(activation)).expect("original activation");
        let original_rollback =
            std::fs::read(data.join(DATABASE_FILENAME)).expect("original rollback source");
        std::fs::write(data.join("secret_raft"), b"raft").expect("raft secret");
        let key = data.join("credentials.key");

        let handle = open_native_store_at(data, &key)
            .await
            .expect("native startup after retiring the cluster root");
        handle
            .store
            .put_setting("native.fresh", "yes")
            .await
            .expect("fresh native writes");
        drop(handle);

        let retired: Vec<_> = std::fs::read_dir(data)
            .expect("data dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(RETIRED_CLUSTER_PREFIX)
            })
            .map(|entry| entry.path())
            .collect();
        assert_eq!(retired.len(), 1, "exactly one retired root");
        let retired = &retired[0];
        assert_eq!(
            std::fs::read(retired.join(replica)).expect("replica kept"),
            original_replica
        );
        assert_eq!(
            std::fs::read(retired.join(DATABASE_FILENAME)).expect("stale source kept"),
            original_rollback
        );
        assert_eq!(
            std::fs::read(retired.join(activation)).expect("activation kept"),
            original_activation
        );
        assert_eq!(
            std::fs::read(retired.join("secret_raft")).expect("secret kept"),
            b"raft"
        );
        assert!(!data.join("hiqlite").exists());
        assert!(!data.join(activation).exists());

        let restarted = open_native_store_at(data, &key)
            .await
            .expect("native restart");
        assert_eq!(
            restarted
                .store
                .get_setting("native.fresh")
                .await
                .expect("read"),
            Some("yes".to_owned()),
            "the restart adopts the fresh native database, not the retired one"
        );
    }

    #[tokio::test]
    async fn a_native_directory_without_cluster_markers_retires_nothing() {
        let directory = tempfile::tempdir().expect("native directory");
        let key = directory.path().join("credentials.key");
        drop(
            open_native_store_at(directory.path(), &key)
                .await
                .expect("first boot"),
        );
        drop(
            open_native_store_at(directory.path(), &key)
                .await
                .expect("second boot"),
        );
        assert!(!std::fs::read_dir(directory.path())
            .expect("data dir")
            .filter_map(Result::ok)
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(RETIRED_CLUSTER_PREFIX)));
    }

    #[test]
    fn a_retained_native_lock_names_this_process_without_inventing_another_daemon() {
        let directory = tempfile::tempdir().expect("directory");
        let _owner = NativeDirectoryLock::try_acquire(directory.path()).expect("owner");
        let error = NativeDirectoryLock::try_acquire(directory.path())
            .err()
            .expect("same-process contender must be refused");
        assert!(super::is_lock_busy(&error));
        let refusal = error.to_string();
        assert!(!refusal.contains("another plurxd process"));
        #[cfg(unix)]
        assert!(refusal.contains(&format!(
            "still locked inside this plurxd process (recorded pid {})",
            std::process::id()
        )));
        #[cfg(windows)]
        assert!(refusal.contains("native storage directory is busy: lock holder not recorded:"));
    }

    #[tokio::test]
    async fn a_different_directory_lock_cannot_open_native_storage() {
        let first = tempfile::tempdir().expect("first directory");
        let second = tempfile::tempdir().expect("second directory");
        let lock = NativeDirectoryLock::acquire(first.path())
            .await
            .expect("lock");
        let result = open_native_store_at_locked(
            second.path(),
            &second.path().join("credentials.key"),
            lock,
        )
        .await;
        assert!(result.is_err());
        assert!(!second.path().join(DATABASE_FILENAME).exists());
    }
}
