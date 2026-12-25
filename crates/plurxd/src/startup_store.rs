//! Select the storage owner before constructing application services.
use std::sync::Arc;

use anyhow::{ensure, Context};
use plurx_core::config::Config;
use plurx_core::error::StoreError;
use plurx_core::secrets::CredentialKey;
use plurx_core::storage::{
    mode::{StorageManifest, StorageMode, TRANSITION_FILENAME},
    native::{legacy_retirement_in_progress, prepare_legacy_root_for_native},
    open_native_store_locked,
    sqlite_temp::use_data_dir_for_sqlite_temp,
    LocalIdentity, NativeDirectoryLock, NativeStoreHandle,
};
use plurx_core::store::{AppliedView, CatalogueReader, Store};

use crate::{cluster::ClusterParts, StartupObservationHttp};

pub(crate) const CLUSTER_BUILD_REQUIRED: &str =
    "cluster configuration requires a cluster-enabled plurxd build";

pub(crate) fn validate_runtime_config(config: &Config) -> anyhow::Result<()> {
    if config.cluster.requests_cluster() {
        ensure!(cfg!(feature = "cluster"), CLUSTER_BUILD_REQUIRED);
        config.validate_cluster_runtime()?;
    }
    Ok(())
}

pub(crate) enum StartupStore {
    Native(Box<NativeStoreHandle>),
    #[cfg(feature = "cluster")]
    Clustered(Box<plurx_core::cluster::migration::SelectedStore>),
}

pub(crate) struct PreparedStore {
    pub(crate) source_layout_ready: bool,
    pub(crate) store: Arc<dyn Store>,
    pub(crate) cluster_parts: ClusterParts,
    pub(crate) catalogue: CatalogueReader,
    pub(crate) applied: AppliedView,
    pub(crate) identity: LocalIdentity,
    pub(crate) credential_key: Arc<CredentialKey>,
    pub(crate) backup_source: Option<plurxd_app::backup::BackupSource>,
}

