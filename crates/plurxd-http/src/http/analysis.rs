//! Admin control and diagnostics for the durable content-analysis queue.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;

fn summary_value(
    summary: plurx_core::store::AnalysisStatusSummary,
    paused: bool,
    now_ms: i64,
    queue_health: Option<crate::state::AnalysisQueueHealthReport>,
    failed_by_code: Option<[i64; plurx_core::store::ANALYSIS_FAILURE_CODE_SLOTS]>,
) -> serde_json::Value {
    serde_json::json!({
        "available": true,
        "paused": paused,
        "scope": "active_and_recent_terminal",
        "terminal_window": 8192,
        "total": summary.total,
        "active": summary.working,
        "working": summary.working,
        "queued": summary.queued,
        "running": summary.running,
        "submitted": summary.submitted,
        "attention": summary.attention,
        "failed": summary.attention,
        "expected": summary.expected,
        "ready": summary.ready,
        "now_ms": now_ms,
        "latest_error": (!summary.latest_error_code.is_empty()).then(|| serde_json::json!({
            "code": summary.latest_error_code,
            "file_id": summary.latest_error_file_id.to_string(),
            "updated_at_ms": summary.latest_error_updated_at_ms,
        })),
        // Absent until this node has taken its first Store sample. A verdict
        // with nothing behind it would read as `idle`, which is a claim.
        "health": queue_health.map(|report| serde_json::json!({
            "verdict": report.verdict.as_str(),
            "ready_24h": report.health.ready_24h,
            "attempt_limit_24h": report.health.attempt_limit_24h,
            "claimed_24h": report.health.claimed_24h,
            "claimable": report.health.claimable,
            "running_past_lease": report.health.running_past_lease,
            "last_ready_at_ms": report.health.last_ready_at_ms,
            "claims_since_start": report.claims_since_start,
            "lease_losses_since_start": report.lease_losses_since_start,
            "eligible": report.health.eligible,
            "waiting": report.health.waiting,
            "incompatible": report.health.incompatible,
            "oldest_queued_at_ms": report.health.oldest_queued_at_ms,
            // Bounded codes only, zero rows omitted; `other` collects the rest.
            "failed_by_code": failed_by_code.map(|counts| {
                plurx_core::store::ANALYSIS_FAILURE_CODES
                    .iter()
                    .zip(counts)
                    .filter(|(_, count)| *count > 0)
                    .map(|(code, count)| serde_json::json!({"code": code, "count": count}))
                    .collect::<Vec<_>>()
            }).unwrap_or_default(),
        })),
    })
}

/// Compact projection for Activity. It deliberately uses the same merge rule
/// as the full status response so a submitted request and its worker do not
/// appear as two pieces of work on one page and one piece on another.
pub(crate) async fn activity_summary(state: &AppState) -> Result<serde_json::Value, ApiError> {
    let now_ms = crate::state::clock_ms();
    let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
    let summary = state.store.analysis_status_summary(live.as_deref()).await?;
    let source_io_holders = state.store.source_io_holders(now_ms).await?;
    let metrics = state.store_metrics.snapshot();
    let mut value = summary_value(
        summary,
        state.jobs.analysis_paused().await,
        now_ms,
        metrics.queue_health,
        metrics.sample.map(|sample| sample.analysis.failed_by_code),
    );
    let settings = state.applied.settings_snapshot().await?.values;
    // Every member gets a row, so an idle node's override can be set too.
    // The roster is display only; an unreadable one leaves this node's row.
    let members = state
        .cluster
        .voter_targets()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|peer| peer.node_id);
    let libraries = state.store.list_libraries().await?;
    let roots = crate::source_custody::capacity::root_inventory(&libraries);
    let source_capacity = crate::source_custody::capacity::summary(
        &settings,
        &source_io_holders,
        std::iter::once(state.node_id.clone()).chain(members),
        &roots,
    );
    // When this node next looks for new files to analyze, by the scheduler's
    // own rule; `next_ms` is null while Activity has analysis paused, since a
    // paused group does not look.
    let (every_mins, last) = state.jobs.analysis_discovery().await;
    let paused = state.jobs.analysis_paused().await;
    let now_secs = now_ms.div_euclid(1000);
    let discovery = serde_json::json!({
        "every_mins": every_mins,
        "last_ms": last.map(|secs| secs.saturating_mul(1000)),
        "next_ms": crate::schedule::next_due(now_secs, last, every_mins)
            .filter(|_| !paused)
            .map(|secs| secs.saturating_mul(1000)),
    });
    if let Some(object) = value.as_object_mut() {
        object.insert("discovery".to_owned(), discovery);
        object.insert("source_capacity".to_owned(), source_capacity);
        object.insert(
            "source_io_holders".to_owned(),
            serde_json::to_value(source_io_holders).map_err(|error| {
                ApiError::Internal(format!("source holder observation: {error}"))
            })?,
        );
    }
    Ok(value)
}

#[derive(Default, Deserialize)]
pub struct AnalysisRequestBody {
    #[serde(default)]
    force: bool,
    #[serde(default)]
    components: Vec<String>,
}

#[derive(Serialize)]
pub struct AnalysisRequestResponse {
    request_id: String,
    file_id: String,
    state: String,
    force: bool,
    joined: bool,
    partial: bool,
    jobs: Vec<AnalysisRequestJobResponse>,
}

