//! What media_pool borrows from the daemon's composition root.

use std::sync::Arc;

/// The handles media_pool's placement, offer, snapshot and catalog paths
/// read. Built per call from the daemon's existing `Arc` handles, so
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
    pub(crate) app: &'static dyn MediaPoolAppHooks,
}

/// App services used by catalog planning and local I/O pressure sampling.
#[async_trait::async_trait]
pub(crate) trait MediaPoolAppHooks: Send + Sync {
    /// The peer-view catalog plan.
    async fn peer_catalog_plan(
        &self,
        applied: &plurx_core::store::AppliedView,
        file_id: i64,
        expected: &super::PlanningBinding,
    ) -> Result<crate::transcode::start_plan::StartPlan, super::CatalogCause>;
    /// Source-read job slots in use and the limit.
    fn source_read_job_occupancy(&self) -> (usize, usize);
}

/// Read the same live catalog and serving authority as the daemon.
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
    fn quality_app(&self) -> &dyn MediaPoolAppHooks {
        self.app
    }
}
