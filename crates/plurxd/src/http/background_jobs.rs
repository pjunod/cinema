//! Administrator observation and cancellation of durable background work.
use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use plurx_core::store::background_jobs::{
    BackgroundJob, CancelJob, EnqueueOutcome, JobKind, JobPayload, JobQuery, JobState, WaiterQuery,
    JOB_PROCESSING_WINDOW_MS,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ListQuery {
    state: Option<JobState>,
    kind: Option<JobKind>,
    node_id: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

fn valid_id(id: &str) -> Result<(), ApiError> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| ApiError::BadRequest("invalid job identity".into()))
}

pub(crate) fn summary(job: &BackgroundJob, now_ms: i64) -> Value {
    let kind = job
        .payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let file_id = job.payload.get("file_id").and_then(Value::as_i64);
    json!({
        "id": job.id, "kind": kind, "state": job.state, "priority": job.priority,
        "file_id": file_id.map(|id| id.to_string()),
        "library_id": job.payload.get("library_id").and_then(Value::as_i64),
        // Contract v2 targeted library work: its own job on the scan kind.
        "targeted": job.payload.get("generation").and_then(Value::as_str)
            == Some(plurx_core::store::background_jobs_library::LIBRARY_TARGETED_GENERATION),
        "fence": job.fence,
        "owner_node_id": job.token.as_ref().map(|token| &token.node_id),
        "target_node_id": job.supported_payload().ok().and_then(|payload| payload.target_node_id().map(str::to_owned)),
        "lease_expires_ms": job.token.as_ref().map(|token| token.lease_expires_ms),
        "created_at_ms": job.created_at_ms, "updated_at_ms": job.updated_at_ms,
        "age_ms": now_ms.saturating_sub(job.created_at_ms).max(0),
        "not_before_ms": job.not_before_ms, "failed_attempts": job.failed_attempts,
        "attempt_limit": job.attempt_limit, "yield_count": job.yield_count,
        "abandoned_count": job.abandoned_count, "error_code": job.last_error_code,
        "payload_version": job.payload_version, "supported": job.supported_payload().is_ok(),
        "retry_deadline_ms": job.retry_deadline_ms,
        "retry_supported": matches!(job.state, JobState::Failed | JobState::Cancelled)
            && matches!(job.supported_payload(), Ok(JobPayload::TranscodePrepare { .. }
                | JobPayload::FragmentIndexBuild { .. } | JobPayload::ArtifactHydrate { .. }
                | JobPayload::DvRefit { .. })),
        "observation": "durable_state", "observed_at_ms": now_ms,
    })
}

