//! Administrator observation and control of durable background work: the
//! Activity page's list and overview, cancel, retry, front of queue, run on
//! a node, and group pause.
use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use plurx_core::store::background_jobs::{
    job_group, job_pause_key, kind_supports_retry, summarize_activity, BackgroundJob, BlockedFacts,
    CancelJob, EnqueueOutcome, FrontOutcome, JobKind, JobListQuery, JobListRow, JobListState,
    JobPayload, JobState, WaiterQuery, JOB_CAUSE_WINDOW_MS, JOB_GROUPS, JOB_PROCESSING_WINDOW_MS,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ListQuery {
    /// A stored state, or `active`, `blocked`, `finished`, `all`.
    state: Option<JobListState>,
    kind: Option<JobKind>,
    group: Option<String>,
    node_id: Option<String>,
    /// Substring of the title, library name or job id.
    q: Option<String>,
    /// Normalized `requested_by`.
    by: Option<String>,
    limit: Option<usize>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
}

fn valid_id(id: &str) -> Result<(), ApiError> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| ApiError::BadRequest("invalid job identity".into()))
}

fn valid_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

fn valid_group(group: &str) -> Result<(), ApiError> {
    if JOB_GROUPS.contains(&group) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(format!(
            "unknown job group; one of {}",
            JOB_GROUPS.join(", ")
        )))
    }
}

/// Kinds whose failed or cancelled jobs `retry` accepts.
fn retry_supported(job: &BackgroundJob) -> bool {
    matches!(job.state, JobState::Failed | JobState::Cancelled)
        && matches!(
            job.supported_payload(),
            Ok(JobPayload::TranscodePrepare { .. }
                | JobPayload::FragmentIndexBuild { .. }
                | JobPayload::ArtifactHydrate { .. }
                | JobPayload::DvRefit { .. })
        )
}

pub(crate) fn summary(job: &BackgroundJob, now_ms: i64) -> Value {
    let kind = job
        .payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let file_id = job.payload.get("file_id").and_then(Value::as_i64);
    json!({
        "id": job.id, "kind": kind, "group": job_group(kind), "state": job.state, "priority": job.priority,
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
        "retry_supported": retry_supported(job),
        "observation": "durable_state", "observed_at_ms": now_ms,
    })
}

/// The plain sentence a blocked row shows.
fn blocked_reason(facts: &BlockedFacts) -> String {
    let detail = facts.detail.as_deref().unwrap_or("unknown");
    let node = facts.refused_by.as_deref().unwrap_or("a node");
    match facts.code.as_str() {
        "root_unreadable" => format!(
            "A node could not read the library folder {detail}; the scan waits for a node that can."
        ),
        "target_removed" => format!(
            "It is set to run on {node}, which has left the cluster; run it on another node."
        ),
        "refused" => {
            format!("{node} turned it down twice ({detail}); it waits for another node to take it.")
        }
        _ => "It cannot start as things are.".to_owned(),
    }
}

/// One Activity row: the job summary plus its title, group, requester,
/// queue position and, when it cannot start, why.
fn row_json(row: &JobListRow, now_ms: i64) -> Value {
    let mut value = summary(&row.job, now_ms);
    value["title"] = json!(row.title);
    value["library"] = json!(row.library);
    value["group"] = json!(row.group);
    value["requested_by"] = json!(row.requested_by);
    value["front"] = json!(row.front);
    // The placement every claim filters on, which a run-on pin also sets.
    if value["target_node_id"].is_null() {
        value["target_node_id"] = json!(row.target_node_id);
    }
    if let Some(item_id) = row.item_id {
        value["item_id"] = json!(item_id);
    }
    if let Some(position) = row.position {
        value["position"] = json!(position);
    }
    // A queued targeted request says what it waits on (contract v2 §5.1):
    // the oldest pending request of the job carries it.
    if row.job.state == JobState::Queued && value["targeted"] == true {
        if let Some(waiting_on) = &row.waiting_on {
            value["waiting_on"] = json!(waiting_on);
        }
    }
    value["blocked"] = json!(row.blocked.is_some());
    if let Some(facts) = &row.blocked {
        value["reason"] = json!(blocked_reason(facts));
        value["refused_by"] = json!(facts.refused_by);
        value["suggested_node"] = json!(facts.suggested_node);
    }
    value
}

