//! Project local and signed peer observations for the daemon's subtitle routes.
use crate::{
    state::AppState,
    subtitle_models::{catalog, config, self_install},
};
use plurx_core::{
    error::StoreError,
    store::background_jobs::{BackgroundJob, JobPayload},
};
use serde_json::{json, Value};

fn unknown_worker(node_id: &str, label: &str) -> Value {
    json!({"node_id":node_id,"label":label,"eligible":false,"observed_at_ms":null,"expires_at_ms":null,"engine":null,"models":catalog().models.iter().map(|model|json!({"model_id":model.id,"status":"unknown","verified_at_ms":null,"reason":"worker_observation_unavailable"})).collect::<Vec<_>>()})
}
pub(crate) async fn workers_public(state: &AppState) -> Result<Vec<Value>, StoreError> {
    if let Some(rows) = state.subtitle_models.cached_workers().await {
        return Ok(rows);
    }
    // Existing peer transport supplies bounded signed responses and fanout.
    let mut rows = Vec::new();
    rows.push(
        state
            .subtitle_models
            .local_observation()
            .await
            .map(|v| json!(v))
            .unwrap_or_else(|| unknown_worker(&state.node_id, &state.server_name)),
    );
    if let Ok(outcomes) = state.peer_activity.snapshots().await {
        for (node_id, outcome) in outcomes.iter().take(255) {
            if node_id == &state.node_id {
                continue;
            }
            let value = outcome.subtitle_worker().cloned();
            rows.push(
                value
                    .filter(|v| {
                        v.node_id == *node_id
                            && v.expires_at_ms > crate::clock::clock_ms()
                            && v.observed_at_ms <= crate::clock::clock_ms().saturating_add(5000)
                            && v.models.len() <= 5
                            && v.waits.len() <= 32
                            && v.requirements.as_ref().is_none_or(|rows| {
                                rows.len() <= 4
                                    && rows.iter().all(self_install::Requirement::bounded)
                            })
                    })
                    .map(|v| json!(v))
                    .unwrap_or_else(|| unknown_worker(node_id, "Unavailable worker")),
            );
        }
    }
    state.subtitle_models.cache_workers(&rows).await;
    Ok(rows)
}

pub(crate) async fn job_wait_reason(
    state: &AppState,
    job: &BackgroundJob,
) -> Result<Option<String>, StoreError> {
    let payload = job.supported_payload()?;
    let model_operation = matches!(payload, JobPayload::SubtitleModelOperation { .. });
    if !model_operation {
        let setup = config::read(state.store.as_ref()).await?;
        if setup.mode_status == config::ModeStatus::ConfigurationConflict {
            return Ok(Some("configuration_conflict".into()));
        }
        if !setup.effective_enabled {
            return Ok(Some("disabled".into()));
        }
        if matches!(payload, JobPayload::SubtitleTranscribe { .. }) {
            return Ok(Some(
                if setup.mode == config::Mode::Advanced {
                    "waiting_for_worker"
                } else {
                    "legacy_profile_incompatible"
                }
                .into(),
            ));
        }
        if setup.mode != config::Mode::Managed {
            return Ok(Some("disabled".into()));
        }
    }
    let workers = workers_public(state).await?;
    for worker in &workers {
        if let Some(waits) = worker.get("waits").and_then(Value::as_array) {
            for wait in waits {
                if wait["job_id"].as_str() == Some(job.id.as_str()) {
                    if let Some(reason) = wait["reason"].as_str() {
                        return Ok(Some(reason.into()));
                    }
                }
            }
        }
    }
    if model_operation {
        return Ok(None);
    }
    let JobPayload::SubtitleTranscribeManaged { model_sha256, .. } = job.supported_payload()?
    else {
        return Ok(Some("legacy_profile_incompatible".into()));
    };
    if workers.iter().any(|worker| {
        worker["eligible"] == true
            && worker["models"].as_array().is_some_and(|models| {
                models.iter().any(|model| {
                    model["model_sha256"].as_str() == Some(&model_sha256)
                        && model["status"] == "verified"
                })
            })
    }) {
        Ok(Some("waiting_for_worker".into()))
    } else if workers.iter().any(|worker| {
        worker["engine"].is_null()
            || worker["models"]
                .as_array()
                .is_some_and(|models| models.iter().any(|model| model["status"] == "unknown"))
    }) {
        Ok(Some("worker_observation_unavailable".into()))
    } else {
        Ok(Some("no_compatible_worker".into()))
    }
}

pub(crate) async fn ensure_speech(
    state: &AppState,
    spec: &crate::subtitle_models::artifacts::CatalogModel,
) -> Result<self_install::Requirement, StoreError> {
    self_install::ensure_speech(&super::worker::model_worker(state).install_deps(), spec).await
}