impl StartupStore {
    pub(crate) async fn open(
        config: &Config,
        observation: &StartupObservationHttp,
    ) -> anyhow::Result<Self> {
        validate_runtime_config(config)?;
        let lock = NativeDirectoryLock::acquire(&config.storage.data_dir).await?;
        // Before the first connection of either backend: a migration can need
        // a temporary file, and the service sandbox leaves nowhere else for it.
        use_data_dir_for_sqlite_temp(lock.data_dir());
        let transition = lock.data_dir().join(TRANSITION_FILENAME);
        match std::fs::symlink_metadata(&transition) {
            Ok(_) => anyhow::bail!("storage transition is incomplete"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("inspecting the storage transition"),
        }
        let manifest = StorageManifest::read(lock.data_dir())?;
        let configured = config.cluster.requests_cluster();
        let clustered = configured
            || match manifest.as_ref().map(|record| record.mode) {
                Some(mode) => mode == StorageMode::Cluster,
                None => !prepare_legacy_root_for_native(&lock)
                    .context("checking legacy cluster admission")?,
            };
        if clustered {
            ensure!(
                !legacy_retirement_in_progress(lock.data_dir())?,
                "legacy private singleton retirement is in progress; finish a standalone startup first"
            );
            ensure!(
                !manifest
                    .as_ref()
                    .is_some_and(|record| record.mode == StorageMode::Sqlite),
                "this directory is owned by native SQLite storage"
            );
            #[cfg(feature = "cluster")]
            {
                let observer = crate::cluster::StartupClockAdapter(observation);
                let selected = Box::pin(
                    plurx_core::cluster::migration::select_daemon_store_observing_locked(
                        config,
                        Some(&observer),
                        lock,
                    ),
                )
                .await?;
                return Ok(Self::Clustered(Box::new(selected)));
            }
            #[cfg(not(feature = "cluster"))]
            anyhow::bail!("cluster storage requires a cluster-enabled plurxd build");
        }
        #[cfg(not(feature = "cluster"))]
        let _ = observation;
        Ok(Self::Native(Box::new(
            open_native_store_locked(config, lock).await?,
        )))
    }

    pub(crate) fn log_backend(&self) {
        match self {
            Self::Native(_) => tracing::info!("durable state: native SQLite"),
            #[cfg(feature = "cluster")]
            Self::Clustered(selected) => match selected.backend {
                plurx_core::cluster::migration::SelectedBackend::Replicated => {
                    tracing::info!(target: "plurx::cluster", "durable state: replicated store");
                }
                plurx_core::cluster::migration::SelectedBackend::SqliteRecovery => {
                    tracing::warn!(target: "plurx::cluster",
                        "durable state: unreplicated SQLite, recovering from an interrupted activation; this boot is not replicated and the next restart retries the import");
                }
            },
        }
    }

    pub(crate) async fn prepare(&mut self) -> Result<PreparedStore, StoreError> {
        match self {
            Self::Native(handle) => Ok(PreparedStore {
                source_layout_ready: true,
                store: Arc::clone(&handle.store),
                cluster_parts: ClusterParts::native(handle),
                catalogue: CatalogueReader::authority(Arc::clone(&handle.store)),
                applied: AppliedView::authority(Arc::clone(&handle.store)),
                identity: handle.identity.clone(),
                credential_key: Arc::clone(&handle.credential_key),
                backup_source: Some(plurxd_app::backup::BackupSource::Native {
                    sqlite: Arc::clone(&handle.sqlite),
                    identity: handle.identity.clone(),
                }),
            }),
            #[cfg(feature = "cluster")]
            Self::Clustered(selected) => Ok(PreparedStore {
                source_layout_ready: selected.prepare_source_schema_before_serving().await?,
                store: Arc::clone(&selected.store),
                cluster_parts: ClusterParts::of(selected),
                catalogue: selected.catalogue_reader(),
                applied: selected.applied_view(),
                identity: application_identity(&selected.identity),
                credential_key: Arc::clone(&selected.credential_key),
                backup_source: crate::cluster::backup_source(selected)
                    .map(plurxd_app::backup::BackupSource::Replicated),
            }),
        }
    }

    pub(crate) fn resource_custody_options(
        &mut self,
        data_dir: std::path::PathBuf,
        excluded_roots: Vec<std::path::PathBuf>,
        installation: plurx_core::resource_custody::InstallationContext,
    ) -> Result<plurx_core::resource_custody::OpenOptions, StoreError> {
        match self {
            Self::Native(handle) => {
                handle.resource_custody_options(data_dir, excluded_roots, installation)
            }
            #[cfg(feature = "cluster")]
            Self::Clustered(selected) => {
                selected.resource_custody_options(data_dir, excluded_roots, installation)
            }
        }
    }

    /// Hold the installation lock until this process exits. The next daemon
    /// takes the lock as proof that this one is gone, so dropping the store
    /// must not release it.
    pub(crate) fn retain_installation_lock_until_exit(&self) -> Result<(), StoreError> {
        match self {
            Self::Native(handle) => handle.directory_lock.retain_until_process_exit(),
            #[cfg(feature = "cluster")]
            Self::Clustered(selected) => selected.retain_daemon_lock_until_process_exit(),
        }
    }

    pub(crate) async fn shutdown(&self) -> Result<(), StoreError> {
        match self {
            Self::Native(handle) => handle.sqlite.close().await,
            #[cfg(feature = "cluster")]
            Self::Clustered(selected) => selected.shutdown().await,
        }
    }
}

#[cfg(feature = "cluster")]
pub(crate) fn application_identity(
    identity: &plurx_core::cluster::ClusterIdentity,
) -> LocalIdentity {
    LocalIdentity {
        instance_id: identity.cluster_id.clone(),
        node_id: identity.node_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packaged unit makes `/tmp`, `/var/tmp` and the working directory
    /// read-only, so a store opened before this fails its first migrations. An
    /// unfinished transition stops startup just short of opening a store, which
    /// proves the order. The setting is process-wide, hence the child process.
    #[tokio::test]
    async fn startup_places_sqlite_temporary_files_in_the_data_directory() {
        const CHILD_ROOT: &str = "PLURX_SQLITE_TEMP_CHILD_ROOT";
        let Some(root) = std::env::var_os(CHILD_ROOT).map(std::path::PathBuf::from) else {
            let root = crate::test_tempdir().expect("native test root");
            let thread = std::thread::current();
            let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args(["--exact", thread.name().expect("named test"), "--nocapture"])
                .env(CHILD_ROOT, root.path())
                .env_remove("SQLITE_TMPDIR")
                .status()
                .expect("test child");
            assert!(status.success());
            assert!(root.path().join("checked").is_file(), "the child ran");
            return;
        };
        std::fs::write(root.join(TRANSITION_FILENAME), "{}").expect("unfinished transition");
        let mut config = Config::default();
        config.storage.data_dir = root.clone();
        let observation = StartupObservationHttp::new(config.server.bind);
        let error = StartupStore::open(&config, &observation)
            .await
            .err()
            .expect("startup stops before opening a store");
        assert!(error.to_string().contains("transition is incomplete"));
        assert!(!root.join("plurx.db").exists());
        let directory: String = rusqlite::Connection::open_in_memory()
            .expect("probe connection")
            .query_row("PRAGMA temp_store_directory", [], |row| row.get(0))
            .expect("startup names a temporary directory");
        assert_eq!(
            std::path::PathBuf::from(directory),
            root.canonicalize().expect("canonical data directory")
        );
        std::fs::write(root.join("checked"), "").expect("completion receipt");
    }

    #[tokio::test]
    async fn native_startup_owns_sqlite_and_exposes_source_authority() {
        let root = crate::test_tempdir().expect("native test root");
        let mut config = Config::default();
        config.storage.data_dir = root.path().to_owned();
        config.cluster.credential_key_file = root.path().join("native-credentials.key");
        let observation = StartupObservationHttp::new(config.server.bind);
        let mut selected = StartupStore::open(&config, &observation)
            .await
            .expect("native open");
        let mut prepared = selected.prepare().await.expect("native preparation");
        assert!(matches!(
            &prepared.backup_source,
            Some(plurxd_app::backup::BackupSource::Native { .. })
        ));
        assert!(prepared.source_layout_ready);
        assert!(config.credential_key_path().is_file());
        assert!(!root.path().join("hiqlite").exists());
        assert!(!observation.observing_clock().await);
        assert!(NativeDirectoryLock::try_acquire(root.path()).is_err());
        let cluster_parts =
            std::mem::replace(&mut prepared.cluster_parts, ClusterParts::SqliteRecovery);
        let cluster = crate::cluster::Cluster::compose(cluster_parts, &prepared.applied);
        assert!(cluster.native_source_boot().is_some());
        assert!(cluster.try_restart_admission().await.is_some());
        assert!(cluster.observations().live_wal().is_none());
        assert!(cluster
            .observations()
            .timing_prometheus(std::time::Duration::ZERO)
            .is_empty());
        selected
            .shutdown()
            .await
            .expect("drain and close native SQLite");
        assert!(prepared.store.list_libraries().await.is_err());
        drop(prepared);
        drop(selected);
        assert!(NativeDirectoryLock::try_acquire(root.path()).is_ok());
    }

    #[tokio::test]
    async fn native_installation_lock_outlives_a_graceful_shutdown() {
        let root = crate::test_tempdir().expect("native test root");
        let mut config = Config::default();
        config.storage.data_dir = root.path().to_owned();
        let observation = StartupObservationHttp::new(config.server.bind);
        let selected = StartupStore::open(&config, &observation)
            .await
            .expect("native open");
        selected
            .retain_installation_lock_until_exit()
            .expect("retain the installation lock");
        selected.shutdown().await.expect("close native SQLite");
        drop(selected);
        assert!(
            NativeDirectoryLock::try_acquire(root.path()).is_err(),
            "the lock is released only when the process exits"
        );
    }

    #[cfg(feature = "cluster")]
    #[test]
    fn clustered_installation_lock_outlives_a_graceful_shutdown() {
        // The owned 8 MiB stack plurx-core's full-startup tests use: opening a
        // real voter is deeper than a 2 MiB debug test thread.
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_stack_size(8 * 1024 * 1024)
                    .enable_all()
                    .build()
                    .expect("clustered lock runtime")
                    .block_on(Box::pin(clustered_lock_outlives_shutdown()));
            })
            .expect("spawn the clustered lock test")
            .join()
            .expect("clustered lock test");
    }