pub async fn list(
    _admin: AdminUser,
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let offset = match &query.cursor {
        None => 0,
        Some(cursor) => cursor
            .parse::<usize>()
            .ok()
            .filter(|offset| *offset <= 1_000_000)
            .ok_or_else(|| ApiError::BadRequest("invalid job page or node filter".into()))?,
    };
    let limit = query.limit.unwrap_or(100);
    if limit == 0
        || limit > 100
        || query
            .node_id
            .as_deref()
            .is_some_and(|id| !valid_node_id(id))
        || query
            .q
            .as_deref()
            .is_some_and(|q| q.is_empty() || q.len() > 128)
        || query
            .by
            .as_deref()
            .is_some_and(|by| by.is_empty() || by.len() > 64)
    {
        return Err(ApiError::BadRequest(
            "invalid job page or node filter".into(),
        ));
    }
    if let Some(group) = &query.group {
        valid_group(group)?;
    }
    let now_ms = crate::state::clock_ms();
    let rows = |state_filter: Option<JobListState>, limit: usize| JobListQuery {
        state: state_filter,
        limit,
        now_ms,
        ..Default::default()
    };
    let (page, counts, completions, migration, repairs, running, cancelling) = tokio::try_join!(
        state.store.list_job_rows(JobListQuery {
            state: query.state,
            kind: query.kind,
            group: query.group,
            node_id: query.node_id,
            q: query.q,
            by: query.by,
            offset,
            limit,
            now_ms,
            ..Default::default()
        }),
        state.store.job_counts(now_ms),
        state.store.recent_job_completions(now_ms),
        state.store.job_migration_status(),
        state.store.artifact_repairs(false),
        state
            .store
            .list_job_rows(rows(Some(JobListState::Running), 100)),
        state
            .store
            .list_job_rows(rows(Some(JobListState::Cancelling), 100)),
    )?;
    let roster = state.cluster.membership_status().await.ok();
    let mut jobs = page
        .rows
        .iter()
        .map(|row| row_json(row, now_ms))
        .collect::<Vec<_>>();
    mark_stranded_pins(
        &mut jobs,
        roster.as_ref().map(|roster| roster.nodes.as_slice()),
    );
    let active_jobs = running
        .rows
        .iter()
        .chain(cancelling.rows.iter())
        .map(|row| row_json(row, now_ms))
        .collect::<Vec<_>>();
    let active_truncated = running.next_offset.is_some() || cancelling.next_offset.is_some();
    let repairs = repairs.iter().map(|repair| json!({
        "id":repair.id, "kind":repair.original_key.split(':').next().unwrap_or("artifact"),
        "target_node_id":repair.target_node_id, "phase":repair.phase, "job_id":repair.job_id,
        "age_ms":now_ms.saturating_sub(repair.created_at_ms).max(0), "updated_at_ms":repair.updated_at_ms,
    })).collect::<Vec<_>>();
    Ok(Json(
        json!({"jobs": jobs, "total": page.total, "repairs":repairs,
        "active_jobs": active_jobs, "active_truncated": active_truncated,
        "processing": {"window_ms": JOB_PROCESSING_WINDOW_MS, "nodes": completions},
        "counts": counts, "migration": migration,
        "next_cursor": page.next_offset.map(|offset| offset.to_string()),
        "observed_at_ms": now_ms}),
    ))
}

