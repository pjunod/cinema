//! Viewer-requested enhancement work: the item window's Prepare
//! (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md).
//!
//! Prepare is JOB-SERVICE.md's one-time analysis class, not a playback
//! dependency. It records a request on the title's own demand row, which the
//! title dispatcher reads after live viewers and before the maintenance walk;
//! the scan then runs under ordinary admission and yields to viewers as
//! maintenance does. Opening the item never writes; only this POST does.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use plurx_core::store::background_jobs::{JobKind, JobState};
use plurx_core::store::dv_title_jobs::{
    PrepareTitleOutcome, PrepareTitleRequest, PREPARE_LIMIT, PREPARE_TTL_MS,
};
use serde_json::json;

use super::{error::ApiError, extract::AuthUser};
use crate::state::AppState;

/// Wall-clock milliseconds, the clock request expiries are stated in.
pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn not_applicable() -> ApiError {
    ApiError::typed(
        StatusCode::CONFLICT,
        "enhancement_not_applicable",
        "This file has no Dolby Vision title scan to prepare",
    )
}

/// `POST /api/v1/files/{id}/enhancements/prepare`: ask for the file's title
/// scan ahead of play. Any viewer who can open the item may ask; the cap and
/// expiry bound what one request can cost.
pub async fn prepare(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let file = state
        .store
        .get_file(id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let item = state
        .catalogue
        .get_item(file.item_id)
        .await?
        .ok_or(ApiError::NotFound("item"))?;
    if item.offloaded_at.is_some() {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "item_offloaded",
            "This item is offloaded; bring it back before preparing it",
        ));
    }
    if file.video_codec.is_none() || file.dolby_vision.profile.is_none() {
        return Err(not_applicable());
    }
    // The Picture row's own test for a recorded scan, so the two agree.
    let probe = state.store.get_file_probe_json(id).await?;
    if probe
        .as_deref()
        .and_then(plurx_core::scan::dv_title::DvTitleStats::from_probe_json)
        .is_some()
    {
        return Ok(Json(json!({"state": "ready", "file_id": id.to_string()})).into_response());
    }
    // A job a worker already runs needs nothing more. A queued one still
    // gets the request: queued alone does not bring a worker to it.
    if let Some(job) = state
        .store
        .active_file_job(JobKind::DvTitleScan, id)
        .await?
        .filter(|job| job.state == JobState::Running)
    {
        return Ok(Json(json!({
            "state": "running",
            "file_id": id.to_string(),
            "job": {"id": job.id, "state": job.state},
        }))
        .into_response());
    }
    let outcome = state
        .store
        .request_dv_title_prepare(PrepareTitleRequest {
            file_id: id,
            source_size: file.size,
            source_mtime: file.mtime,
            now_ms: now_ms(),
            ttl_ms: PREPARE_TTL_MS,
            limit: PREPARE_LIMIT,
        })
        .await?;
    let body = |state: &str, until_ms: i64| json!({"state": state, "file_id": id.to_string(), "expires_at_ms": until_ms});
    match outcome {
        PrepareTitleOutcome::Requested { until_ms } => {
            Ok((StatusCode::ACCEPTED, Json(body("requested", until_ms))).into_response())
        }
        PrepareTitleOutcome::Joined { until_ms } => {
            Ok(Json(body("joined", until_ms)).into_response())
        }
        PrepareTitleOutcome::Ready => {
            Ok(Json(json!({"state": "ready", "file_id": id.to_string()})).into_response())
        }
        PrepareTitleOutcome::NotApplicable => Err(not_applicable()),
        PrepareTitleOutcome::Settled => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "title_analysis_settled",
            "This file's title scan already ended without a result; it runs again when the file or scanner changes",
        )),
        PrepareTitleOutcome::SourceChanged => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "source_changed",
            "The file changed since it was last scanned; it is prepared after the next scan",
        )),
        PrepareTitleOutcome::QueueFull => Err(ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "prepare_queue_full",
            message: "Too many titles are already being prepared; try again later".into(),
            retry_after_seconds: 300,
        }),
    }
}
