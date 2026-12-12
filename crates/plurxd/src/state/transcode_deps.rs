//! Compose transcode dependencies from the daemon's state.

use crate::http::hls::PreparedSourcePlaybackResponse;
use std::sync::Arc;
use std::time::Instant;

use plurx_core::sharing_source_sessions::SourceDispatchAssignment;

use super::AppState;
use crate::api_error::ApiError;
use crate::sharing_connection_custody::DriverCloseMode;
use crate::transcode::source_playback::PreparedSourcePlayback;
use crate::transcode::start_response::StartResponse;
use crate::transcode::{StartInfo, TranscodeAppHooks, TranscodeDeps};

impl AppState {
    /// Compose transcode dependencies that retain this same shared state instance.
    pub(crate) fn shared_transcode_deps(self: &Arc<Self>) -> Arc<TranscodeDeps> {
        Arc::new(with_app(
            self,
            Arc::clone(self) as Arc<dyn TranscodeAppHooks>,
        ))
    }
}

/// Transfer an owned state into the hook when the caller passes a state clone.
#[cfg(target_os = "linux")]
pub(crate) fn owned(state: AppState) -> Arc<TranscodeDeps> {
    let state = Arc::new(state);
    Arc::new(with_app(&state, state.clone()))
}

fn with_app(state: &AppState, app: Arc<dyn TranscodeAppHooks>) -> TranscodeDeps {
    TranscodeDeps {
        store: Arc::clone(&state.store),
        ingress_registry_boot_id: state.sharing.accepted_drivers.boot_id(),
        sharing_key: Arc::clone(&state.sharing.key),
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

impl From<&AppState> for TranscodeDeps {
    fn from(state: &AppState) -> Self {
        with_app(state, Arc::new(state.clone()))
    }
}

#[async_trait::async_trait]
impl TranscodeAppHooks for AppState {
    async fn settle_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        deadline: Instant,
        mode: DriverCloseMode,
    ) -> Result<(), ApiError> {
        crate::http::shared_source_playback::settle_ingress_custody(
            self, assignment, deadline, mode,
        )
        .await
    }

    async fn source_start_response(
        &self,
        prepared: &PreparedSourcePlayback,
        info: &StartInfo,
        incarnation_id: &str,
        owner_epoch: i64,
    ) -> Result<StartResponse, ApiError> {
        prepared
            .start_response(self, info, incarnation_id, owner_epoch)
            .await
    }
}