    #[cfg(feature = "cluster")]
    async fn clustered_lock_outlives_shutdown() {
        let root = crate::test_tempdir().expect("clustered test root");
        let (mut config, listener) = crate::owned_loopback_config(root.path());
        config.cluster.advertise_host = "127.0.0.1".to_owned();
        crate::canonicalize_storage_roots(&mut config).expect("clustered storage preflight");
        let observation = StartupObservationHttp::from_std_listener(listener).expect("owned HTTP");
        let selected = StartupStore::open(&config, &observation)
            .await
            .expect("activate a real private voter");
        assert!(matches!(selected, StartupStore::Clustered(_)));
        selected
            .retain_installation_lock_until_exit()
            .expect("retain the installation lock");
        selected.shutdown().await.expect("close the voter");
        drop(selected);
        assert!(
            NativeDirectoryLock::try_acquire(root.path()).is_err(),
            "the lock is released only when the process exits"
        );
    }

    #[cfg(feature = "cluster")]
    #[tokio::test]
    async fn explicit_cluster_config_cannot_claim_unpublished_native_authority() {
        for finished_adoption in [false, true] {
            let root = crate::test_tempdir().expect("native test root");
            let mut config = Config::default();
            config.storage.data_dir = root.path().to_owned();
            let observation = StartupObservationHttp::new(config.server.bind);
            if finished_adoption {
                let selected = StartupStore::open(&config, &observation)
                    .await
                    .expect("native selection");
                selected.shutdown().await.expect("close native store");
                drop(selected);
                std::fs::remove_file(
                    root.path()
                        .join(plurx_core::storage::mode::MANIFEST_FILENAME),
                )
                .expect("simulate lost manifest");
            } else {
                plurx_core::storage::mode::begin_native_adoption(root.path())
                    .expect("simulate interrupted adoption");
            }

            config.cluster.advertise_host = "127.0.0.1".to_owned();
            let error = StartupStore::open(&config, &observation)
                .await
                .err()
                .expect("cluster selection must refuse");
            assert!(
                error.to_string().contains("native SQLite authority"),
                "{error:#}"
            );
            assert!(!root.path().join("hiqlite").exists());
            assert!(!root.path().join("migration").exists());
            assert!(!observation.observing_clock().await);
        }
    }

