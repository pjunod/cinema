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

/// New Prepare requests one viewer may make per [`PER_VIEWER_WINDOW`] on
/// this node; joins and ready titles are free. The cluster-wide cap is
/// [`PREPARE_LIMIT`], so one viewer alone cannot fill it.
const PER_VIEWER_REQUESTS: usize = 8;
const PER_VIEWER_WINDOW: std::time::Duration = std::time::Duration::from_secs(3600);

fn viewer_requests(
) -> &'static std::sync::Mutex<std::collections::HashMap<i64, Vec<std::time::Instant>>> {
    static REQUESTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<i64, Vec<std::time::Instant>>>,
    > = std::sync::OnceLock::new();
    REQUESTS.get_or_init(Default::default)
}

/// Whether `user_id` may make another new request now; forgets requests
/// older than the window.
fn viewer_may_request(user_id: i64) -> bool {
    let mut requests = viewer_requests().lock().expect("prepare limiter");
    let recent = requests.entry(user_id).or_default();
    recent.retain(|at| at.elapsed() < PER_VIEWER_WINDOW);
    recent.len() < PER_VIEWER_REQUESTS
}

fn note_viewer_request(user_id: i64) {
    viewer_requests()
        .lock()
        .expect("prepare limiter")
        .entry(user_id)
        .or_default()
        .push(std::time::Instant::now());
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
/// expiry bound what all requests cost, and [`PER_VIEWER_REQUESTS`] keeps one
/// viewer from holding the whole cap.
pub async fn prepare(
    AuthUser(user): AuthUser,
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
        .active_file_job(JobKind::DvTitleScan, id, file.size, file.mtime)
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
    // A viewer past their own bound may still join a standing request.
    if !user.is_admin
        && !viewer_may_request(user.id)
        && state
            .store
            .dv_title_prepare_until(id, now_ms())
            .await?
            .is_none()
    {
        return Err(ApiError::TypedRetry {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "prepare_rate_limited",
            message: "You have prepared several titles recently; try again later".into(),
            retry_after_seconds: 600,
        });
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
            note_viewer_request(user.id);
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

/// What a viewer may read of one enhancement job: the kinds the Picture row
/// and the player link to, in their own words.
fn enhancement_job_words(payload: &serde_json::Value) -> Option<(&'static str, &'static str)> {
    let field = |name| payload.get(name).and_then(serde_json::Value::as_str);
    match field("kind")? {
        "dv_title_scan" => Some((
            "Dolby Vision title scan",
            "FEL qualification, display-targeted HDR10-E and per-shot dynamic metadata",
        )),
        "dv_refit"
            if field("fit_version")
                == Some(plurx_core::transcode::dv_refit_quick::QUICK_FIT_VERSION) =>
        {
            Some((
                "Dolby Vision quick F+ curve fit",
                "F+ curves for Profile 7 FEL playback until the full fit",
            ))
        }
        "dv_refit" => Some((
            "Dolby Vision F+ curve fit",
            "F+ curves for Profile 7 FEL playback",
        )),
        _ => None,
    }
}

/// The job's own stages, from what its row records: requested, queued,
/// running, then recorded or its terminal outcome.
fn job_stages(job: &plurx_core::store::background_jobs::BackgroundJob) -> Vec<serde_json::Value> {
    let (queued, running, last) = match job.state {
        JobState::Queued => ("current", "todo", ("recorded", "Recorded", "todo")),
        JobState::Running | JobState::Cancelling => {
            ("done", "current", ("recorded", "Recorded", "todo"))
        }
        JobState::Succeeded => ("done", "done", ("recorded", "Recorded", "done")),
        JobState::Failed => ("done", "done", ("failed", "Failed", "done")),
        JobState::Cancelled => ("done", "done", ("cancelled", "Cancelled", "done")),
    };
    let running_detail = match &job.token {
        Some(_) if running == "current" => Some(format!(
            "Attempt {} of {}",
            job.failed_attempts.saturating_add(1),
            job.attempt_limit
        )),
        _ => None,
    };
    vec![
        json!({"id": "requested", "label": "Requested", "state": "done", "at_ms": job.created_at_ms}),
        json!({"id": "queued", "label": "Queued", "state": queued}),
        json!({"id": "running", "label": "Running", "state": running, "detail": running_detail}),
        json!({"id": last.0, "label": last.1, "state": last.2,
               "at_ms": (last.2 == "done").then_some(job.updated_at_ms)}),
    ]
}

/// `GET /api/v1/enhancement-work/{job_id}`: the job view the Picture row's and
/// the player's View job open. Enhancement jobs only, on a file the caller can
/// open; an admin also sees the owning node and last error, and the admin job
/// routes act on it.
pub async fn work(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if uuid::Uuid::parse_str(&job_id).is_err() {
        return Err(ApiError::NotFound("job"));
    }
    let job = state
        .store
        .background_job(&job_id)
        .await?
        .ok_or(ApiError::NotFound("job"))?;
    let (title, unlocks) = enhancement_job_words(&job.payload).ok_or(ApiError::NotFound("job"))?;
    let file_id = job
        .payload
        .get("file_id")
        .and_then(serde_json::Value::as_i64)
        .ok_or(ApiError::NotFound("job"))?;
    let file = state
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("job"))?;
    let item = state
        .catalogue
        .get_item(file.item_id)
        .await?
        .ok_or(ApiError::NotFound("job"))?;
    let prioritizable = user.is_admin
        && job.state == JobState::Queued
        && job.payload_version == 1
        && state.store.enhancement_job_priority(&job.id).await? == Some(false);
    let admin = user.is_admin.then(|| {
        json!({
            "node_id": job.token.as_ref().map(|token| token.node_id.clone()),
            "last_error_code": job.last_error_code,
            "cancellable": matches!(job.state, JobState::Queued | JobState::Running),
            "prioritizable": prioritizable,
        })
    });
    Ok(Json(json!({
        "job_id": job.id,
        "title": title,
        "state": job.state,
        "item": {"id": item.id, "title": item.title},
        "file_id": file_id,
        "stages": job_stages(&job),
        "unlocks": unlocks,
        "fallback": "Playback keeps the ordinary picture",
        "admin": admin,
    })))
}