/// `GET /api/v1/cluster/jobs/overview`: what the Activity page's header,
/// group cards and side panels show. Definitions (computed here, from the
/// job history):
///
/// - pace: a group's attempts with outcome `succeeded` that finished in the
///   last 15 minutes (`completed_window`), per minute; `eta_ms` is the
///   group's queued count at that pace, `null` while the pace is zero.
/// - churn: attempts that finished in the last 5 minutes with outcome
///   `retry` (requeued and charged), `yielded` (requeued uncharged) or
///   `lease_expired` (abandoned, swept or taken over).
/// - causes: failed jobs last updated in the last 24 hours, across the whole
///   queue, by group and last error code.
/// - blocked: queued jobs that cannot start as things are (see
///   `BlockedFacts`).
/// - finished: terminal attempts of the last 30 minutes, by kind.
pub async fn overview(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let now_ms = crate::state::clock_ms();
    let keys = std::iter::once(job_pause_key(None))
        .chain(JOB_GROUPS.iter().map(|group| job_pause_key(Some(group))))
        .collect::<Vec<_>>();
    let key_refs = keys.iter().map(String::as_str).collect::<Vec<_>>();
    let listing = |state_filter, limit| JobListQuery {
        state: Some(state_filter),
        limit,
        now_ms,
        ..Default::default()
    };
    let (observation, running, blocked, counts, settings) = tokio::try_join!(
        state.store.job_overview(now_ms),
        state
            .store
            .list_job_rows(listing(JobListState::Running, 50)),
        state
            .store
            .list_job_rows(listing(JobListState::Blocked, 50)),
        state.store.job_counts(now_ms),
        state.store.get_settings(&key_refs),
    )?;
    let paused = |group: Option<&str>| {
        settings
            .get(&job_pause_key(group))
            .is_some_and(|value| value == "true")
    };
    let summary = summarize_activity(&observation);
    let mut oldest = serde_json::Map::new();
    oldest.insert("all".into(), json!(summary.oldest_queued_ms));
    let groups = summary
        .groups
        .iter()
        .map(|group| {
            oldest.insert(group.id.into(), json!(group.oldest_queued_ms));
            json!({"id": group.id, "running": group.running, "queued": group.queued,
                "blocked": group.blocked, "failed_24h": group.failed_24h,
                "paused": paused(Some(group.id)), "completed_window": group.completed_window,
                "pace_window_ms": group.pace_window_ms, "pace_per_min": group.pace_per_min,
                "eta_ms": group.eta_ms, "last_finished_ms": group.last_finished_ms})
        })
        .collect::<Vec<_>>();
    // A single finished job is shown by its title.
    let single = summary
        .finished
        .iter()
        .filter(|finished| finished.count == 1)
        .filter_map(|finished| finished.last.as_ref().map(|last| last.job_id.clone()))
        .take(100)
        .collect::<Vec<_>>();
    let labels = state.store.job_labels(&single).await?;
    let finished = summary
        .finished
        .iter()
        .map(|finished| {
            let mut value = json!({"group": finished.group, "kind": finished.kind,
                "count": finished.count, "succeeded": finished.succeeded,
                "failed": finished.failed, "last_ms": finished.last_ms,
                "node_id": finished.last.as_ref().map(|last| &last.node_id),
                "nodes": finished.nodes});
            if let (1, Some(last)) = (finished.count, &finished.last) {
                value["title"] = json!(labels
                    .iter()
                    .find(|label| label.id == last.job_id)
                    .and_then(|label| label.title.clone()));
                value["took_ms"] = json!(last
                    .finished_at_ms
                    .saturating_sub(last.started_at_ms)
                    .max(0));
            }
            value
        })
        .collect::<Vec<_>>();
    // Queued jobs pinned to a node that stopped taking work are blocked too;
    // the store cannot see maintenance, so they are found from the roster.
    let roster = state.cluster.membership_status().await.ok();
    let mut blocked_rows = blocked
        .rows
        .iter()
        .map(|row| row_json(row, now_ms))
        .collect::<Vec<_>>();
    let mut stranded = Vec::new();
    if let Some(roster) = roster.as_ref() {
        for node in roster
            .nodes
            .iter()
            .filter(|node| node_takes_work(node, None).is_err())
        {
            let page = state
                .store
                .list_job_rows(JobListQuery {
                    state: Some(JobListState::Queued),
                    node_id: Some(node.node_id.clone()),
                    limit: 50,
                    now_ms,
                    ..Default::default()
                })
                .await?;
            stranded.extend(page.rows.iter().map(|row| row_json(row, now_ms)));
        }
    }
    mark_stranded_pins(
        &mut stranded,
        roster.as_ref().map(|roster| roster.nodes.as_slice()),
    );
    stranded
        .retain(|row| row["blocked"] == true && !blocked_rows.iter().any(|b| b["id"] == row["id"]));
    let stranded_total = i64::try_from(stranded.len()).unwrap_or(i64::MAX);
    blocked_rows.extend(stranded);
    let node_counts = observation
        .nodes
        .iter()
        .map(|count| {
            (
                count.node_id.clone(),
                json!({"running": count.running, "queued_pinned": count.queued_pinned}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let causes = summary
        .causes
        .iter()
        .map(|cause| {
            json!({"group": cause.group, "code": cause.code, "count": cause.count,
            "nodes": cause.nodes, "retryable": cause.retryable, "last_ms": cause.last_ms})
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "observed_at_ms": now_ms,
        "paused_all": paused(None),
        "groups": groups,
        "churn": summary.churn,
        "causes": causes,
        "running": running.rows.iter().map(|row| row_json(row, now_ms)).collect::<Vec<_>>(),
        "running_total": running.total,
        "blocked": blocked_rows,
        "blocked_total": blocked.total + stranded_total,
        // Per-node counts, not capped rows: running by owner, queued only
        // where the job is pinned or targeted to that node.
        "nodes": node_counts,
        "finished": finished,
        "oldest_queued_ms": oldest,
        "overdue_manual": counts.iter().map(|count| count.overdue_manual).sum::<i64>(),
    })))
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
    if state.store.prioritize_enhancement_job(&id, now_ms).await? {
        return Ok(Json(json!({"id": id, "prioritized": true})));
    }
    // A claim takes the job off the front, so the store has nothing to raise
    // once the title is being worked on. Wanting it sooner is already met;
    // say so rather than refuse. Nothing is recorded for a later retry.
    let running = state
        .store
        .background_job(&id)
        .await?
        .is_some_and(|current| current.state == JobState::Running);
    if !running {
        return Err(ApiError::Conflict(
            "This enhancement job could not be prioritized".into(),
        ));
    }
    Ok(Json(
        json!({"id": id, "prioritized": false, "running": true}),
    ))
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
    /// Run the retry only on this committed member.
    #[serde(default)]
    node_id: Option<String>,
}

pub async fn retry(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RetryBody>,
) -> Result<Json<Value>, ApiError> {
    valid_id(&id)?;
    valid_id(&body.request_id)?;
    let job = state
        .store
        .background_job(&id)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    if let Some(node_id) = &body.node_id {
        eligible_node(&state, node_id, job_kind(&job)).await?;
    }
    retry_job(
        &state,
        admin.id,
        &job,
        &body.request_id,
        body.node_id.as_deref(),
    )
    .await
    .map(Json)
}

fn job_kind(job: &BackgroundJob) -> Option<plurx_core::store::background_jobs::JobKind> {
    job.supported_payload().ok().map(|payload| payload.kind())
}

/// Refuse to pin work to a node that would never start it: not a committed
/// member, being removed, in maintenance (it takes no new work), or a
/// learner, which runs only artifact work and only while it is serving
/// reads. `kind` is the job's kind when there is one job to place. A
/// standalone server is its own only member.
async fn eligible_node(
    state: &AppState,
    node_id: &str,
    kind: Option<plurx_core::store::background_jobs::JobKind>,
) -> Result<(), ApiError> {
    if !valid_node_id(node_id) {
        return Err(ApiError::BadRequest("invalid node identity".into()));
    }
    let Ok(status) = state.cluster.membership_status().await else {
        return if node_id == state.node_id {
            Ok(())
        } else {
            Err(ApiError::Conflict(
                "The cluster roster is unavailable, so the node cannot be checked.".into(),
            ))
        };
    };
    if status.nodes.is_empty() && node_id == state.node_id {
        return Ok(());
    }
    let Some(node) = status
        .nodes
        .iter()
        .find(|node| node.node_id == node_id && !node.removal_pending)
    else {
        return Err(ApiError::Conflict(
            "That node is not a member of this cluster.".into(),
        ));
    };
    node_takes_work(node, kind).map_err(ApiError::Conflict)
}

/// Why `node` would never claim work of `kind`, in a plain sentence.
fn node_takes_work(
    node: &plurx_core::cluster::membership::ClusterNodeRecord,
    kind: Option<plurx_core::store::background_jobs::JobKind>,
) -> Result<(), String> {
    let name = if node.hostname.is_empty() {
        node.node_id.as_str()
    } else {
        node.hostname.as_str()
    };
    if node.maintenance {
        return Err(format!(
            "{name} is in maintenance and is not taking new work."
        ));
    }
    if node.role == plurx_core::cluster::membership::NodeRole::Learner && !node.is_voter {
        if !node.bounded_read_ready {
            return Err(format!(
                "{name} is a learner that is not serving, so it does not take background work."
            ));
        }
        if kind.is_some_and(|kind| !kind.permits_artifact_execution()) {
            return Err(format!(
                "{name} is a learner; it runs only media preparation and analysis, not this kind of job."
            ));
        }
    }
    Ok(())
}

/// A pinned retry's answer names the node only when the job it created is
/// pinned there now. A retry that joined existing work (`existing`) pinned
/// nothing, so it names no node.
async fn with_pinned_node(state: &AppState, mut outcome: Value) -> Result<Value, ApiError> {
    if outcome["outcome"] != "accepted" {
        return Ok(outcome);
    }
    let Some(job_id) = outcome["job_id"].as_str().map(str::to_owned) else {
        return Ok(outcome);
    };
    let target = state
        .store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Queued),
            q: Some(job_id.clone()),
            limit: 1,
            now_ms: crate::state::clock_ms(),
            ..Default::default()
        })
        .await?
        .rows
        .into_iter()
        .find(|row| row.job.id == job_id)
        .and_then(|row| row.target_node_id);
    if let Some(target) = target {
        outcome["node_id"] = json!(target);
    }
    Ok(outcome)
}