#[derive(Clone, Serialize)]
pub struct AnalysisRequestJobResponse {
    job_id: String,
    component: String,
    state: String,
    joined: bool,
    accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(crate) fn kick_analysis_queue(state: &AppState) {
    let jobs = state.jobs.clone();
    let transcode = state.transcode.clone();
    tokio::spawn(async move {
        jobs.work_cluster_fragment_index_queue(transcode).await;
    });
}

#[derive(Deserialize)]
pub struct ManualAnnotationBody {
    start_ticks: i64,
    end_ticks: i64,
    timescale: u32,
    start_ms: i64,
    end_ms: i64,
}

#[derive(Deserialize)]
pub struct DiscardManualAnnotationBody {
    revision: u64,
    confirm_discard_manual_override: bool,
}

fn annotation_kind(value: &str) -> Result<plurx_core::segplan::AnnotationKind, ApiError> {
    plurx_core::segplan::AnnotationKind::parse(value).ok_or_else(|| {
        ApiError::BadRequest("annotation kind must be intro, recap, credits, or preview".to_owned())
    })
}

/// PUT /api/v1/files/{file}/timeline-annotations/{kind} — create or correct a
/// durable administrator boundary. Automatic rebuilds never write its row.
pub async fn set_manual_annotation(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((file_id, kind)): Path<(i64, String)>,
    Json(body): Json<ManualAnnotationBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use plurx_core::segplan::{AnnotationProvenance, TimelineAnnotation, TimelineAnnotationSet};

    let kind = annotation_kind(&kind)?;
    let file = state
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let duration_ms = file
        .duration_ms
        .filter(|duration| *duration > 0)
        .ok_or_else(|| ApiError::Conflict("file has no measured duration".to_owned()))?;
    let source = super::stream::annotation_source_identity(&file);
    let generation_id = uuid::Uuid::new_v4().to_string();
    let annotation = TimelineAnnotation {
        kind,
        start_ticks: body.start_ticks,
        end_ticks: body.end_ticks,
        timescale: body.timescale,
        start_ms: body.start_ms,
        end_ms: body.end_ms,
        provenance: AnnotationProvenance::Manual,
        confidence_millis: 1_000,
        detector_version: "manual-v1".to_owned(),
        // The store assigns the real monotonic value after validating the
        // shape, so this is only the required positive validation placeholder.
        manual_override_revision: Some(1),
    };
    let annotation = TimelineAnnotationSet {
        source_identity: source.clone(),
        generation_id: generation_id.clone(),
        version: 1,
        annotations: vec![annotation],
    }
    .validate_and_normalize(duration_ms)
    .map_err(ApiError::BadRequest)?
    .annotations
    .into_iter()
    .next()
    .ok_or_else(|| ApiError::BadRequest("manual annotation is empty".to_owned()))?;
    let revision = match state
        .store
        .set_manual_timeline_annotation(file_id, duration_ms, &source, &annotation, &generation_id)
        .await
    {
        Ok(revision) => revision,
        Err(plurx_core::error::StoreError::Task(message))
            if message == "timeline annotation source changed" =>
        {
            return Err(ApiError::Conflict(message));
        }
        Err(error) => return Err(error.into()),
    };
    tracing::info!(
        file_id,
        kind = kind.as_str(),
        revision,
        "manual timeline annotation stored"
    );
    Ok(Json(serde_json::json!({
        "file_id": file_id.to_string(),
        "kind": kind.as_str(),
        "generation": generation_id,
        "revision": revision,
        "provenance": "manual",
        "confidence": 1000,
        "start_ms": body.start_ms,
        "end_ms": body.end_ms,
    })))
}

/// DELETE /api/v1/files/{file}/timeline-annotations/{kind} — the separate,
/// explicit confirmation required before a manual correction can disappear.
pub async fn discard_manual_annotation(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((file_id, kind)): Path<(i64, String)>,
    Json(body): Json<DiscardManualAnnotationBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !body.confirm_discard_manual_override {
        return Err(ApiError::BadRequest(
            "discarding a manual override requires explicit confirmation".to_owned(),
        ));
    }
    let kind = annotation_kind(&kind)?;
    let file = state
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let source = super::stream::annotation_source_identity(&file);
    if !state
        .store
        .discard_manual_timeline_annotation(file_id, &source, kind, body.revision)
        .await?
    {
        return Err(ApiError::Conflict(
            "manual override changed or no longer matches this source".to_owned(),
        ));
    }
    tracing::info!(
        file_id,
        kind = kind.as_str(),
        revision = body.revision,
        "manual timeline annotation discarded"
    );
    Ok(Json(serde_json::json!({
        "file_id": file_id.to_string(),
        "kind": kind.as_str(),
        "discarded_revision": body.revision,
    })))
}

/// POST /api/v1/files/{file}/analysis — durably request analysis before any
/// source hashing or ffmpeg work begins.
pub async fn request(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(file_id): Path<i64>,
    Json(body): Json<AnalysisRequestBody>,
) -> Result<(StatusCode, Json<AnalysisRequestResponse>), ApiError> {
    let components = if body.components.is_empty() {
        vec!["fragment_index".to_owned()]
    } else {
        body.components
    };
    if components
        .iter()
        .any(|component| !matches!(component.as_str(), "fragment_index" | "skip_markers"))
    {
        return Err(ApiError::BadRequest(
            "analysis component must be fragment_index or skip_markers".to_owned(),
        ));
    }
    let components = components
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    if state.store.get_file(file_id).await?.is_none() {
        return Err(ApiError::NotFound("file"));
    }

    let mut requested = Vec::with_capacity(components.len());
    let mut primary = None;
    for component in components {
        let result = state
            .jobs
            .request_file_analysis(file_id, body.force, &component, "admin")
            .await;
        let (mut request, mut joined) = match result {
            Ok(result) => result,
            Err(error) if primary.is_some() => {
                requested.push(AnalysisRequestJobResponse {
                    job_id: String::new(),
                    component,
                    state: "rejected".to_owned(),
                    joined: false,
                    accepted: false,
                    error: Some(error.to_string()),
                });
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if !body.force && joined && matches!(request.state.as_str(), "failed" | "cancelled") {
            (request, joined) = state
                .jobs
                .request_file_analysis(file_id, true, &component, "admin")
                .await?;
        }
        if body.force && joined && !request.force_rebuild {
            let error = format!(
                "{component} analysis is already in progress; request a rebuild after it finishes"
            );
            if primary.is_some() {
                requested.push(AnalysisRequestJobResponse {
                    job_id: request.request_id,
                    component,
                    state: "rejected".to_owned(),
                    joined: true,
                    accepted: false,
                    error: Some(error),
                });
                continue;
            }
            return Err(ApiError::Conflict(error));
        }
        tracing::info!(
            file_id,
            request_id = %request.request_id,
            component,
            force = body.force,
            joined,
            "analysis requested"
        );
        let entry = AnalysisRequestJobResponse {
            job_id: request.request_id.clone(),
            component: request.component.clone(),
            state: request.state.clone(),
            joined,
            accepted: true,
            error: None,
        };
        primary.get_or_insert((request, joined));
        requested.push(entry);
    }
    kick_analysis_queue(&state);
    let (request, joined) = primary.expect("at least one validated analysis component");
    Ok((
        StatusCode::ACCEPTED,
        Json(AnalysisRequestResponse {
            request_id: request.request_id,
            file_id: request.file_id.to_string(),
            state: request.state,
            force: request.force_rebuild,
            joined,
            partial: requested.iter().any(|job| !job.accepted),
            jobs: requested,
        }),
    ))
}

#[derive(Default, Deserialize)]
pub struct AnalysisHistoryParams {
    limit: Option<i64>,
    cursor: Option<String>,
    filter: Option<String>,
    q: Option<String>,
    state: Option<String>,
}

fn durable_state(storage_state: &str, not_before_ms: i64, error_code: &str, now_ms: i64) -> String {
    if error_code == "source_superseded" {
        return "stale".to_owned();
    }
    match storage_state {
        "queued" if not_before_ms > now_ms => "retry_wait",
        "running" => "claimed",
        "submitted" => "staged",
        "ready" => "published",
        "cancelled" => "canceled",
        state => state,
    }
    .to_owned()
}

fn decode_cursor(value: &str) -> Result<plurx_core::store::AnalysisHistoryCursor, ApiError> {
    let mut parts = value.splitn(3, '|');
    let sort_rank = parts
        .next()
        .and_then(|part| part.parse::<i64>().ok())
        .filter(|rank| (0..=6).contains(rank));
    let updated_at_ms = parts
        .next()
        .and_then(|part| part.parse::<i64>().ok())
        .filter(|value| *value >= 0);
    let row_key = parts
        .next()
        .filter(|key| key.len() <= 256 && (key.starts_with("request:") || key.starts_with("job:")));
    match (sort_rank, updated_at_ms, row_key) {
        (Some(sort_rank), Some(updated_at_ms), Some(row_key)) => {
            Ok(plurx_core::store::AnalysisHistoryCursor {
                sort_rank,
                updated_at_ms,
                row_key: row_key.to_owned(),
            })
        }
        _ => Err(ApiError::BadRequest("invalid analysis cursor".to_owned())),
    }
}

fn encode_cursor(cursor: plurx_core::store::AnalysisHistoryCursor) -> String {
    format!(
        "{}|{}|{}",
        cursor.sort_rank, cursor.updated_at_ms, cursor.row_key
    )
}

fn history_filter(
    value: Option<&str>,
) -> Result<plurx_core::store::AnalysisHistoryFilter, ApiError> {
    match value.unwrap_or("all") {
        "all" => Ok(plurx_core::store::AnalysisHistoryFilter::All),
        "working" => Ok(plurx_core::store::AnalysisHistoryFilter::Working),
        "attention" => Ok(plurx_core::store::AnalysisHistoryFilter::Attention),
        "ready" => Ok(plurx_core::store::AnalysisHistoryFilter::Ready),
        "expected" => Ok(plurx_core::store::AnalysisHistoryFilter::Expected),
        "counted" => Ok(plurx_core::store::AnalysisHistoryFilter::Counted),
        _ => Err(ApiError::BadRequest("invalid analysis filter".to_owned())),
    }
}

fn history_row_value(row: plurx_core::store::AnalysisHistoryRow) -> serde_json::Value {
    let index_diagnostic =
        plurx_core::content_analysis::IndexDiagnostic::decode_bounded(&row.index_diagnostic_json);
    let effective_error = if row.job_error_code.is_empty() {
        row.request_error_code.as_str()
    } else {
        row.job_error_code.as_str()
    };
    let durable_state = durable_state(
        &row.state,
        row.not_before_ms,
        effective_error,
        crate::state::clock_ms(),
    );
    serde_json::json!({
        "row_key": row.row_key,
        "request_id": row.request_id,
        "job_id": row.job_id,
        "file_id": row.file_id.to_string(),
        "item_id": (row.item_id > 0).then(|| row.item_id.to_string()),
        "title": row.title,
        "component": row.component,
        "force_rebuild": row.force_rebuild,
        "target_node_id": row.target_node_id,
        "request_state": row.request_state,
        "job_state": row.job_state,
        "state": row.state,
        "disposition": row.disposition,
        "action": row.action,
        "owner_node_id": row.owner_node_id,
        "lease_expires_ms": row.lease_expires_ms,
        "attempts": row.attempts,
        "not_before_ms": row.not_before_ms,
        "request_error_code": row.request_error_code,
        "job_error_code": row.job_error_code,
        // The code each charged attempt ended with, oldest first. The row's
        // own `job_error_code` is the terminal one, which for an exhausted
        // budget is always `attempt_limit` and says nothing.
        "job_attempt_errors": row
            .job_attempt_errors
            .split(',')
            .filter(|code| !code.is_empty())
            .collect::<Vec<_>>(),
        "index_retry_deadline_ms": row.index_retry_deadline_ms,
        "effective_retry_at_ms": (row.state == "queued").then_some(row.not_before_ms),
        "terminal_reason": matches!(row.state.as_str(), "failed" | "cancelled")
            .then(|| effective_error.to_owned()),
        "index_diagnostic": index_diagnostic,
        "created_at_ms": row.created_at_ms,
        "updated_at_ms": row.updated_at_ms,
        "pipeline_version": row.pipeline_version,
        "requested_generation": row.requested_generation,
        "priority": row.priority,
        "trigger": row.trigger,
        "cancel_requested": row.cancel_requested,
        "source_size": row.source_size,
        "durable_state": durable_state,
        "claim_epoch": row.claim_epoch,
        "phase": if row.phase.is_empty() { match row.state.as_str() {
            "queued" => "probing",
            "running" => "probing",
            "submitted" => "fragment_index",
            "ready" => "verifying",
            _ => "",
        }} else { row.phase.as_str() },
    })
}

async fn request_value(
    state: &AppState,
    request: plurx_core::store::AnalysisRequest,
    now_ms: i64,
) -> Result<serde_json::Value, ApiError> {
    let attempts = state
        .store
        .analysis_attempts(&request.request_id, 20)
        .await?;
    let request_phase = attempts
        .first()
        .map(|attempt| attempt.phase.as_str())
        .unwrap_or("");
    let mut storage_state = request.state.clone();
    let mut job_state = String::new();
    let mut attempt = request.attempts;
    let mut claim_epoch = request.fence;
    let mut claim_node_id = request.owner_node_id.clone();
    let mut claim_expires_at_ms = request.lease_expires_ms;
    let mut not_before_ms = request.not_before_ms;
    let mut last_error_code = request.last_error_code.clone();
    let mut attempt_errors = Vec::new();
    let mut updated_at_ms = request.updated_at_ms;
    let mut phase = request_phase.to_owned();
    let removed = request.state == "cancelled" && request.last_error_code == "node_removed";
    if request.component == "fragment_index" && !removed && !request.result_cache_key.is_empty() {
        if let Some(worker) = state
            .store
            .cluster_fragment_index_job(&request.result_cache_key, &request.target_node_id)
            .await?
        {
            let target_ready = if worker.state == "ready" {
                state
                    .store
                    .cluster_fragment_index_locations(&worker.cache_key)
                    .await?
                    .iter()
                    .any(|location| location.node_id == request.target_node_id)
            } else {
                true
            };
            job_state = worker.state.clone();
            storage_state = if worker.state == "ready" && !target_ready {
                "submitted".to_owned()
            } else {
                worker.state.clone()
            };
            attempt = worker.attempts;
            claim_epoch = worker.fence;
            claim_node_id = worker.owner_node_id;
            claim_expires_at_ms = worker.lease_expires_ms;
            not_before_ms = worker.not_before_ms;
            if !worker.last_error_code.is_empty() {
                last_error_code = worker.last_error_code;
            }
            // The job's own history. `analysis_attempts` is fenced by request,
            // and a job can exist without a request at all — playback's
            // foreground enqueue makes one — so the detail view has to read
            // this from the job or it shows nothing for exactly those rows.
            attempt_errors = worker
                .attempt_errors
                .split(',')
                .filter(|code| !code.is_empty())
                .map(str::to_owned)
                .collect();
            updated_at_ms = updated_at_ms.max(worker.updated_at_ms);
            phase = match storage_state.as_str() {
                "queued" => "claimed",
                "running" => "hashing",
                "submitted" => "fragment_index",
                "ready" => "published",
                "failed" => "failed",
                "cancelled" => "canceled",
                _ => request_phase,
            }
            .to_owned();
        }
    }
    let durable_state = durable_state(&storage_state, not_before_ms, &last_error_code, now_ms);
    let preparation = if request.component == "fragment_index" && !removed {
        let observation = state
            .store
            .analysis_preparation_observation(&request.request_id, now_ms)
            .await?;
        observation.map(|observation| {
            let local_capacity = state.transcode.pretranscode_worker_idle();
            let (stage, reason_code) = if observation.local_available {
                ("local_available", "ready")
            } else if observation.hydration_state.as_deref() == Some("running") {
                ("hydration_running", "target_delivery")
            } else if observation.hydration_state.as_deref() == Some("queued") {
                ("hydration_queued", "target_delivery")
            } else if observation.artifact_state.as_deref() == Some("running") {
                ("artifact_building", "artifact_worker")
            } else if observation.artifact_state.as_deref() == Some("queued") {
                ("artifact_queued", "artifact_worker")
            } else if observation.artifact_state.as_deref() == Some("succeeded") {
                ("artifact_ready", "target_delivery_pending")
            } else if request.state == "running" {
                ("awaiting_attestation", "source_reader")
            } else if request.state == "queued" && not_before_ms > now_ms {
                ("analysis_retry_wait", "backoff")
            } else if request.state == "queued" && observation.film_being_read {
                ("film_being_read", "peer_source_digest")
            } else if request.state == "queued" && !observation.shared_io_eligible {
                ("shared_io_refused", "source_io_capacity")
            } else if request.state == "queued" && !local_capacity {
                ("local_capacity_refused", "live_or_heavy_worker")
            } else if request.state == "queued" {
                ("analysis_eligible", "dispatch_pending")
            } else {
                ("analysis_terminal", "request_settled")
            };
            serde_json::json!({
                "stage": stage,
                "reason_code": reason_code,
                "observed_at_ms": now_ms,
                "request_id": request.request_id.clone(),
                "artifact_job_id": observation.artifact_job_id,
                "hydration_job_id": observation.hydration_job_id,
                "local_capacity": local_capacity,
                "shared_io_eligible": observation.shared_io_eligible,
                "local_available": observation.local_available,
            })
        })
    } else {
        None
    };
    Ok(serde_json::json!({
        "job_id": request.request_id,
        "file_id": request.file_id.to_string(),
        "component": request.component,
        "pipeline_version": request.pipeline_version,
        "requested_generation": request.requested_generation,
        "priority": request.priority,
        "trigger": request.trigger,
        "target_node_id": request.target_node_id,
        "state": durable_state,
        "storage_state": storage_state,
        "request_state": request.state,
        "job_state": job_state,
        "attempt": attempt,
        "claim_epoch": claim_epoch,
        "claim_node_id": claim_node_id,
        "claim_expires_at_ms": claim_expires_at_ms,
        "not_before_ms": not_before_ms,
        "cancel_requested": request.cancel_requested,
        "force": request.force_rebuild,
        "generation": request.result_cache_key,
        "last_error_code": last_error_code,
        "job_attempt_errors": attempt_errors,
        "created_at_ms": request.created_at_ms,
        "updated_at_ms": updated_at_ms,
        "phase": phase,
        "preparation": preparation,
        "attempt_history": attempts,
    }))
}

/// GET /api/v1/analysis/summary — compact, admin-only polling projection.
pub async fn summary(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(activity_summary(&state).await?))
}

/// GET /api/v1/analysis/jobs — stable, server-filtered keyset history page.
pub async fn jobs(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(params): Query<AnalysisHistoryParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let now_ms = crate::state::clock_ms();
    let search = params.q.unwrap_or_default();
    if search.chars().count() > 120 {
        return Err(ApiError::BadRequest(
            "analysis search is limited to 120 characters".to_owned(),
        ));
    }
    let states = params
        .state
        .as_deref()
        .map(|states| {
            let requested = states
                .split(',')
                .filter(|value| !value.is_empty())
                .collect::<std::collections::BTreeSet<_>>();
            const ALLOWED: &[&str] = &[
                "queued",
                "claimed",
                "running",
                "staged",
                "published",
                "ready",
                "retry_wait",
                "failed",
                "canceled",
                "cancelled",
                "stale",
            ];
            if requested.is_empty() || requested.iter().any(|value| !ALLOWED.contains(value)) {
                return Err(ApiError::BadRequest(
                    "invalid analysis state filter".to_owned(),
                ));
            }
            Ok(requested
                .into_iter()
                .map(|state| match state {
                    "running" => "claimed",
                    "ready" => "published",
                    "cancelled" => "canceled",
                    state => state,
                })
                .map(str::to_owned)
                .collect())
        })
        .transpose()?
        .unwrap_or_default();
    let query = plurx_core::store::AnalysisHistoryQuery {
        limit: params.limit.unwrap_or(25),
        cursor: params.cursor.as_deref().map(decode_cursor).transpose()?,
        filter: history_filter(params.filter.as_deref())?,
        search,
        states,
        now_ms,
    };
    let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
    let page = state
        .store
        .analysis_history(&query, live.as_deref())
        .await?;
    let paused = state.jobs.analysis_paused().await;
    // Every row here is attributed to a node by id, and an id names no
    // machine. `AdminUser` above is the permission this read needs, so it is
    // passed as the caller's own proof rather than re-derived.
    let hostnames = super::system::node_hostnames(&state, true).await;
    Ok(Json(serde_json::json!({
        "paused": paused,
        "node_id": state.node_id,
        "node_hostnames": hostnames,
        "now_ms": now_ms,
        "page_size": query.limit.clamp(10, 100),
        "filtered_total": page.filtered_total,
        "next_cursor": page.next_cursor.map(encode_cursor),
        "rows": page.rows.into_iter().map(history_row_value).collect::<Vec<_>>(),
    })))
}

/// GET /api/v1/analysis/jobs/{job} — exact durable job state.
pub async fn job(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let request = state
        .store
        .analysis_request(&job_id)
        .await?
        .ok_or(ApiError::NotFound("analysis job"))?;
    Ok(Json(
        request_value(&state, request, crate::state::clock_ms()).await?,
    ))
}

/// The worker inventory an administrator's retry is decided on: which engine
/// each node reports now. A retry names the engine its target runs, and
/// settles a request whose engine is retired, so it reads the inventory itself
/// (an admin action may wait on the peers for it, as a job's retry does)
/// instead of trusting the last read to be recent. When that read fails, or
/// no node reports an engine, the last read inside its freshness window
/// stands in; with neither, the inventory is unknown (as an empty one is
/// everywhere else) and the store judges nothing by it.
pub(super) async fn retry_inventory(
    state: &AppState,
) -> Option<std::sync::Arc<plurx_core::store::LiveAnalysisEngines>> {
    match crate::background_jobs::analysis_reconcile::engines_in(state.reconcile_context()).await {
        Ok(engines) if !engines.is_empty() => Some(std::sync::Arc::new(
            plurx_core::store::LiveAnalysisEngines {
                engines,
                members: None,
            },
        )),
        _ => crate::background_jobs::analysis_reconcile::live_engines_snapshot(),
    }
}

/// Whether an administrator's retry settled `returned`, the request it was
/// asked to retry, instead of queueing a successor: a build request whose
/// engine is retired ends `pipeline_superseded`
/// (`retry_analysis_request_admin`). A copy coordinator is released, never
/// settled this way.
pub(super) fn settled_as_superseded(
    returned: &plurx_core::store::AnalysisRequest,
    request_id: &str,
) -> bool {
    returned.request_id == request_id
        && !is_copy_coordinator(returned)
        && returned.state == "failed"
        && returned.last_error_code == "pipeline_superseded"
}

/// POST /api/v1/analysis/jobs/{job}/retry — explicit operator override for a
/// terminal failure or cancellation.
pub async fn retry_job(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let current = state
        .store
        .analysis_request(&job_id)
        .await?
        .ok_or(ApiError::NotFound("analysis job"))?;
    if !matches!(current.state.as_str(), "failed" | "cancelled") {
        return Err(ApiError::Conflict(
            "only a failed or canceled analysis job can be retried".to_owned(),
        ));
    }
    // A retry is new work; the request enqueue's own drain check does not
    // see this path, which inserts the successor directly.
    super::background_jobs::refuse_while_draining(&state, "analysis").await?;
    let now_ms = crate::state::clock_ms();
    let successor_id = uuid::Uuid::new_v4().to_string();
    let live = retry_inventory(&state).await;
    let coordinator = is_copy_coordinator(&current);
    let retried = state
        .store
        .retry_analysis_request_admin(&job_id, &successor_id, now_ms, live.as_deref())
        .await?
        .ok_or_else(|| {
            ApiError::Conflict(
                if coordinator {
                    "this copy index request has nothing to release: it was already released, a copy index already serves its file, its file was replaced, or a worker still holds it"
                } else {
                    "this analysis request can no longer run: its source, indexing engine or node was replaced; request a new generation from the file"
                }
                .to_owned(),
            )
        })?;
    if settled_as_superseded(&retried, &job_id) {
        // Nothing was queued: the engine the request names is retired, and
        // the request now says so.
        tracing::info!(job_id, "analysis job settled as superseded on retry");
        return Err(ApiError::Conflict(
            "this analysis request named an indexing engine its node no longer runs, so nothing was queued and it is now settled as superseded; request a new generation from the file"
                .to_owned(),
        ));
    }
    if retried.request_id == job_id {
        // A copy coordinator is released, not copied: nothing was queued, and
        // its worker makes a new one when the title is next played as a copy.
        tracing::info!(job_id, "copy index coordinator explicitly released");
    } else {
        kick_analysis_queue(&state);
        tracing::info!(job_id, successor_id, "analysis job explicitly retried");
    }
    Ok(Json(request_value(&state, retried, now_ms).await?))
}

/// Whether `request` coordinates a copy index. An administrator's retry
/// releases such a request (`retry_analysis_request_admin`) instead of
/// queueing a successor, so it neither needs nor uses queue headroom.
pub(crate) fn is_copy_coordinator(request: &plurx_core::store::AnalysisRequest) -> bool {
    request.component == "fragment_index"
        && request
            .pipeline_version
            .starts_with(plurx_core::store::analysis_coordination::PIPELINE_PREFIX)
}

/// Whether a coordinator that a bulk action read as failed, and that its own
/// retry then found nothing to do for, was released by that action's retry
/// of another coordinator of the same source at `now_ms`: one release takes
/// the source's other failed coordinators with it.
pub(crate) async fn released_with_a_sibling(
    state: &AppState,
    request_id: &str,
    now_ms: i64,
) -> Result<bool, ApiError> {
    Ok(state
        .store
        .analysis_request(request_id)
        .await?
        .is_some_and(|request| {
            is_copy_coordinator(&request)
                && request.state == "cancelled"
                && request.last_error_code
                    == plurx_core::store::analysis_coordination::STRANDED_CODE
                && request.updated_at_ms == now_ms
        }))
}

/// What a caller may ask `reopen` to do, and what it defaults to when they
/// ask for nothing.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AnalysisReopenParams {
    /// Report what would be reopened and change nothing. Defaults to `true`:
    /// the destructive reading of an empty body is the one an operator did
    /// not ask for, and a bulk reopen after an outage can put four figures of
    /// work back on the queue.
    dry_run: Option<bool>,
    /// Ceiling on **distinct source files** touched, not requests. A file
    /// with a failed fragment index and a failed marker pass is one file an
    /// operator is choosing to re-run, and a limit that counted requests
    /// would silently do twice what it said.
    limit: Option<i64>,
    /// Restrict to one component (`fragment_index`, `skip_markers`, …).
    component: Option<String>,
    /// Restrict to terminal rows whose last error is exactly this code; one
    /// of the bounded codes `plurx_analysis_queue_failed_by_code` reports.
    last_error_code: Option<String>,
    repair_revision: Option<String>,
    cursor: Option<String>,
    candidates: Option<Vec<plurx_core::store::AnalysisIndexRepairCandidate>>,
}

/// The largest bulk reopen one call will perform.
///
/// A cap rather than a page: the queue this feeds is the one that just came
/// back from an outage, and a caller who wants five thousand files re-run can
/// say so five hundred at a time and watch the verdict between calls.
const ANALYSIS_REOPEN_MAX_FILES: i64 = 500;
/// Rows read looking for those files. Two per file is generous — the two
/// components a file can have — and the store clamps its own reads anyway.
const ANALYSIS_REOPEN_SCAN_LIMIT: i64 = ANALYSIS_REOPEN_MAX_FILES * 2;
/// Active-request headroom this action refuses to consume.
///
/// `enqueue_analysis_request` refuses every producer once the active table
/// reaches [`plurx_core::store::MAX_ACTIVE_ANALYSIS_REQUESTS`], and
/// `retry_analysis_request_admin` does not check that ceiling at all. A bulk
/// reopen that filled the table would take discovery, playback's foreground
/// enqueue and the operator's own single-row Retry down with it.
pub(crate) const ANALYSIS_REOPEN_HEADROOM: i64 = 512;

async fn resolve_legacy_repair_identities(
    state: &AppState,
    candidates: &mut [plurx_core::store::AnalysisIndexRepairCandidate],
) -> Result<(), ApiError> {
    if !candidates
        .iter()
        .any(|candidate| candidate.eligibility == "identity_unresolved")
    {
        return Ok(());
    }
    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let have_dovi = state.transcode.dv_strippable();
    let convert = state.transcode.dv_convert_enabled().await;
    for candidate in candidates
        .iter_mut()
        .filter(|candidate| candidate.eligibility == "identity_unresolved")
    {
        let Some(file) = state.store.get_file(candidate.file_id).await? else {
            continue;
        };
        if file.size != candidate.source_size || file.mtime != candidate.source_mtime {
            continue;
        }
        let identities = crate::state::fragment_index_video_identity_options(
            state.store.as_ref(),
            &file,
            have_dovi,
            convert,
        )
        .await?;
        let mut matching = identities.into_iter().filter(|(video, _)| {
            crate::fragment_index_cluster::pipeline_digest(&file, &engine, *video)
                == candidate.pipeline_sha256
        });
        let Some((_, identity)) = matching.next() else {
            continue;
        };
        if matching.next().is_some() {
            continue;
        }
        candidate.pipeline_version.clone_from(&engine);
        candidate.video_identity = identity;
        candidate.eligibility = "eligible".to_owned();
        candidate.candidate_id = candidate.recompute_id();
    }
    Ok(())
}

/// POST /api/v1/analysis/reopen — put terminal analysis work back on the
/// queue in bulk.
///
/// The single-row retry already existed and is the right tool for one bad
/// file. It is the wrong tool for the shape this came from: a queue that
/// failed every job it claimed for three days, leaving four figures of rows
/// terminal because the queue was broken and not because the sources were.
///
/// What makes it safe to press twice is the store's own definition of
/// reopenable (`reopenable_analysis_requests`): a terminal row counts only
/// while no request for the same source, component and target is `queued`,
/// `running`, `submitted` or `ready`, and while running it again could help
/// (its engine, target and source still exist). A failed row is never deleted, so
/// without that predicate a file repaired on Monday would still be offered
/// on Friday and re-forced on a library that is already indexed.
///
/// It skips loudly rather than refusing. A row whose successor cannot be
/// created — the file changed underneath it, or another actor inserted a
/// successor between this call's read and its write — is counted in
/// `skipped_unavailable` and left for discovery. The revisioned repair mode
/// also attributes standalone and pre-identity fragment jobs by matching
/// their stored pipeline digest against the current copy recipes.
pub async fn reopen(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(params): Json<AnalysisReopenParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let dry_run = params.dry_run.unwrap_or(true);
    let limit = params.limit.unwrap_or(50);
    if !(1..=ANALYSIS_REOPEN_MAX_FILES).contains(&limit) {
        return Err(ApiError::BadRequest(format!(
            "analysis reopen limit must be between 1 and {ANALYSIS_REOPEN_MAX_FILES} files"
        )));
    }
    if let Some(component) = params.component.as_deref() {
        if !matches!(component, "fragment_index" | "skip_markers") {
            return Err(ApiError::BadRequest(
                "invalid analysis component".to_owned(),
            ));
        }
    }
    if let Some(code) = params.last_error_code.as_deref() {
        if code == "other" || !plurx_core::store::ANALYSIS_FAILURE_CODES.contains(&code) {
            return Err(ApiError::BadRequest(
                "unknown analysis error code".to_owned(),
            ));
        }
        if params.repair_revision.is_some() {
            return Err(ApiError::BadRequest(
                "the repair mode selects by revision, not by error code".to_owned(),
            ));
        }
    }
    if let Some(revision) = params.repair_revision.as_deref() {
        if revision != plurx_core::store::CONTENT_ANALYSIS_REPAIR_REVISION {
            return Err(ApiError::BadRequest(
                "unknown content-analysis repair revision".to_owned(),
            ));
        }
        if params
            .component
            .as_deref()
            .is_some_and(|value| value != "fragment_index")
        {
            return Err(ApiError::BadRequest(
                "video-completion repair requires fragment_index".to_owned(),
            ));
        }
        if params
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.len() > 256)
        {
            return Err(ApiError::BadRequest("invalid repair cursor".to_owned()));
        }
        let dry_run = params.dry_run.unwrap_or(true);
        if dry_run {
            if params
                .candidates
                .as_ref()
                .is_some_and(|rows| !rows.is_empty())
            {
                return Err(ApiError::BadRequest(
                    "repair preview does not accept candidate descriptors".to_owned(),
                ));
            }
            let mut scanned = state
                .store
                .preview_analysis_index_repairs(
                    params.cursor.as_deref(),
                    plurx_core::store::CONTENT_ANALYSIS_REPAIR_MAX_CANDIDATES,
                )
                .await?;
            resolve_legacy_repair_identities(&state, &mut scanned).await?;
            let scanned_count = scanned.len();
            let mut files = std::collections::BTreeSet::new();
            let mut rows = Vec::new();
            for candidate in scanned {
                if !files.contains(&candidate.file_id)
                    && i64::try_from(files.len()).unwrap_or(i64::MAX) >= limit
                {
                    break;
                }
                files.insert(candidate.file_id);
                rows.push(candidate);
            }
            let next_cursor = rows.last().map(|candidate| {
                format!(
                    "{}|{}",
                    candidate.predecessor_cache_key, candidate.target_node_id
                )
            });
            let existing_receipts = rows
                .iter()
                .filter(|candidate| candidate.eligibility == "already_created")
                .count();
            let skipped = rows.iter().fold(
                std::collections::BTreeMap::<String, usize>::new(),
                |mut counts, candidate| {
                    if candidate.eligibility != "eligible" {
                        *counts.entry(candidate.eligibility.clone()).or_default() += 1;
                    }
                    counts
                },
            );
            return Ok(Json(serde_json::json!({
                "dry_run": true,
                "repair_revision": revision,
                "files": files.len(),
                "identities": rows.len(),
                "existing_receipts": existing_receipts,
                "skipped": skipped,
                "scan_truncated": scanned_count >= usize::try_from(plurx_core::store::CONTENT_ANALYSIS_REPAIR_MAX_CANDIDATES).unwrap_or(usize::MAX),
                "next_cursor": next_cursor,
                "candidates": rows,
            })));
        }
        let candidates = params.candidates.ok_or_else(|| {
            ApiError::BadRequest(
                "repair apply requires the exact candidate descriptors from preview".to_owned(),
            )
        })?;
        if candidates.is_empty()
            || candidates.len()
                > usize::try_from(plurx_core::store::CONTENT_ANALYSIS_REPAIR_MAX_CANDIDATES)
                    .unwrap_or(usize::MAX)
        {
            return Err(ApiError::BadRequest(
                "repair apply candidate count is out of bounds".to_owned(),
            ));
        }
        if candidates
            .iter()
            .any(|candidate| candidate.repair_revision != revision || !candidate.has_valid_id())
        {
            return Err(ApiError::BadRequest(
                "repair candidate descriptor is invalid".to_owned(),
            ));
        }
        let distinct_files = candidates
            .iter()
            .map(|candidate| candidate.file_id)
            .collect::<std::collections::BTreeSet<_>>();
        if i64::try_from(distinct_files.len()).unwrap_or(i64::MAX) > limit {
            return Err(ApiError::BadRequest(
                "repair apply exceeds the requested file limit".to_owned(),
            ));
        }
        let mut candidates = candidates;
        // Apply never trusts the preview's advisory resolution. Re-derive
        // each recipe from the current file facts and engine before the Store
        // checks the predecessor fence and inserts a successor.
        for candidate in &mut candidates {
            candidate.eligibility = "identity_unresolved".to_owned();
        }
        resolve_legacy_repair_identities(&state, &mut candidates).await?;
        let mut results = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            results.push(
                state
                    .store
                    .apply_analysis_index_repair(
                        &candidate,
                        &uuid::Uuid::new_v4().to_string(),
                        crate::state::clock_ms(),
                    )
                    .await?,
            );
        }
        if results.iter().any(|result| result.status == "created") {
            kick_analysis_queue(&state);
        }
        return Ok(Json(serde_json::json!({
            "dry_run": false,
            "repair_revision": revision,
            "results": results,
        })));
    }
    if !dry_run {
        super::background_jobs::refuse_while_draining(&state, "analysis").await?;
    }
    let now_ms = crate::state::clock_ms();
    let live = retry_inventory(&state).await;
    let summary = state.store.analysis_status_summary(live.as_deref()).await?;
    // Everything this action can insert has to fit under the ceiling every
    // other producer shares, with room left over for them.
    let headroom = (plurx_core::store::MAX_ACTIVE_ANALYSIS_REQUESTS
        - ANALYSIS_REOPEN_HEADROOM
        - summary.working)
        .max(0);
    let candidates = state
        .store
        .reopenable_analysis_requests(
            params.component.as_deref(),
            params.last_error_code.as_deref(),
            ANALYSIS_REOPEN_SCAN_LIMIT,
            live.as_deref(),
        )
        .await?;
    let considered = candidates.len() as u64;

    let mut files: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
    let mut reopened: Vec<serde_json::Value> = Vec::new();
    // Rows among `reopened` that were released instead of queued again: copy
    // coordinators, which put nothing on the queue.
    let mut released = 0_i64;
    let mut skipped_unavailable = 0_u64;
    let mut stopped_at_headroom = false;

    for request in candidates {
        // A new file starts a new unit of the operator's limit; a second
        // component on a file already inside it rides along, which is the
        // point of counting files.
        if !files.contains(&request.file_id)
            && i64::try_from(files.len()).unwrap_or(i64::MAX) >= limit
        {
            break;
        }
        let coordinator = is_copy_coordinator(&request);
        // Only what this call queues has to fit under the ceiling: with no
        // room left, the coordinators behind this row are still released.
        if !coordinator && i64::try_from(reopened.len()).unwrap_or(i64::MAX) - released >= headroom
        {
            stopped_at_headroom = true;
            continue;
        }
        if dry_run {
            files.insert(request.file_id);
            released += i64::from(coordinator);
            reopened.push(reopen_row_value(&request, None, coordinator));
            continue;
        }
        let successor_id = uuid::Uuid::new_v4().to_string();
        let retried = state
            .store
            .retry_analysis_request_admin(
                &request.request_id,
                &successor_id,
                now_ms,
                live.as_deref(),
            )
            .await?;
        // A copy coordinator is released, not copied: it has no successor
        // until its source is next asked for, and the store returns the row
        // itself. One release takes the source's other failed coordinators
        // with it, which then have nothing left to do themselves.
        let successor = match &retried {
            Some(retried) if retried.request_id != request.request_id => {
                Some(retried.request_id.as_str())
            }
            // Its engine was retired since the read: settled, not reopened.
            Some(retried) if settled_as_superseded(retried, &request.request_id) => {
                skipped_unavailable += 1;
                continue;
            }
            Some(_) => None,
            None if coordinator
                && released_with_a_sibling(&state, &request.request_id, now_ms).await? =>
            {
                None
            }
            None => {
                // Either the request stopped being runnable since the read
                // (its source moved, so this is discovery's job) or somebody
                // inserted a successor between the read above and this
                // write. Both mean "not ours to reopen", and neither is
                // worth failing the whole call over.
                skipped_unavailable += 1;
                continue;
            }
        };
        files.insert(request.file_id);
        released += i64::from(successor.is_none());
        reopened.push(reopen_row_value(&request, successor, successor.is_none()));
    }

    if !dry_run && !reopened.is_empty() {
        if i64::try_from(reopened.len()).unwrap_or(i64::MAX) > released {
            kick_analysis_queue(&state);
        }
        tracing::info!(
            reopened = reopened.len(),
            released,
            files = files.len(),
            skipped_unavailable,
            stopped_at_headroom,
            "analysis work reopened in bulk"
        );
    }
    Ok(Json(serde_json::json!({
        "dry_run": dry_run,
        "limit": limit,
        // Reopenable rows this call actually read. Equal to the scan ceiling
        // means the backlog is larger than one call can see, so a caller who
        // wants it drained runs the action again.
        "considered": considered,
        "scan_limit": ANALYSIS_REOPEN_SCAN_LIMIT,
        "scan_truncated": considered >= u64::try_from(ANALYSIS_REOPEN_SCAN_LIMIT).unwrap_or(u64::MAX),
        // True when the active-request ceiling stopped this call short rather
        // than the operator's own limit. More work is waiting; run it again
        // once the queue has drained some.
        "stopped_at_headroom": stopped_at_headroom,
        "files": files.len(),
        "reopened": reopened.len(),
        // How many of `reopened` are copy index coordinators that were
        // released: nothing was queued for them, and each is rebuilt when
        // its title is next played as a copy.
        "released": released,
        "skipped_unavailable": skipped_unavailable,
        "rows": reopened,
    })))
}

