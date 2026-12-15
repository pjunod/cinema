//! The media runtime supplies the applied settings view for the shared playback cache.

pub mod chapter_thumbs;

pub use plurxd_media::playback_cache::*;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use plurx_core::store::{keys, AppliedView};

/// A budget whose ceiling is this node's applied settings view.
pub fn with_applied_settings(
    applied: AppliedView,
    roots: Vec<PathBuf>,
) -> Arc<PlaybackCacheBudget> {
    PlaybackCacheBudget::with_ceiling_source(Arc::new(AppliedCeilingSource { applied }), roots)
}

/// A budget whose ceiling is the store's own (a standalone view over
/// `store`), for fixtures that hold a store and no view.
#[cfg(any(test, feature = "test-support"))]
pub fn authority_budget_fixture(
    store: Arc<dyn plurx_core::store::Store>,
    roots: Vec<PathBuf>,
) -> Arc<PlaybackCacheBudget> {
    with_applied_settings(AppliedView::authority(store), roots)
}

/// The ceiling as this node's applied settings view holds it.
///
/// The task reads once a second for as long as the cache is in use, and
/// writers already act on the ceiling it last published, so a value one
/// proof lease plus apply lag old is one the cache tolerates today. A save
/// made on this node raises the settings floor and is read back from the
/// authority until this replica holds it; without a serving proof the view
/// asks the authority, as the Store read did. Idle, it is a local read.
struct AppliedCeilingSource {
    applied: AppliedView,
}

#[async_trait::async_trait]
impl CacheCeilingSource for AppliedCeilingSource {
    async fn read_max_gb(&self) -> io::Result<Option<String>> {
        ceiling_setting(&self.applied).await
    }
}

/// `cache.max_gb` as the applied settings view holds it.
async fn ceiling_setting(applied: &AppliedView) -> io::Result<Option<String>> {
    applied
        .setting(keys::CACHE_MAX_GB)
        .await
        .map_err(io::Error::other)
}