/// Queued rows pinned to a node that has stopped taking work (maintenance,
/// or a learner that is not serving) are blocked: shown with a reason, the
/// node that holds them up and a node that could take them. A node that left
/// is already blocked by the store (`target_removed`).
fn mark_stranded_pins(
    rows: &mut [Value],
    roster: Option<&[plurx_core::cluster::membership::ClusterNodeRecord]>,
) {
    let Some(nodes) = roster else {
        return;
    };
    for row in rows.iter_mut() {
        if row["state"] != "queued" || row["blocked"] == true {
            continue;
        }
        let Some(target) = row["target_node_id"].as_str().map(str::to_owned) else {
            continue;
        };
        let kind = row["kind"]
            .as_str()
            .and_then(|kind| serde_json::from_value(json!(kind)).ok());
        let Some(node) = nodes.iter().find(|node| node.node_id == target) else {
            continue;
        };
        if let Err(reason) = node_takes_work(node, kind) {
            let suggested = nodes
                .iter()
                .find(|other| {
                    other.node_id != target
                        && !other.removal_pending
                        && node_takes_work(other, kind).is_ok()
                })
                .map(|other| other.node_id.clone());
            row["blocked"] = json!(true);
            row["reason"] = json!(format!(
                "It is set to run on a node that is not taking work: {reason} Run it on another node."
            ));
            row["refused_by"] = json!(target);
            row["suggested_node"] = json!(suggested);
        }
    }
}

