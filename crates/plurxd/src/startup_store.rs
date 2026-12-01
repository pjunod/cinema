//! Select the storage owner before constructing application services.
use std::sync::Arc;

use anyhow::{ensure, Context};
use plurx_core::config::Config;
use plurx_core::error::StoreError;
use plurx_core::secrets::CredentialKey;
use plurx_core::storage::{
    mode::{StorageManifest, StorageMode, TRANSITION_FILENAME},
    native::{has_cluster_admission, legacy_retirement_in_progress},
    open_native_store_locked, LocalIdentity, NativeDirectoryLock, NativeStoreHandle,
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
    pub(crate) backup_source: Option<crate::backup::BackupSource>,
}

impl StartupStore {
    pub(crate) async fn open(
        config: &Config,
        observation: &StartupObservationHttp,
    ) -> anyhow::Result<Self> {
        validate_runtime_config(config)?;
        let lock = NativeDirectoryLock::acquire(&config.storage.data_dir).await?;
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
                None => {
                    has_cluster_admission(&lock).context("checking legacy cluster admission")?
                }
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
                cluster_parts: ClusterParts::Local(Some(handle.source_authority.clone())),
                catalogue: CatalogueReader::authority(Arc::clone(&handle.store)),
                applied: AppliedView::authority(Arc::clone(&handle.store)),
                identity: handle.identity.clone(),
                credential_key: Arc::clone(&handle.credential_key),
                backup_source: Some(crate::backup::BackupSource::Native {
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
                    .map(crate::backup::BackupSource::Replicated),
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
            Some(crate::backup::BackupSource::Native { .. })
        ));
        assert!(prepared.source_layout_ready);
        assert!(config.credential_key_path().is_file());
        assert!(!root.path().join("hiqlite").exists());
        assert!(observation.observer().await.is_none());
        assert!(NativeDirectoryLock::try_acquire(root.path()).is_err());
        let cluster_parts =
            std::mem::replace(&mut prepared.cluster_parts, ClusterParts::Local(None));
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