pub async fn list(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(cursor) = &query.cursor {
        valid_id(cursor)?;
    }
    let limit = query.limit.unwrap_or(100);
    if limit == 0
        || limit > 100
        || query.node_id.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 256
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
        })
    {
        return Err(ApiError::BadRequest(
            "invalid job page or node filter".into(),
        ));
    }
    let now_ms = crate::state::clock_ms();
    let (page, counts, completions, migration, repairs, running, cancelling) = tokio::try_join!(
        state.store.list_jobs(JobQuery {
            node_id: query.node_id,
            state: query.state,
            kind: query.kind,
            after_id: query.cursor,
            limit
        }),
        state.store.job_counts(now_ms),
        state.store.recent_job_completions(now_ms),
        state.store.job_migration_status(),
        state.store.artifact_repairs(false),
        state.store.list_jobs(JobQuery {
            node_id: None,
            state: Some(JobState::Running),
            kind: None,
            after_id: None,
            limit: 100
        }),
        state.store.list_jobs(JobQuery {
            node_id: None,
            state: Some(JobState::Cancelling),
            kind: None,
            after_id: None,
            limit: 100
        }),
    )?;
    let ids = page
        .jobs
        .iter()
        .chain(running.jobs.iter())
        .chain(cancelling.jobs.iter())
        .map(|job| job.id.clone())
        .collect::<Vec<_>>();
    // Keep label reads below the Store's 128-identity bound. The three
    // independently filtered pages can contain up to 300 identities.
    let mut labels = Vec::new();
    for page_ids in ids.chunks(100) {
        labels.extend(state.store.job_labels(page_ids).await?);
    }
    let labeled = |job: &BackgroundJob| {
        let mut row = summary(job, now_ms);
        if let Some(label) = labels.iter().find(|label| label.id == job.id) {
            row["title"] = json!(label.title);
            row["library"] = json!(label.library);
        }
        row
    };
    let mut jobs = page.jobs.iter().map(&labeled).collect::<Vec<_>>();
    // A queued targeted request says what it waits on (contract v2 §5.1):
    // the oldest pending request of the job carries it.
    for row in jobs
        .iter_mut()
        .filter(|row| row["targeted"] == true && row["state"] == "queued")
    {
        let Some(job_id) = row["id"].as_str().map(str::to_owned) else {
            continue;
        };
        let pending = state
            .store
            .library_work_requests(plurx_core::store::background_jobs::LibraryWorkQuery {
                job_id: Some(job_id),
                pending_only: true,
                limit: 1,
                ..Default::default()
            })
            .await?;
        if let Some(request) = pending.first() {
            // Advisory: a sidecar this node cannot read (a row written by a
            // newer or older build) leaves the listing without `waiting_on`
            // instead of failing it.
            match state.store.scan_request_v2(&request.request_id).await {
                Ok(Some(sidecar)) => row["waiting_on"] = json!(sidecar.waiting_on),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, request = %request.request_id, "reading scan request sidecar for the job listing");
                }
            }
        }
    }
    let active_jobs = running
        .jobs
        .iter()
        .chain(cancelling.jobs.iter())
        .map(labeled)
        .collect::<Vec<_>>();
    let active_truncated = running.next_after_id.is_some() || cancelling.next_after_id.is_some();
    let repairs = repairs.iter().map(|repair| json!({
        "id":repair.id, "kind":repair.original_key.split(':').next().unwrap_or("artifact"),
        "target_node_id":repair.target_node_id, "phase":repair.phase, "job_id":repair.job_id,
        "age_ms":now_ms.saturating_sub(repair.created_at_ms).max(0), "updated_at_ms":repair.updated_at_ms,
    })).collect::<Vec<_>>();
    Ok(Json(json!({"jobs": jobs, "repairs":repairs,
        "active_jobs": active_jobs, "active_truncated": active_truncated,
        "processing": {"window_ms": JOB_PROCESSING_WINDOW_MS, "nodes": completions},
        "counts": counts, "migration": migration, "next_cursor": page.next_after_id, "observed_at_ms": now_ms})))
}

#[derive(Default, Deserialize)]
pub struct DetailQuery {
    #[serde(default)]
    explain: bool,
}

