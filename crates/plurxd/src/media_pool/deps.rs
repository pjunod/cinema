//! What media_pool borrows from the daemon's composition root.
//!
//! This is the only production code in media_pool that names `AppState` or
//! makes the two upward http calls. The `From<&AppState>` and
//! `QualityCatalogServices for AppState` impls, and the http-backed hooks,
//! move with AppState to the app crate at extraction.

use std::sync::Arc;

/// The handles media_pool's placement, offer, snapshot and catalog paths
/// read. Built per call from the same `Arc` handles AppState holds, so
/// building one costs reference-count increments and one `String` clone.
#[derive(Clone)]
pub(crate) struct MediaPoolDeps {
    pub(crate) store: Arc<dyn plurx_core::store::Store>,
    pub(crate) applied: plurx_core::store::AppliedView,
    pub(crate) cluster: crate::cluster::Cluster,
    pub(crate) transcode: Arc<crate::transcode::TranscodeManager>,
    pub(crate) resource_runtime:
        Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    pub(crate) availability: Arc<crate::playstart::AvailabilityCache>,
    pub(crate) media_pool: Arc<super::MediaPool>,
    pub(crate) node_id: String,
}

/// The upward calls media_pool makes into http. Neither needs AppState.
/// Reached through `QualityCatalogServices::quality_app`, whose default is
/// [`http_hooks`]; at extraction the app crate supplies them instead.
#[async_trait::async_trait]
pub(crate) trait MediaPoolAppHooks: Send + Sync {
    /// The peer-view catalog plan (`http::hls::start_plan::peer_catalog_plan`).
    async fn peer_catalog_plan(
        &self,
        applied: &plurx_core::store::AppliedView,
        file_id: i64,
        expected: &super::PlanningBinding,
    ) -> Result<crate::transcode::start_plan::StartPlan, super::CatalogCause>;
    /// Source-read job slots in use and the limit
    /// (`http::shared_source_playback::source_read_job_occupancy`).
    fn source_read_job_occupancy(&self) -> (usize, usize);
}

/// The http-backed hooks: stateless forwards to the http functions.
struct HttpHooks;

/// The default `QualityCatalogServices::quality_app`.
pub(super) fn http_hooks() -> &'static dyn MediaPoolAppHooks {
    &HttpHooks
}

#[async_trait::async_trait]
impl MediaPoolAppHooks for HttpHooks {
    async fn peer_catalog_plan(
        &self,
        applied: &plurx_core::store::AppliedView,
        file_id: i64,
        expected: &super::PlanningBinding,
    ) -> Result<crate::transcode::start_plan::StartPlan, super::CatalogCause> {
        crate::http::hls::start_plan::peer_catalog_plan(applied, file_id, expected).await
    }

    fn source_read_job_occupancy(&self) -> (usize, usize) {
        crate::http::shared_source_playback::source_read_job_occupancy()
    }
}

impl From<&crate::state::AppState> for MediaPoolDeps {
    fn from(state: &crate::state::AppState) -> Self {
        Self {
            store: Arc::clone(&state.store),
            applied: state.applied.clone(),
            cluster: state.cluster.clone(),
            transcode: Arc::clone(&state.transcode),
            resource_runtime: state.resource_runtime.clone(),
            availability: Arc::clone(&state.availability),
            media_pool: Arc::clone(&state.media_pool),
            node_id: state.node_id.clone(),
        }
    }
}

impl super::QualityCatalogServices for crate::state::AppState {
    fn quality_store(&self) -> &Arc<dyn plurx_core::store::Store> {
        &self.store
    }
    fn quality_transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        &self.transcode
    }
    fn quality_node_id(&self) -> &str {
        &self.node_id
    }
    fn quality_maintenance_active(&self) -> bool {
        self.cluster.maintenance_active()
    }
    fn quality_serving(&self) -> crate::serving_fence::ServingAuthority {
        self.cluster.authority()
    }
    fn quality_applied(&self) -> Option<&plurx_core::store::AppliedView> {
        Some(&self.applied)
    }
}

/// The same answers AppState gives, read from the same handles.
impl super::QualityCatalogServices for MediaPoolDeps {
    fn quality_store(&self) -> &Arc<dyn plurx_core::store::Store> {
        &self.store
    }
    fn quality_transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        &self.transcode
    }
    fn quality_node_id(&self) -> &str {
        &self.node_id
    }
    fn quality_maintenance_active(&self) -> bool {
        self.cluster.maintenance_active()
    }
    fn quality_serving(&self) -> crate::serving_fence::ServingAuthority {
        self.cluster.authority()
    }
    fn quality_applied(&self) -> Option<&plurx_core::store::AppliedView> {
        Some(&self.applied)
    }
}
