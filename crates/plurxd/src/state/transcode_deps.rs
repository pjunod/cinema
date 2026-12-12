//! Compose transcode dependencies from the daemon's state.

use std::sync::Arc;
use std::time::Instant;

use plurx_core::sharing_source_sessions::SourceDispatchAssignment;

use super::AppState;
use crate::api_error::ApiError;
use crate::sharing_connection_custody::DriverCloseMode;
use crate::transcode::source_playback::PreparedSourcePlayback;
use crate::transcode::start_response::StartResponse;
use crate::transcode::{StartInfo, TranscodeAppHooks, TranscodeDeps};

// Owner and coordinator tasks hold Arc<TranscodeDeps> so the state and hook
// futures stay out of their measured frames.
/// Keep the same state instance for callers holding an Arc.
pub(crate) fn shared(state: &Arc<AppState>) -> Arc<TranscodeDeps> {
    Arc::new(with_app(
        state,
        Arc::clone(state) as Arc<dyn TranscodeAppHooks>,
    ))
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
