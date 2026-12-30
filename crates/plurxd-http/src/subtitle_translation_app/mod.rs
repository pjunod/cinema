//! Adapt live daemon state to the translation worker and library scheduler.
pub(crate) mod models;
pub(crate) mod schedule;
pub(crate) mod worker;

use crate::{
    api_error::ApiError,
    state::AppState,
    subtitle_translation::{eligible_local_worker, manager, observe_worker, LocalWorker, Manager},
};
use plurx_core::{
    domain::MediaFile, error::StoreError, store::subtitle_translation::TranslationProfile,
};
use serde_json::Value;

/// The name this node reports for itself. The server name is branding every
/// node shares, so it cannot tell one worker from another.
fn node_name(state: &AppState) -> &str {
    state.node_hostname.as_deref().unwrap_or(&state.node_id)
}

pub(crate) fn local_worker(state: &AppState) -> LocalWorker<'_> {
    LocalWorker {
        store: &state.store,
        node_id: &state.node_id,
        node_name: node_name(state),
        models: &state.subtitle_models,
        transcode: state.transcode.as_ref(),
        reads: state.transcode.clone(),
        shutdown: &state.shutdown,
        authority: state.jobs.execution_authority(),
        cache_root: &state.runtime_cache_dir,
    }
}

fn manager_inputs(state: &AppState) -> Manager<'_> {
    Manager {
        worker: local_worker(state),
        owners: &state.peer_activity,
    }
}

pub(crate) async fn reconcile_after_demand(state: &AppState, operation_id: &str, user_id: i64) {
    manager::reconcile_after_demand(&manager_inputs(state), operation_id, user_id).await
}

pub(crate) async fn reconcile_peer_finishes(state: &AppState) -> Result<(), StoreError> {
    manager::reconcile_peer_finishes(&manager_inputs(state)).await
}

pub(crate) async fn worker_pass(
    state: &AppState,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<bool, StoreError> {
    manager::worker_pass(&manager_inputs(state), shutdown).await
}

pub(crate) async fn finish_pass(
    state: &AppState,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<manager::FinishPass, StoreError> {
    manager::finish_pass(&manager_inputs(state), shutdown).await
}

pub(crate) async fn workers_public(state: &AppState) -> Result<Vec<Value>, ApiError> {
    observe_worker(&local_worker(state)).await
}

pub(crate) async fn eligible_worker(
    state: &AppState,
    file: &MediaFile,
    selected: &TranslationProfile,
) -> Result<String, ApiError> {
    eligible_local_worker(&local_worker(state), file, selected).await
}

impl crate::subtitle_text_translation::SubtitleAccess for AppState {
    fn open_access(&self) -> crate::subtitle_source::StoreAccess {
        self.subtitle_source_access()
    }
}

pub(crate) fn text_worker(state: &AppState) -> crate::subtitle_text_translation::TextWorker<'_> {
    crate::subtitle_text_translation::TextWorker {
        local: local_worker(state),
        subs_dir: &state.subs_dir,
        source: state,
    }
}