fn reopen_row_value(
    request: &plurx_core::store::AnalysisRequest,
    successor_id: Option<&str>,
    released: bool,
) -> serde_json::Value {
    serde_json::json!({
        "request_id": request.request_id,
        "successor_id": successor_id,
        "released": released,
        "file_id": request.file_id.to_string(),
        "component": request.component,
        "state": if request.state == "cancelled" { "canceled" } else { &request.state },
        "error_code": request.last_error_code,
        "attempts": request.attempts,
        "updated_at_ms": request.updated_at_ms,
    })
}

/// DELETE /api/v1/analysis/jobs/{job} — durable cooperative cancellation.
pub async fn cancel_job(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let current = state
        .store
        .analysis_request(&job_id)
        .await?
        .ok_or(ApiError::NotFound("analysis job"))?;
    if matches!(current.state.as_str(), "ready" | "failed" | "cancelled") {
        return Ok(Json(
            request_value(&state, current, crate::state::clock_ms()).await?,
        ));
    }
    let now_ms = crate::state::clock_ms();
    let canceled = state
        .store
        .cancel_analysis_request_admin(&job_id, now_ms)
        .await?
        .ok_or(ApiError::NotFound("analysis job"))?;
    tracing::info!(job_id, "analysis job cancellation requested");
    Ok(Json(request_value(&state, canceled, now_ms).await?))
}