    #[cfg(all(feature = "cluster", any(target_os = "linux", target_os = "macos")))]
    #[tokio::test]
    async fn native_startup_retires_settled_custody_from_a_real_single_voter() {
        let root = crate::test_tempdir().expect("legacy test root");
        let (mut config, listener) = crate::owned_loopback_config(root.path());
        config.cluster.advertise_host = "127.0.0.1".to_owned();
        crate::canonicalize_storage_roots(&mut config).expect("legacy storage preflight");
        let observation = StartupObservationHttp::from_std_listener(listener).expect("owned HTTP");
        let mut selected = StartupStore::open(&config, &observation)
            .await
            .expect("activate a real private voter");
        assert!(matches!(selected, StartupStore::Clustered(_)));
        let old_custody = crate::resource_runtime::open_before_cleanup(&mut selected, &config)
            .await
            .expect("open old resource runtime")
            .expect("old custody journal");
        std::sync::Arc::try_unwrap(old_custody)
            .ok()
            .expect("only the test owns old custody")
            .drain()
            .expect("drain old resource custody");
        selected.shutdown().await.expect("close legacy voter");
        drop(selected);

        let witness = "resource-custody/installation.json";
        let custody_db = "resource-custody/obligations.sqlite3";
        let old_witness = std::fs::read(root.path().join(witness)).expect("old custody witness");
        let old_custody_image =
            std::fs::read(root.path().join(custody_db)).expect("old custody image");
        config.cluster = Default::default();
        crate::canonicalize_storage_roots(&mut config).expect("native storage preflight");
        let mut native = StartupStore::open(&config, &observation)
            .await
            .expect("retire the closed voter");
        assert!(matches!(native, StartupStore::Native(_)));
        assert!(!root.path().join(witness).exists());
        let retired = std::fs::read_dir(root.path())
            .expect("read legacy retirement directory")
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(plurx_core::storage::native::RETIRED_CLUSTER_PREFIX)
            })
            .expect("retirement directory");
        assert_eq!(
            std::fs::read(retired.path().join(witness)).expect("retired custody witness"),
            old_witness
        );
        assert_eq!(
            std::fs::read(retired.path().join(custody_db)).expect("retired custody image"),
            old_custody_image
        );
        let native_custody = crate::resource_runtime::open_before_cleanup(&mut native, &config)
            .await
            .expect("native startup reaches resource custody")
            .expect("fresh custody journal");
        assert_ne!(
            std::fs::read(root.path().join(witness)).expect("new custody witness"),
            old_witness
        );
        std::sync::Arc::try_unwrap(native_custody)
            .ok()
            .expect("only the test owns native custody")
            .drain()
            .expect("drain native resource custody");
        native.shutdown().await.expect("close native store");
    }

    #[tokio::test]
    async fn native_startup_moves_a_legacy_private_singleton_aside() {
        let root = crate::test_tempdir().expect("native test root");
        let mut config = Config::default();
        config.storage.data_dir = root.path().to_owned();
        let old_voter = root.path().join("hiqlite");
        plurx_core::testfixtures::legacy_private_singleton(root.path());
        let legacy_image = "hiqlite/state_machine/db/plurx.db";
        let original = std::fs::read(root.path().join(legacy_image)).expect("legacy fixture bytes");
        let observation = StartupObservationHttp::new(config.server.bind);
        let selected = StartupStore::open(&config, &observation)
            .await
            .expect("native selection");
        assert!(matches!(selected, StartupStore::Native(_)));
        assert!(!old_voter.exists());
        let retired = std::fs::read_dir(root.path())
            .expect("read retirement fixture")
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(plurx_core::storage::native::RETIRED_CLUSTER_PREFIX)
            })
            .expect("retirement directory");
        assert_eq!(
            std::fs::read(retired.path().join(legacy_image)).expect("read retirement fixture"),
            original
        );
        selected.shutdown().await.expect("close native store");
    }
}