/// Refuse to place a job whose payload names the node it must run on.
fn placeable(job: &BackgroundJob) -> Result<(), ApiError> {
    match job.supported_payload() {
        Ok(payload) if payload.target_node_id().is_some() => Err(ApiError::Conflict(
            "This job belongs to one node's own copy of the media, so it cannot run elsewhere."
                .into(),
        )),
        Ok(_) => Ok(()),
        Err(_) => Err(ApiError::Conflict(
            "This job needs a newer worker, so it cannot be moved.".into(),
        )),
    }
}

/// A fresh administrator retry of a failed or cancelled job, optionally
/// pinned to `node_id` (already validated as a member).
async fn retry_job(
    state: &AppState,
    admin_id: i64,
    job: &BackgroundJob,
    retry_request_id: &str,
    node_id: Option<&str>,
) -> Result<Value, ApiError> {
    use sha2::{Digest, Sha256};
    let id = job.id.clone();
    if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
        return Err(ApiError::Conflict(
            "only failed or cancelled work can be retried".into(),
        ));
    }
    if let Some(node_id) = node_id {
        placeable(job)?;
        eligible_node(state, node_id, job_kind(job)).await?;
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
            admin_id, retry_request_id
        ));
        let request_id = uuid::Uuid::from_slice(&digest[..16])
            .expect("digest UUID")
            .to_string();
        if let Some(existing) = state.store.analysis_request(&request_id).await? {
            return Ok(
                json!({"outcome":"existing", "analysis_request_id":existing.request_id, "state":existing.state}),
            );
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
                    target_node_id: node_id.map_or_else(|| state.node_id.clone(), str::to_owned),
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
        super::analysis::kick_analysis_queue(state);
        tracing::info!(
            job_id = id,
            user_id = admin_id,
            successor_id = request_id,
            "durable fragment work explicitly retried"
        );
        return Ok(
            json!({"outcome":"accepted", "analysis_request_id":request_id, "state":request.state}),
        );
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
        .retry_background_job(&id, retry_request_id, admin_id, now_ms, node_id)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    match outcome {
        EnqueueOutcome::Accepted { .. } | EnqueueOutcome::Existing { .. } => {
            tracing::info!(
                job_id = id,
                user_id = admin_id,
                request_id = retry_request_id,
                "durable work explicitly retried"
            );
            serde_json::to_value(outcome).map_err(|error| ApiError::BadRequest(error.to_string()))
        }
        EnqueueOutcome::SourceChanged => Err(ApiError::Conflict(
            "source changed or artifact retired; request new work from the file".into(),
        )),
        EnqueueOutcome::QueueFull => Err(ApiError::Conflict(
            "durable queue is full; retry later".into(),
        )),
        EnqueueOutcome::UserQuota => Err(ApiError::Conflict(
            "this account has as much queued work as it may; retry later".into(),
        )),
        EnqueueOutcome::JobCancelling { .. } => Err(ApiError::Conflict(
            "the earlier run is still stopping; retry in a moment".into(),
        )),
        EnqueueOutcome::DomainTerminal => Err(ApiError::Conflict(
            "this work can no longer be produced; request new work from the file".into(),
        )),
        _ => Err(ApiError::Conflict(
            "retry conflicts with the current work or request identity".into(),
        )),
    }
}