#[cfg(test)]
mod tests {
    use super::history_row_value;

    #[test]
    fn content_analysis_history_projects_typed_diagnostic_and_retry_state() {
        let diagnostic = plurx_core::content_analysis::IndexDiagnostic {
            version: 1,
            code: "index_probe_timeout".to_owned(),
            retryable: true,
            claim_fence: 7,
            attempt: 2,
            selected_stream: Some(3),
            expected_ms: Some(120_000),
            elapsed_ms: Some(30_000),
            budget_ms: Some(30_000),
            recorded_at_ms: 10,
            ..Default::default()
        }
        .encode_bounded()
        .expect("bounded diagnostic");
        let value = history_row_value(plurx_core::store::AnalysisHistoryRow {
            row_key: "job:retry".to_owned(),
            request_id: String::new(),
            job_id: "retry".to_owned(),
            file_id: 42,
            item_id: 0,
            title: "fixture".to_owned(),
            component: "fragment_index".to_owned(),
            force_rebuild: false,
            target_node_id: String::new(),
            request_state: String::new(),
            job_state: "queued".to_owned(),
            state: "queued".to_owned(),
            disposition: "automatic".to_owned(),
            action: "none".to_owned(),
            owner_node_id: String::new(),
            claim_epoch: 7,
            lease_expires_ms: 0,
            attempts: 2,
            not_before_ms: i64::MAX - 1,
            request_error_code: String::new(),
            job_error_code: "index_probe_timeout".to_owned(),
            job_attempt_errors: "index_budget_exceeded,index_probe_timeout".to_owned(),
            index_retry_deadline_ms: i64::MAX,
            index_diagnostic_json: diagnostic,
            created_at_ms: 1,
            updated_at_ms: 10,
            pipeline_version: "engine-v1".to_owned(),
            requested_generation: String::new(),
            priority: "normal".to_owned(),
            trigger: "background".to_owned(),
            cancel_requested: false,
            phase: "fragment_index".to_owned(),
            source_size: 100,
        });
        assert_eq!(value["durable_state"], "retry_wait");
        assert_eq!(value["effective_retry_at_ms"], i64::MAX - 1);
        assert_eq!(value["index_retry_deadline_ms"], i64::MAX);
        assert_eq!(value["index_diagnostic"]["selected_stream"], 3);
        assert_eq!(value["index_diagnostic"]["attempt"], 2);
        assert_eq!(
            value["job_attempt_errors"],
            serde_json::json!(["index_budget_exceeded", "index_probe_timeout"])
        );
        assert!(value["terminal_reason"].is_null());
    }

