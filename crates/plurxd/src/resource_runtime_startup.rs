//! Startup custody composition precedes generic cleanup and ordinary serving.
//! plurxd-http's tests include this file by path, so it names no daemon-only
//! type: the daemon's store selection lives in `resource_runtime`.
use std::path::PathBuf;

use plurx_core::config::Config;

pub(crate) fn shared_roots(config: &Config) -> Vec<PathBuf> {
    crate::existing_shared_cache_roots(config)
        .into_iter()
        .map(|(_, path)| path.to_path_buf())
        .collect()
}

/// The production custody startup over a replicated fixture's selected store.
#[cfg(all(test, feature = "cluster"))]
#[allow(
    dead_code,
    reason = "plurxd-http's tests include this file; the daemon's own tests open custody through StartupStore."
)]
pub(crate) async fn open_cluster_fixture_before_cleanup(
    selected: &mut plurx_core::cluster::migration::SelectedStore,
    config: &Config,
) -> anyhow::Result<
    Option<std::sync::Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
> {
    crate::vodserve::resource_startup::open_before_cleanup(
        config,
        || shared_roots(config),
        |data_dir, excluded_roots, installation| {
            selected.resource_custody_options(data_dir, excluded_roots, installation)
        },
    )
    .await
}
