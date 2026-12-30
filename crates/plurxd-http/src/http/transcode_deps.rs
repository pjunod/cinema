//! Compose transcode dependencies from the daemon's state.

use crate::http::hls::PreparedSourcePlaybackResponse;
use std::sync::Arc;
use std::time::Instant;

use plurx_core::sharing_source_sessions::SourceDispatchAssignment;

use crate::api_error::ApiError;
use crate::sharing_connection_custody::DriverCloseMode;
use crate::state::AppState;
use crate::transcode::source_playback::PreparedSourcePlayback;
use crate::transcode::start_response::StartResponse;
use crate::transcode::{StartInfo, TranscodeAppHooks, TranscodeDeps};

/// Keep the actor attached to the same state that accepted ingress.
struct SourceHooks(Arc<AppState>);

#[cfg(target_os = "linux")]
pub(super) fn owned(state: AppState) -> Arc<TranscodeDeps> {
    shared(&Arc::new(state))
}

pub(crate) fn shared(state: &Arc<AppState>) -> Arc<TranscodeDeps> {
    Arc::new(TranscodeDeps {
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
        app: Arc::new(SourceHooks(Arc::clone(state))),
    })
}

#[async_trait::async_trait]
impl TranscodeAppHooks for SourceHooks {
    async fn settle_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        deadline: Instant,
        mode: DriverCloseMode,
    ) -> Result<(), ApiError> {
        crate::http::shared_source_playback::settle_ingress_custody(
            &self.0, assignment, deadline, mode,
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
            .start_response(&self.0, info, incarnation_id, owner_epoch)
            .await
    }
}