    #[test]
    fn content_analysis_history_tolerates_absent_legacy_diagnostic() {
        let mut row = plurx_core::store::AnalysisHistoryRow {
            row_key: "job:legacy".to_owned(),
            request_id: String::new(),
            job_id: "legacy".to_owned(),
            file_id: 42,
            item_id: 0,
            title: "legacy".to_owned(),
            component: "fragment_index".to_owned(),
            force_rebuild: false,
            target_node_id: String::new(),
            request_state: String::new(),
            job_state: "failed".to_owned(),
            state: "failed".to_owned(),
            disposition: "attention".to_owned(),
            action: "retry".to_owned(),
            owner_node_id: String::new(),
            claim_epoch: 1,
            lease_expires_ms: 0,
            attempts: 1,
            not_before_ms: 0,
            request_error_code: String::new(),
            job_error_code: "truncated".to_owned(),
            job_attempt_errors: String::new(),
            index_retry_deadline_ms: 0,
            index_diagnostic_json: String::new(),
            created_at_ms: 1,
            updated_at_ms: 1,
            pipeline_version: "legacy".to_owned(),
            requested_generation: String::new(),
            priority: "normal".to_owned(),
            trigger: "background".to_owned(),
            cancel_requested: false,
            phase: String::new(),
            source_size: 100,
        };
        let value = history_row_value(row.clone());
        assert!(value["index_diagnostic"].is_null());
        assert_eq!(value["terminal_reason"], "truncated");
        row.index_diagnostic_json = "{not json".to_owned();
        assert!(history_row_value(row)["index_diagnostic"].is_null());
    }