pub async fn detail(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Result<Json<Value>, ApiError> {
    valid_id(&id)?;
    let job = state
        .store
        .background_job(&id)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    let (attempts, waiters, labels) = tokio::try_join!(
        state.store.job_attempts(&id),
        state.store.job_waiters(WaiterQuery {
            job_id: id.clone(),
            after: None,
            limit: 100,
        }),
        state.store.job_labels(std::slice::from_ref(&id))
    )?;
    let mut observed = summary(&job, crate::state::clock_ms());
    if query.explain {
        let now_ms = crate::state::clock_ms();
        let verdict = match job.supported_payload() {
            Ok(payload) => {
                state
                    .store
                    .explain_job_claim(plurx_core::store::background_jobs::ClaimJob {
                        job_id: id.clone(),
                        expected_revision: job.revision,
                        node_id: state.node_id.clone(),
                        boot_id: uuid::Uuid::new_v4().to_string(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: payload.kind(),
                        payload_version: job.payload_version,
                        now_ms,
                        dispatched_at_ms: now_ms,
                    })
                    .await?
            }
            Err(_) => None,
        };
        observed["claim_predicates"] = json!({
            "node_id": state.node_id,
            "observed_at_ms": now_ms,
            "evaluated": verdict.is_some(),
            "first_block": verdict.and_then(|v| v.block).map(|b| b.as_str()),
        });
    }
    if let Some(label) = labels.first() {
        observed["title"] = json!(label.title);
        observed["library"] = json!(label.library);
    }
    // Request identifiers, payloads, diagnostics, checkpoints, boot IDs and
    // publication references are not part of this operator response.
    Ok(Json(json!({"job": observed, "attempts": attempts,
        "waiters": waiters.waiters.iter().map(|waiter| json!({"state": waiter.state,
            "consumer_kind": waiter.consumer_kind, "target_node_id": waiter.target_node_id,
            "priority": waiter.priority, "deadline_ms": waiter.deadline_ms,
            "updated_at_ms": waiter.updated_at_ms, "failed_attempts": waiter.failed_attempts,
            "attempt_limit": waiter.attempt_limit, "not_before_ms": waiter.not_before_ms,
            "retry_deadline_ms": waiter.retry_deadline_ms, "error_code": waiter.last_error_code})).collect::<Vec<_>>(),
        "more_waiters": waiters.next.is_some()})))
}

pub async fn prioritize_enhancement(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    valid_id(&id)?;
    let now_ms = crate::state::clock_ms();
    state
        .store
        .background_job(&id)
        .await?
        .filter(|job| {
            matches!(
                job.supported_payload(),
                Ok(JobPayload::DvTitleScan { .. } | JobPayload::DvRefit { .. })
            )
        })
        .ok_or(ApiError::NotFound("enhancement job"))?;
    if !state.store.prioritize_enhancement_job(&id, now_ms).await? {
        return Err(ApiError::Conflict(
            "This enhancement job could not be prioritized".into(),
        ));
    }
    Ok(Json(json!({"id": id, "prioritized": true})))
}

pub async fn cancel(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    valid_id(&id)?;
    let now_ms = crate::state::clock_ms();
    let job = match state
        .store
        .cancel_job(CancelJob {
            job_id: id.clone(),
            now_ms,
        })
        .await?
    {
        Some(job) => job,
        None => state
            .store
            .background_job(&id)
            .await?
            .ok_or(ApiError::NotFound("background job"))?,
    };
    Ok(Json(summary(&job, now_ms)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryBody {
    /// Retained by the client across transport retries of the same click.
    request_id: String,
}

pub async fn retry(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RetryBody>,
) -> Result<Json<Value>, ApiError> {
    use sha2::{Digest, Sha256};
    valid_id(&id)?;
    valid_id(&body.request_id)?;
    let job = state
        .store
        .background_job(&id)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
        return Err(ApiError::Conflict(
            "only failed or cancelled work can be retried".into(),
        ));
    }
    let payload = job
        .supported_payload()
        .map_err(|_| ApiError::Conflict("this payload requires a compatible worker".into()))?;
    let now_ms = crate::state::clock_ms();
    if let JobPayload::FragmentIndexBuild {
        file_id,
        source_size,
        source_mtime,
        pipeline_digest,
        ..
    } = payload
    {
        // One deliberate request on this node; do not recreate another
        // consumer's cancelled delivery or renew all historical interests.
        let digest = Sha256::digest(format!(
            "fragment-retry:{}:{id}:{}",
            admin.id, body.request_id
        ));
        let request_id = uuid::Uuid::from_slice(&digest[..16])
            .expect("digest UUID")
            .to_string();
        if let Some(existing) = state.store.analysis_request(&request_id).await? {
            return Ok(Json(
                json!({"outcome":"existing", "analysis_request_id":existing.request_id, "state":existing.state}),
            ));
        }
        let file = state
            .store
            .get_file(file_id)
            .await?
            .filter(|file| file.size == source_size && file.mtime == source_mtime)
            .ok_or_else(|| {
                ApiError::Conflict(
                    "the source changed; request analysis of its current generation".into(),
                )
            })?;
        let engine = crate::ffmpeg::fragment_index_engine_digest().await;
        let identities = crate::state::fragment_index_video_identity_options(
            state.store.as_ref(),
            &file,
            state.transcode.dv_strippable(),
            state.transcode.dv_convert_enabled().await,
        )
        .await?;
        let mut matching = identities.into_iter().filter(|(video, _)| {
            crate::fragment_index_cluster::pipeline_digest(&file, &engine, *video)
                == pipeline_digest
        });
        let Some((_, video_identity)) = matching.next() else {
            return Err(ApiError::Conflict(
                "this pipeline changed; request a new analysis from the media detail page".into(),
            ));
        };
        if matching.next().is_some() {
            return Err(ApiError::Conflict(
                "the original video identity is ambiguous; request a specific analysis".into(),
            ));
        }
        let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
        let request = state
            .store
            .enqueue_analysis_request_with(
                &plurx_core::store::NewAnalysisRequest {
                    request_id: request_id.clone(),
                    file_id,
                    source_size,
                    source_mtime,
                    component: "fragment_index".into(),
                    pipeline_version: engine,
                    video_identity,
                    requested_generation: request_id.clone(),
                    priority: "forced".into(),
                    trigger: "admin".into(),
                    force_rebuild: true,
                    target_node_id: state.node_id.clone(),
                    not_before_ms: now_ms,
                    created_at_ms: now_ms,
                },
                live.as_deref(),
            )
            .await?;
        if request.request_id != request_id {
            return Err(ApiError::Conflict(
                "another explicit generation is already pending; follow its analysis request"
                    .into(),
            ));
        }
        super::analysis::kick_analysis_queue(&state);
        tracing::info!(
            job_id = id,
            user_id = admin.id,
            successor_id = request_id,
            "durable fragment work explicitly retried"
        );
        return Ok(Json(
            json!({"outcome":"accepted", "analysis_request_id":request_id, "state":request.state}),
        ));
    }
    if !matches!(
        payload,
        JobPayload::TranscodePrepare { .. }
            | JobPayload::ArtifactHydrate { .. }
            | JobPayload::DvRefit { .. }
    ) {
        return Err(ApiError::Conflict(
            "this job requires its domain retry action".into(),
        ));
    }
    let outcome = state
        .store
        .retry_background_job(&id, &body.request_id, admin.id, now_ms)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    match outcome {
        EnqueueOutcome::Accepted { .. } | EnqueueOutcome::Existing { .. } => {
            tracing::info!(
                job_id = id,
                user_id = admin.id,
                request_id = body.request_id,
                "durable work explicitly retried"
            );
            Ok(Json(serde_json::to_value(outcome).map_err(|error| {
                ApiError::BadRequest(error.to_string())
            })?))
        }
        EnqueueOutcome::SourceChanged => Err(ApiError::Conflict(
            "source changed or artifact retired; request new work from the file".into(),
        )),
        EnqueueOutcome::QueueFull => Err(ApiError::Conflict(
            "durable queue is full; retry later".into(),
        )),
        _ => Err(ApiError::Conflict(
            "retry conflicts with the current work or request identity".into(),
        )),
    }
}

/// Administrator-only: source paths are deliberately excluded from job lists.
pub async fn storage_domains(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let (domains, libraries) = tokio::try_join!(
        state.store.storage_domain_state(crate::state::clock_ms()),
        state.store.list_libraries()
    )?;
    Ok(Json(
        json!({"mappings": domains.applied, "libraries": libraries,
        "slots_per_domain": 2, "provider_slots": 2, "pending": domains.pending,
        "waiting_on": domains.waiting_on, "waiting_total": domains.waiting_total}),
    ))
}

pub async fn replace_storage_domains(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Json(mappings): Json<Vec<plurx_core::store::background_jobs_resources::StorageDomainMapping>>,
) -> Result<Json<Value>, ApiError> {
    plurx_core::store::background_jobs_resources::validate(&mappings)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let now = crate::state::clock_ms();
    if serde_json::to_vec(
        &json!({"mappings": &mappings, "saved_by": Some(admin.id), "now_ms": now}),
    )
    .map_err(|error| ApiError::BadRequest(error.to_string()))?
    .len()
        > 64 * 1024
    {
        return Err(ApiError::BadRequest(
            "storage domain configuration exceeds 64 KiB".into(),
        ));
    }
    let revision = state
        .store
        .save_storage_domains(mappings, Some(admin.id), now)
        .await?
        .ok_or_else(|| {
            ApiError::BadRequest(
                "A library root changed since this page loaded. Load library roots again.".into(),
            )
        })?;
    if state.jobs.may_run_cluster_jobs().await {
        // The desired revision is durable already. Applying is independent of
        // accepting the save; the existing upkeep loop retries failed applies.
        if let Err(error) = state.store.apply_pending_storage_domains(now).await {
            tracing::warn!(%error, revision, "saved storage domains await application");
        }
    }
    let domains = state.store.storage_domain_state(now).await?;
    let applied = domains
        .pending
        .as_ref()
        .is_some_and(|pending| pending.revision == revision && pending.state == "applied");
    Ok(Json(
        json!({"saved": true, "revision": revision, "applied": applied,
        "pending": domains.pending, "waiting_on": domains.waiting_on,
        "waiting_total": domains.waiting_total}),
    ))
}
