//! Startup adapters for the real finite VOD fixture's privately owned default layout.

// This test never supplies a configured cache, scratch, credentials, or
// shared path. Reuse the daemon's layout and create each owned root before
// selecting the Store. The runtime opens the original selected Store's lock.
#[cfg(not(all(target_os = "linux", feature = "cluster-integration-tests")))]
pub(crate) fn canonicalize_storage_roots(
    config: &mut plurx_core::config::Config,
) -> std::io::Result<()> {
    std::fs::create_dir_all(&config.storage.data_dir)?;
    config.storage.data_dir = std::fs::canonicalize(&config.storage.data_dir)?;
    let dirs = crate::dirs::configured_dirs(&config.storage);
    for dir in [
        dirs.artwork,
        dirs.transcode,
        dirs.cache,
        dirs.subs,
        dirs.runtime_cache,
        dirs.renditions,
    ] {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

pub(crate) mod resource_runtime {
    #[cfg(feature = "cluster")]
    pub(crate) async fn open_cluster_fixture_before_cleanup(
        selected: &mut plurx_core::cluster::migration::SelectedStore,
        config: &plurx_core::config::Config,
    ) -> anyhow::Result<
        Option<std::sync::Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    > {
        crate::vodserve::resource_startup::open_before_cleanup(
            config,
            Vec::new,
            |data_dir, excluded_roots, installation| {
                selected.resource_custody_options(data_dir, excluded_roots, installation)
            },
        )
        .await
    }
}