    #[test]
    fn standalone_structural_source_invalidation_is_projected_as_stale() {
        let value = history_row_value(plurx_core::store::AnalysisHistoryRow {
            row_key: "job:stale".to_owned(),
            request_id: String::new(),
            job_id: "stale".to_owned(),
            file_id: 1,
            item_id: 0,
            title: String::new(),
            component: "fragment_index".to_owned(),
            force_rebuild: false,
            target_node_id: String::new(),
            request_state: String::new(),
            job_state: "cancelled".to_owned(),
            state: "cancelled".to_owned(),
            disposition: "expected".to_owned(),
            action: "analyze_current".to_owned(),
            owner_node_id: String::new(),
            claim_epoch: 1,
            lease_expires_ms: 0,
            attempts: 0,
            not_before_ms: 0,
            request_error_code: String::new(),
            job_error_code: "source_superseded".to_owned(),
            job_attempt_errors: String::new(),
            index_retry_deadline_ms: 0,
            index_diagnostic_json: String::new(),
            created_at_ms: 1,
            updated_at_ms: 1,
            pipeline_version: "v1".to_owned(),
            requested_generation: String::new(),
            priority: "normal".to_owned(),
            trigger: "background".to_owned(),
            cancel_requested: false,
            phase: String::new(),
            source_size: 1,
        });
        assert_eq!(value["durable_state"], "stale");
    }

