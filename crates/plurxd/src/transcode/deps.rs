//! What transcode borrows from the daemon's composition root.
//!
//! Transcode reads a fixed set of node services and makes two calls up into
//! the HTTP layer through `TranscodeAppHooks`. This file is the only
//! production code in transcode that names `AppState` or makes those two
//! calls; transcode still imports HTTP types elsewhere, and its tests still
//! build `AppState` fixtures. When transcode leaves the daemon crate, the
//! `From<&AppState>` and `TranscodeAppHooks` impls below move with `AppState`.

use std::path::PathBuf;
use std::sync::Arc;

/// Node services transcode reads. Every field is the same handle `AppState`
/// holds (cloning shares it), so identity checks such as `Arc::ptr_eq` on
/// `store` see the same object as before.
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

/// Calls from transcode up into the HTTP layer, behind one object so that
/// transcode does not name HTTP's functions or `AppState`.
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

// Owner and coordinator tasks hold `Arc<TranscodeDeps>` where they held
// `Arc<AppState>` or `AppState` before, so measured and admitted future
// frames never grow. The hook futures are boxed outside those frames.
impl TranscodeDeps {
    /// Deps whose hooks reach the caller's own `AppState` instance, for
    /// callers that handed transcode an `Arc<AppState>`.
    pub(crate) fn shared(state: &Arc<crate::state::AppState>) -> Arc<Self> {
        Arc::new(Self::with_app(
            state,
            Arc::clone(state) as Arc<dyn TranscodeAppHooks>,
        ))
    }

    /// Deps that own an `AppState` copy, for callers that handed transcode
    /// `state.clone()`.
    pub(crate) fn owned(state: crate::state::AppState) -> Arc<Self> {
        let state = Arc::new(state);
        Arc::new(Self::with_app(&state, state.clone()))
    }

    fn with_app(state: &crate::state::AppState, app: Arc<dyn TranscodeAppHooks>) -> Self {
        Self {
            store: Arc::clone(&state.store),
            sharing: Arc::clone(&state.sharing),
            cluster: state.cluster.clone(),
            resource_runtime: state.resource_runtime.clone(),
            copy_analysis: Arc::clone(&state.copy_analysis),
            copy_observation_dir: state.copy_observation_dir.clone(),
            node_id: state.node_id.clone(),
            subs_dir: state.subs_dir.clone(),
            shutdown: state.shutdown.clone(),
            app,
        }
    }
}

impl From<&crate::state::AppState> for TranscodeDeps {
    /// Deps for a borrowed `AppState`. The hooks own a copy of it.
    fn from(state: &crate::state::AppState) -> Self {
        Self::with_app(state, Arc::new(state.clone()))
    }
}

#[async_trait::async_trait]
impl TranscodeAppHooks for crate::state::AppState {
    async fn settle_ingress_custody(
        &self,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        deadline: std::time::Instant,
        mode: crate::sharing_connection_custody::DriverCloseMode,
    ) -> Result<(), crate::api_error::ApiError> {
        crate::http::shared_source_playback::settle_ingress_custody(
            self, assignment, deadline, mode,
        )
        .await
    }

    async fn source_start_response(
        &self,
        prepared: &crate::transcode::source_playback::PreparedSourcePlayback,
        info: &super::StartInfo,
        incarnation_id: &str,
        owner_epoch: i64,
    ) -> Result<crate::transcode::start_response::StartResponse, crate::api_error::ApiError> {
        prepared
            .start_response(self, info, incarnation_id, owner_epoch)
            .await
    }
}
