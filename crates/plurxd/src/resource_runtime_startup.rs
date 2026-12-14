//! Startup custody composition precedes generic cleanup and ordinary serving.
use std::sync::Arc;

use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
use plurx_core::cluster::migration::SelectedStore;
use plurx_core::config::Config;

pub(crate) async fn open_before_cleanup(
    selected: &mut SelectedStore,
    config: &Config,
) -> anyhow::Result<Option<Arc<NodeResourceRuntime>>> {
    crate::vodserve::resource_startup::open_before_cleanup(selected, config, || {
        crate::existing_shared_cache_roots(config)
            .into_iter()
            .map(|(_, path)| path.to_path_buf())
            .collect()
    })
    .await
}