    /// The history page attributes every row to a node by id, so it has to
    /// carry the names for them. Asserted on the source because the handler
    /// needs a replicated `AppState` behind it, and the rendered end of the
    /// contract is `tests/web/analysis-node-names.test.js`.
    ///
    /// Nothing issues a request to this route and reads the response back, so
    /// the field name is agreed between this file and that one by spelling
    /// alone. `crates/plurxd/tests/cluster_activity.rs` proves the *accessor*
    /// against two real daemons, through `/activity/detail`; it says nothing
    /// about this route's wire shape.
    #[test]
    fn the_history_page_is_sent_the_names_for_the_nodes_it_attributes_rows_to() {
        let source = include_str!("analysis.rs");
        let handler = source
            .split_once("pub async fn jobs(")
            .expect("history handler")
            .1
            .split_once("\n#[cfg(test)]")
            .expect("module after jobs")
            .0;
        let read = handler
            .find("super::system::node_hostnames(&state, true)")
            .expect("the roster read");
        let published = handler
            .find("\"node_hostnames\": hostnames")
            .expect("the history page is sent the roster's machine names");
        assert!(read < published);
        // `AdminUser` is this route's permission, and it is extracted before
        // anything else runs. Passing `true` is that proof being handed on,
        // not a gate being skipped — so the extractor must still be there.
        assert!(handler.contains("_admin: AdminUser"));
        // A roster read that fails must cost the page its labels, not the
        // page: the shared reader swallows the error, so no `?` may appear on
        // this call.
        assert!(!handler.contains("node_hostnames(&state, true).await?"));
        // Unconditional, unlike the activity read. Every reader here is
        // already an admin, so presence answers nothing and an absent field
        // would only make the client guess.
        assert!(!handler.contains("if clustered"));
    }
}
