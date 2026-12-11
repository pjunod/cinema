//! Node services and daemon-supplied hooks for transcode.

use std::path::PathBuf;
use std::sync::Arc;

/// Node services transcode reads. Clones share the daemon's handles, so
/// identity checks such as `Arc::ptr_eq` on `store` see the same object.
#[derive(Clone)]
pub(crate) struct TranscodeDeps {
    pub(crate) store: Arc<dyn plurx_core::store::Store>,
    pub(crate) sharing: Arc<crate::sharing::SharingManager>,
    pub(crate) cluster: crate::cluster::Cluster,
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Only the Linux direct-source paths admit against the node resource runtime."
        )
    )]
    pub(crate) resource_runtime:
        Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    pub(crate) copy_analysis: Arc<crate::copy_analysis::CopyAnalysisRegistry>,
    pub(crate) copy_observation_dir: Option<PathBuf>,
    pub(crate) node_id: String,
    pub(crate) subs_dir: PathBuf,
    pub(crate) shutdown: tokio_util::sync::CancellationToken,
    /// The calls transcode still makes up into the HTTP layer.
    pub(crate) app: Arc<dyn TranscodeAppHooks>,
}

/// Daemon callbacks for ingress custody and Source start responses.
#[async_trait::async_trait]
pub(crate) trait TranscodeAppHooks: Send + Sync {
    /// Retire the Source ingress custody of `assignment`
    /// (`http::shared_source_playback::settle_ingress_custody`).
    async fn settle_ingress_custody(
        &self,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        deadline: std::time::Instant,
        mode: crate::sharing_connection_custody::DriverCloseMode,
    ) -> Result<(), crate::api_error::ApiError>;

    /// Project a Source start into its client response
    /// (`PreparedSourcePlayback::start_response`).
    async fn source_start_response(
        &self,
        prepared: &crate::transcode::source_playback::PreparedSourcePlayback,
        info: &super::StartInfo,
        incarnation_id: &str,
        owner_epoch: i64,
    ) -> Result<crate::transcode::start_response::StartResponse, crate::api_error::ApiError>;
}

impl TranscodeDeps {
    pub(crate) fn shared(state: &Arc<crate::state::AppState>) -> Arc<Self> {
        crate::state::transcode_deps::shared(state)
    }

    pub(crate) fn owned(state: crate::state::AppState) -> Arc<Self> {
        crate::state::transcode_deps::owned(state)
    }
}