/// `POST /api/v1/cluster/jobs/{id}/front`: any queued job is claimed next,
/// by whichever eligible node takes work of its kind first.
pub async fn front(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    valid_id(&id)?;
    state
        .store
        .background_job(&id)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    match state
        .store
        .front_background_job(&id, crate::state::clock_ms())
        .await?
    {
        FrontOutcome::Fronted => {
            tracing::info!(
                job_id = id,
                user_id = admin.id,
                "job moved to the front of the queue"
            );
            Ok(Json(json!({"id": id, "front": true})))
        }
        FrontOutcome::NotQueued => Err(ApiError::Conflict(
            "Only queued work waiting to start can move to the front of the queue.".into(),
        )),
        FrontOutcome::Unavailable => Err(ApiError::Conflict(
            "The queue cannot reorder work until every node has finished upgrading.".into(),
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunOnBody {
    /// The node to pin to; `null` clears a queued job's pin.
    node_id: Option<String>,
}

/// `POST /api/v1/cluster/jobs/{id}/run-on`: a queued job is pinned so only
/// that node claims it (`node_id: null` unpins it); a failed or cancelled one
/// is retried pinned there.
pub async fn run_on(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RunOnBody>,
) -> Result<Json<Value>, ApiError> {
    valid_id(&id)?;
    let job = state
        .store
        .background_job(&id)
        .await?
        .ok_or(ApiError::NotFound("background job"))?;
    if let Some(node_id) = &body.node_id {
        eligible_node(&state, node_id, job_kind(&job)).await?;
    }
    placeable(&job)?;
    match (job.state, body.node_id) {
        (JobState::Queued, node_id) => {
            if !state
                .store
                .pin_background_job(&id, node_id.as_deref(), crate::state::clock_ms())
                .await?
            {
                return Err(ApiError::Conflict(
                    "This job started or finished before it could be moved.".into(),
                ));
            }
            tracing::info!(
                job_id = id,
                user_id = admin.id,
                node_id = node_id.as_deref().unwrap_or("any"),
                "queued job placement changed"
            );
            Ok(Json(match node_id {
                Some(node_id) => json!({"id": id, "outcome": "pinned", "node_id": node_id}),
                None => json!({"id": id, "outcome": "unpinned"}),
            }))
        }
        (JobState::Failed | JobState::Cancelled, Some(node_id)) => {
            let request_id = uuid::Uuid::new_v4().to_string();
            let outcome = retry_job(&state, admin.id, &job, &request_id, Some(&node_id)).await?;
            Ok(Json(with_pinned_node(&state, outcome).await?))
        }
        (JobState::Failed | JobState::Cancelled, None) => Err(ApiError::Conflict(
            "Only queued work can be unpinned.".into(),
        )),
        (JobState::Running | JobState::Cancelling | JobState::Succeeded, _) => {
            Err(ApiError::Conflict(
                "Only queued, failed or cancelled work can be sent to a node.".into(),
            ))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseBody {
    /// A job group, or `null` for all background work.
    group: Option<String>,
    paused: bool,
}

/// `POST /api/v1/cluster/jobs/pause`: a replicated pause of one group or of
/// all background work. Claims of a paused group stop on every node; work
/// already running finishes. Playback and recordings are not background
/// jobs and never pause.
pub async fn pause(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Json(body): Json<PauseBody>,
) -> Result<Json<Value>, ApiError> {
    if let Some(group) = &body.group {
        valid_group(group)?;
    }
    let key = job_pause_key(body.group.as_deref());
    state
        .store
        .put_setting(&key, if body.paused { "true" } else { "false" })
        .await?;
    if !body.paused && matches!(body.group.as_deref(), None | Some("analysis")) {
        super::analysis::kick_analysis_queue(&state);
    }
    tracing::info!(
        user_id = admin.id,
        group = body.group.as_deref().unwrap_or("all"),
        paused = body.paused,
        "background work pause changed"
    );
    Ok(Json(json!({"group": body.group, "paused": body.paused})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryCauseBody {
    group: String,
    code: String,
    #[serde(default)]
    node_id: Option<String>,
}

/// At most this many failed jobs are retried by one request.
const RETRY_CAUSE_LIMIT: usize = 500;

/// `POST /api/v1/cluster/jobs/retry-cause`: retry every failed job of the
/// overview's cause (group and last error code, failed in the last 24
/// hours) whose kind takes a retry, optionally pinned to one node.
pub async fn retry_cause(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Json(body): Json<RetryCauseBody>,
) -> Result<Json<Value>, ApiError> {
    valid_group(&body.group)?;
    if body.code.is_empty() || body.code.len() > 64 {
        return Err(ApiError::BadRequest("invalid error code".into()));
    }
    if let Some(node_id) = &body.node_id {
        eligible_node(&state, node_id, None).await?;
    }
    let now_ms = crate::state::clock_ms();
    let (mut retried, mut existing, mut skipped) = (0_usize, 0_usize, 0_usize);
    // Keyset over (updated_at_ms, id): a retry can touch the rows behind
    // it, and an offset would then skip or repeat jobs.
    let mut after = None;
    loop {
        let page = state
            .store
            .list_job_rows(JobListQuery {
                state: Some(JobListState::Failed),
                group: Some(body.group.clone()),
                error_code: Some(body.code.clone()),
                updated_after_ms: Some(now_ms - JOB_CAUSE_WINDOW_MS),
                // A failed job whose retry is already queued or running is
                // not retried again by a second click.
                without_live_retry: true,
                after: after.clone(),
                limit: 100,
                now_ms,
                ..Default::default()
            })
            .await?;
        for row in &page.rows {
            let kind = row
                .job
                .payload
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("");
            if retried + existing + skipped >= RETRY_CAUSE_LIMIT {
                break;
            }
            if !kind_supports_retry(kind) {
                skipped += 1;
                continue;
            }
            let request_id = uuid::Uuid::new_v4().to_string();
            match retry_job(
                &state,
                admin.id,
                &row.job,
                &request_id,
                body.node_id.as_deref(),
            )
            .await
            {
                Ok(outcome) if outcome["outcome"] == "existing" => existing += 1,
                Ok(_) => retried += 1,
                Err(error) => {
                    tracing::debug!(job_id = row.job.id, ?error, "cause retry skipped a job");
                    skipped += 1;
                }
            }
        }
        let more = page.next_offset.is_some();
        after = page
            .rows
            .last()
            .map(|row| plurx_core::store::background_jobs::JobListCursor {
                updated_at_ms: row.job.updated_at_ms,
                id: row.job.id.clone(),
            });
        if !more || after.is_none() || retried + existing + skipped >= RETRY_CAUSE_LIMIT {
            break;
        }
    }
    let note = match (retried + existing, skipped) {
        (0, 0) => "No failed jobs match this cause any more.".to_owned(),
        (retried, 0) => format!("Retried {retried} failed job{}.", plural(retried)),
        (0, skipped) => format!(
            "None of the {skipped} failed job{} could be retried: their kind has no retry, their source changed, or they must run on their own node.",
            plural(skipped)
        ),
        (retried, skipped) => format!(
            "Retried {retried} failed job{}; {skipped} could not be retried.",
            plural(retried)
        ),
    };
    tracing::info!(
        user_id = admin.id,
        group = body.group,
        code = body.code,
        retried,
        existing,
        skipped,
        "failure cause retried"
    );
    Ok(Json(
        json!({"retried": retried, "existing": existing, "skipped": skipped, "note": note}),
    ))
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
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

#[cfg(test)]
mod placement_tests {
    use super::{mark_stranded_pins, node_takes_work};
    use plurx_core::cluster::membership::ClusterNodeRecord;
    use plurx_core::store::background_jobs::JobKind;
    use serde_json::json;

    fn node(
        id: &str,
        role: &str,
        voter: bool,
        ready: bool,
        maintenance: bool,
    ) -> ClusterNodeRecord {
        serde_json::from_value(json!({
            "node_id": id, "hostname": id, "advertised_host": id, "raft_id": 1,
            "role": role, "is_voter": voter, "is_leader": false, "reachable": true,
            "last_seen_at": 0, "removal_pending": false, "bounded_read_ready": ready,
            "maintenance": maintenance,
        }))
        .expect("node record")
    }

    /// A pin must not strand work: a node in maintenance, a learner that
    /// never serves and a learner for a kind it cannot run are refused.
    #[test]
    fn a_pin_is_refused_to_a_node_that_will_not_claim_it() {
        let voter = node("voter", "voter", true, true, false);
        let draining = node("draining", "voter", true, true, true);
        let idle_learner = node("idle", "learner", false, false, false);
        let learner = node("learner", "learner", false, true, false);
        assert!(node_takes_work(&voter, Some(JobKind::LibraryScan)).is_ok());
        assert!(
            node_takes_work(&draining, None).is_err_and(|reason| reason.contains("maintenance"))
        );
        assert!(
            node_takes_work(&idle_learner, Some(JobKind::FragmentIndexBuild))
                .is_err_and(|reason| reason.contains("not serving"))
        );
        assert!(node_takes_work(&learner, Some(JobKind::LibraryScan))
            .is_err_and(|reason| reason.contains("not this kind")));
        assert!(node_takes_work(&learner, Some(JobKind::FragmentIndexBuild)).is_ok());
    }

    /// A queued job pinned to a node that stopped taking work shows as
    /// blocked, naming the node and one that could run it.
    #[test]
    fn a_queued_pin_to_a_node_in_maintenance_shows_as_blocked() {
        let nodes = vec![
            node("draining", "voter", true, true, true),
            node("voter", "voter", true, true, false),
        ];
        let mut rows = vec![
            json!({"state": "queued", "kind": "library_scan", "blocked": false, "target_node_id": "draining"}),
            json!({"state": "queued", "kind": "library_scan", "blocked": false, "target_node_id": "voter"}),
        ];
        mark_stranded_pins(&mut rows, Some(&nodes));
        assert_eq!(rows[0]["blocked"], true);
        assert_eq!(rows[0]["refused_by"], "draining");
        assert_eq!(rows[0]["suggested_node"], "voter");
        assert!(rows[0]["reason"]
            .as_str()
            .is_some_and(|r| r.contains("maintenance")));
        assert_eq!(rows[1]["blocked"], false, "a working node's pin is fine");
    }
}
