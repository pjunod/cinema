//! Administrator observation and control of durable background work: the
//! Activity page's list and overview, cancel, retry, front of queue, run on
//! a node, and group pause and drain.
use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use plurx_core::cluster::membership_types::{ClusterNodeRecord, NodeRole};
use plurx_core::store::background_jobs::{
    failure_is_settled, job_drain_key, job_group, job_pause_key, summarize_activity, BackgroundJob,
    BlockedFacts, CancelJob, EnqueueOutcome, FrontOutcome, GroupState, JobKind, JobListQuery,
    JobListRow, JobListState, JobPayload, JobState, RequestFailure, WaiterQuery, JOB_GROUPS,
    JOB_PROCESSING_WINDOW_MS,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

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
    /// Exact last error code (`unknown` matches none recorded), across every
    /// retained row; failures a later run superseded are left out.
    error_code: Option<String>,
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

/// An error code a cause names: what the overview reports and the list and
/// the cause retry take.
fn valid_error_code(code: &str) -> Result<(), ApiError> {
    if code.is_empty() || code.len() > 64 {
        return Err(ApiError::BadRequest("invalid error code".into()));
    }
    Ok(())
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

/// A failed job that newer work replaced, or whose last error is a verdict
/// about its file ([`failure_is_settled`]): a settled outcome, not a failure
/// to attend to, and nothing a retry could change.
fn settled_failure(job: &BackgroundJob) -> bool {
    job.state == JobState::Failed
        && failure_is_settled(
            job.payload
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or(""),
            job.last_error_code.as_deref().unwrap_or(""),
        )
}

/// Kinds whose failed or cancelled jobs `retry` accepts. A settled verdict
/// about the file takes none.
fn retry_supported(job: &BackgroundJob) -> bool {
    matches!(job.state, JobState::Failed | JobState::Cancelled)
        && !settled_failure(job)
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
        // The payload names the one node this job can run on (its own copy
        // of the media), so no other node can take it (`placeable`).
        "node_bound": job.supported_payload().is_ok_and(|payload| payload.target_node_id().is_some()),
        "lease_expires_ms": job.token.as_ref().map(|token| token.lease_expires_ms),
        "created_at_ms": job.created_at_ms, "updated_at_ms": job.updated_at_ms,
        "age_ms": now_ms.saturating_sub(job.created_at_ms).max(0),
        "not_before_ms": job.not_before_ms, "failed_attempts": job.failed_attempts,
        "attempt_limit": job.attempt_limit, "yield_count": job.yield_count,
        "abandoned_count": job.abandoned_count, "error_code": job.last_error_code,
        "payload_version": job.payload_version, "supported": job.supported_payload().is_ok(),
        "retry_deadline_ms": job.retry_deadline_ms,
        "retry_supported": retry_supported(job),
        // Replaced, or a verdict about the file: shown as settled, never as a failure.
        "settled": settled_failure(job),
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
            format!("{node} handed it back twice in a row ({detail}); it stays queued and is tried again.")
        }
        "holder_unreachable" => format!(
            "It copies artwork that {node} holds, and {node} cannot be reached; it waits for that server."
        ),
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
    // A failed or cancelled job's newest later run: "Retrying" while queued
    // or running, "Fixed by retry" once it succeeded.
    value["retry"] = json!(row.retry);
    value["blocked"] = json!(row.blocked.is_some());
    if let Some(facts) = &row.blocked {
        // The server this row waits for, which the overview counts it under.
        if facts.code == "holder_unreachable" {
            value["waits_for_node"] = json!(facts.refused_by);
        }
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
    if let Some(code) = &query.error_code {
        valid_error_code(code)?;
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
            without_superseded: query.error_code.is_some(),
            error_code: query.error_code,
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
    explain_output_waits(
        &state,
        &mut jobs,
        page.rows.iter().map(|row| &row.job).collect(),
    )
    .await;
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
///   `lease_expired` (abandoned, swept or taken over); for all work and per
///   group.
/// - eta: a group's queued work that can start (blocked left out) at its
///   pace; `null` while the pace is zero or the group (or all work) is
///   paused.
/// - causes: every retained failure no later run superseded, by group and
///   last error code, with failed analysis requests that never had a job
///   and that running again could help; `retry_count` is what `retry-cause` acts on now,
///   and `retrying` counts the failures whose newest later run is queued or
///   running (being retried, not failures nothing can retry).
/// - state: each switch, `running`, `draining` (new work declined, queued
///   work continues) or `paused` (nothing new is claimed).
/// - blocked: queued jobs that cannot start as things are (see
///   `BlockedFacts`).
/// - finished: terminal attempts of the last 30 minutes, by kind; `scan` is
///   what the library scans among them found, `null` when it is not known for
///   all of them.
pub async fn overview(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let now_ms = crate::state::clock_ms();
    let keys = std::iter::once(None)
        .chain(JOB_GROUPS.iter().map(|group| Some(*group)))
        .flat_map(|group| [job_pause_key(group), job_drain_key(group)])
        .collect::<Vec<_>>();
    let key_refs = keys.iter().map(String::as_str).collect::<Vec<_>>();
    let listing = |state_filter, limit| JobListQuery {
        state: Some(state_filter),
        limit,
        now_ms,
        ..Default::default()
    };
    let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
    let (observation, running, blocked, counts, settings) = tokio::try_join!(
        state.store.job_overview(now_ms, live.as_deref()),
        state
            .store
            .list_job_rows(listing(JobListState::Running, 50)),
        state
            .store
            .list_job_rows(listing(JobListState::Blocked, 50)),
        state.store.job_counts(now_ms),
        state.store.get_settings(&key_refs),
    )?;
    let switch = |key: String| settings.get(&key).is_some_and(|value| value == "true");
    let paused = |group: Option<&str>| switch(job_pause_key(group));
    let group_state = |group: Option<&str>| {
        GroupState::from_switches(paused(group), switch(job_drain_key(group)))
    };
    let summary = summarize_activity(&observation);
    let mut oldest = serde_json::Map::new();
    oldest.insert("all".into(), json!(summary.oldest_queued_ms));
    let groups = summary
        .groups
        .iter()
        .map(|group| {
            oldest.insert(group.id.into(), json!(group.oldest_queued_ms));
            // Nothing is claimed while paused, so no finish time is honest.
            let held = paused(Some(group.id)) || paused(None);
            json!({"id": group.id, "running": group.running, "queued": group.queued,
                "blocked": group.blocked, "failed_24h": group.failed_24h,
                "state": group_state(Some(group.id)), "paused": paused(Some(group.id)),
                // Every group's new work passes one admission (the job
                // enqueue, and for analysis the request enqueue too).
                "drainable": true,
                "completed_window": group.completed_window,
                "pace_window_ms": group.pace_window_ms, "pace_per_min": group.pace_per_min,
                "eta_ms": if held { None } else { group.eta_ms },
                "churn": group.churn, "last_finished_ms": group.last_finished_ms})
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
                "nodes": finished.nodes, "scan": finished.scan});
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
    // Each node that is not serving, why, and whether it holds more queued
    // rows than the sample read here.
    let mut not_serving = Vec::new();
    if let Some(roster) = roster.as_ref() {
        for node in roster.nodes.iter() {
            let Err(reason) = node_takes_work(node, None) else {
                continue;
            };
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
            not_serving.push((node.node_id.clone(), reason, page.next_offset.is_some()));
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
    let blocked_cut = blocked.total > i64::try_from(blocked.rows.len()).unwrap_or(i64::MAX);
    blocked_rows.extend(stranded);
    let waiting_on_nodes = waiting_on_nodes(
        &blocked_rows,
        &not_serving,
        roster
            .as_ref()
            .map_or(&[], |roster| roster.nodes.as_slice()),
        blocked_cut,
    );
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
            json!({"group": cause.group, "kind": cause.kind, "code": cause.code,
            "count": cause.count, "retry_count": cause.retry_count,
            "retrying": cause.retrying, "request_only": cause.request_only, "nodes": cause.nodes,
            "retryable": cause.retryable, "last_ms": cause.last_ms})
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "observed_at_ms": now_ms,
        "paused_all": paused(None),
        "state_all": group_state(None),
        "groups": groups,
        "churn": summary.churn,
        "causes": causes,
        "running": running.rows.iter().map(|row| row_json(row, now_ms)).collect::<Vec<_>>(),
        "running_total": running.total,
        "blocked": blocked_rows,
        "blocked_total": blocked.total + stranded_total,
        // The node-bound rows among `blocked`, counted by the server they
        // wait for: one thing to know per server, not one per job.
        "waiting_on_nodes": waiting_on_nodes,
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
    let (attempts, waiters, labels, retry) = tokio::try_join!(
        state.store.job_attempts(&id),
        state.store.job_waiters(WaiterQuery {
            job_id: id.clone(),
            after: None,
            limit: 100,
        }),
        state.store.job_labels(std::slice::from_ref(&id)),
        state.store.latest_job_run(&id),
    )?;
    let mut observed = summary(&job, crate::state::clock_ms());
    observed["retry"] = json!(retry);
    explain_output_waits(&state, std::slice::from_mut(&mut observed), vec![&job]).await;
    // The bounded index diagnostic an analysis build recorded: selected
    // stream, timing provenance, coverage, output, budget, exit and stderr
    // tail. Never a path; `decode_bounded` refuses anything out of shape.
    observed["index_diagnostic"] = json!(
        plurx_core::content_analysis::IndexDiagnostic::decode_bounded(&job.index_diagnostic_json)
    );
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
    // Request identifiers, payloads, checkpoints, boot IDs and publication
    // references are not part of this operator response; the one diagnostic
    // is the bounded index diagnostic above.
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
    node: &ClusterNodeRecord,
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
    if node.role == NodeRole::Learner && !node.is_voter {
        if !node.bounded_read_ready {
            return Err(format!(
                "{name} is a learner that is not serving, so it does not take background work."
            ));
        }
        if kind.is_some_and(|kind| !kind.permits_learner_execution()) {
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
/// node that holds them up and a node that could take them. A row whose
/// payload names its node (`node_bound`) cannot run anywhere else, so no
/// other node is suggested. When that node takes no work at all the row waits
/// for it (`waits_for_node`); when the node only does not run that kind of
/// job, the row says so and waits for nothing. A node that left is already
/// blocked by the store (`target_removed`).
fn mark_stranded_pins(rows: &mut [Value], roster: Option<&[ClusterNodeRecord]>) {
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
            let bound = row["node_bound"] == true;
            let suggested = nodes
                .iter()
                .find(|other| {
                    !bound
                        && other.node_id != target
                        && !other.removal_pending
                        && node_takes_work(other, kind).is_ok()
                })
                .map(|other| other.node_id.clone());
            // Whether the node takes no work at all, or only not this kind.
            let waits = bound && node_takes_work(node, None).is_err();
            row["blocked"] = json!(true);
            if waits {
                row["waits_for_node"] = json!(target);
            }
            row["reason"] = json!(if waits {
                format!("It can only run on that server, so it waits for it: {reason}")
            } else if bound {
                format!(
                    "It can only run on that server, which does not run this kind of job: {reason}"
                )
            } else {
                format!(
                    "It is set to run on a node that is not taking work: {reason} Run it on another node."
                )
            });
            row["refused_by"] = json!(target);
            row["suggested_node"] = json!(suggested);
        }
    }
}

/// The blocked rows that wait for a server (`waits_for_node`), counted by
/// that server, so one server that is down or not serving is one thing to
/// know. `count` is those rows: `bound` of them can only run there, and
/// `unreachable` of them copy what it holds. `reason` says why they wait, and
/// `more` that the server may hold more than the rows read (`not_serving`
/// is each node not taking work, why, and whether its sample was cut short;
/// `blocked_cut`, whether the store's blocked page was).
fn waiting_on_nodes(
    blocked: &[Value],
    not_serving: &[(String, String, bool)],
    nodes: &[ClusterNodeRecord],
    blocked_cut: bool,
) -> Vec<Value> {
    let mut waits: Vec<(&str, usize, usize)> = Vec::new();
    for row in blocked {
        let Some(node_id) = row["waits_for_node"].as_str() else {
            continue;
        };
        let at = match waits.iter().position(|(id, _, _)| *id == node_id) {
            Some(at) => at,
            None => {
                waits.push((node_id, 0, 0));
                waits.len() - 1
            }
        };
        if row["node_bound"] == true {
            waits[at].1 += 1;
        } else {
            waits[at].2 += 1;
        }
    }
    waits
        .into_iter()
        .map(|(node_id, bound, unreachable)| {
            let stopped = not_serving.iter().find(|(id, _, _)| id == node_id);
            let name = nodes
                .iter()
                .find(|node| node.node_id == node_id && !node.hostname.is_empty())
                .map_or(node_id, |node| node.hostname.as_str());
            let reason = match stopped {
                Some((_, reason, _)) => reason.clone(),
                None => format!("{name} cannot be reached."),
            };
            json!({
                "node_id": node_id,
                "count": bound + unreachable,
                "bound": bound,
                "unreachable": unreachable,
                "more": stopped.is_some_and(|(_, _, more)| *more) || (unreachable > 0 && blocked_cut),
                "reason": reason,
            })
        })
        .collect()
}

/// Say which queued output preparations their node has no room for. Read from
/// the nodes at request time; nothing is stored, and a node that cannot say
/// leaves its rows as they are.
async fn explain_output_waits(state: &AppState, rows: &mut [Value], jobs: Vec<&BackgroundJob>) {
    let nodes = jobs
        .iter()
        .filter(|job| job.state == JobState::Queued)
        .filter_map(|job| {
            let payload = job.supported_payload().ok()?;
            let (node, _) = crate::background_jobs::output_reservation(&payload)?;
            Some(node.to_owned())
        })
        .collect::<BTreeSet<_>>();
    if nodes.is_empty() {
        return;
    }
    let rooms = super::system::output_rooms(state, &nodes).await;
    for (row, job) in rows.iter_mut().zip(jobs) {
        mark_output_wait(row, job, &rooms);
    }
}

/// `waiting_on: output_capacity:<node>` on a queued output preparation the
/// claim's own rule skips for room. It is a wait, not a block: it ends by
/// itself when the node's kept output shrinks. A row the list shows as blocked
/// keeps that reason; a job's detail does not work out blocking, so it names
/// the lack of room alone.
fn mark_output_wait(row: &mut Value, job: &BackgroundJob, rooms: &HashMap<String, i64>) {
    if job.state != JobState::Queued || row["blocked"] == true {
        return;
    }
    let Ok(payload) = job.supported_payload() else {
        return;
    };
    let Some((node, bytes)) = crate::background_jobs::output_reservation(&payload) else {
        return;
    };
    if rooms
        .get(node)
        .is_some_and(|room| !crate::background_jobs::output_preparation_fits(bytes, *room))
    {
        row["waiting_on"] = json!(format!("output_capacity:{node}"));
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

/// Where and how a retried fragment build runs.
#[derive(Debug, PartialEq, Eq)]
struct FragmentRetryPlan {
    engine: String,
    video_identity: String,
    target_node_id: String,
}

/// What admitted a fragment build, as its waiter rows record it
/// (`background_jobs_fragment_admission`): an analysis request, or the
/// automatic or repair pass for one target node.
#[derive(Debug, PartialEq, Eq)]
enum FragmentOrigin {
    Request(String),
    Target(String),
}

/// The origins a fragment build's waiters name, most telling first: analysis
/// requests (they carry the exact engine and identity) before automatic and
/// repair targets, each by the waiter's latest update, without repeats.
fn fragment_origins(
    waiters: &[plurx_core::store::background_jobs::JobWaiter],
) -> Vec<FragmentOrigin> {
    let mut ordered: Vec<_> = waiters.iter().collect();
    ordered.sort_by(|a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.request_id.cmp(&b.request_id))
    });
    let requests = ordered
        .iter()
        .filter(|waiter| waiter.scope == "analysis" && !waiter.request_id.is_empty())
        .map(|waiter| FragmentOrigin::Request(waiter.request_id.clone()));
    let targets = ordered.iter().filter_map(|waiter| {
        waiter
            .scope
            .strip_prefix("fragment-automatic:")
            .or_else(|| waiter.scope.strip_prefix("fragment-repair:"))
            .filter(|target| !target.is_empty())
            .map(|target| FragmentOrigin::Target(target.to_owned()))
    });
    let mut origins = Vec::new();
    for origin in requests.chain(targets) {
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    origins
}

/// A fragment build's origin with what the Store says about it: an
/// admitting request's engine, identity and target, or a recorded target.
#[derive(Debug)]
enum FragmentRetryCandidate {
    Request {
        engine: String,
        video_identity: String,
        target_node_id: String,
    },
    Target(String),
}

fn pipeline_changed() -> ApiError {
    ApiError::Conflict(
        "this pipeline changed; request a new analysis from the media detail page".into(),
    )
}

/// Decide a fragment retry from the job's own record and the live engines
/// by node, never from the node serving the page.
///
/// An admitting request is reused (engine, identity, target, as a request
/// retry does) only while its target is live on that same engine: a removed
/// or upgraded target would strand a forced row that the reconciler may not
/// move (`rebuild_target`). A recorded automatic or repair target is used on
/// its reported engine. Otherwise the live engines are searched in node
/// order for one that built this digest. `identity_for(engine)` names the
/// identity the job's digest was built for under `engine`. A pinned node
/// runs it on its own engine and keeps the identity; a node that cannot
/// emit that identity supersedes it there, as for any request.
fn plan_fragment_retry(
    candidates: Vec<FragmentRetryCandidate>,
    engines: &std::collections::BTreeMap<String, String>,
    identity_for: impl Fn(&str) -> Result<Option<String>, ApiError>,
    node_id: Option<&str>,
) -> Result<FragmentRetryPlan, ApiError> {
    let mut plan = None;
    for candidate in candidates {
        match candidate {
            FragmentRetryCandidate::Request {
                engine,
                video_identity,
                target_node_id,
            } if engines.get(&target_node_id) == Some(&engine) => {
                plan = Some(FragmentRetryPlan {
                    engine,
                    video_identity,
                    target_node_id,
                });
                break;
            }
            FragmentRetryCandidate::Request { .. } => {}
            FragmentRetryCandidate::Target(target) => {
                if let Some(engine) = engines.get(&target) {
                    plan = Some(FragmentRetryPlan {
                        engine: engine.clone(),
                        video_identity: String::new(),
                        target_node_id: target,
                    });
                    break;
                }
            }
        }
    }
    let mut plan = match plan {
        Some(mut plan) => {
            // A request written before identities were recorded, or an
            // automatic or repair build: name the identity of its digest.
            if plan.video_identity.is_empty() {
                plan.video_identity = identity_for(&plan.engine)?.ok_or_else(pipeline_changed)?;
            }
            plan
        }
        None => {
            let mut found = None;
            for (node, engine) in engines {
                if let Some(identity) = identity_for(engine)? {
                    found = Some(FragmentRetryPlan {
                        engine: engine.clone(),
                        video_identity: identity,
                        target_node_id: node.clone(),
                    });
                    break;
                }
            }
            found.ok_or_else(pipeline_changed)?
        }
    };
    if let Some(node_id) = node_id {
        plan.engine = engines.get(node_id).cloned().ok_or_else(|| {
            ApiError::Conflict(
                "that node has not reported its indexing engine; try again in a moment".into(),
            )
        })?;
        node_id.clone_into(&mut plan.target_node_id);
    }
    Ok(plan)
}

/// Every copy-video identity a node may build for `file`, over every Dolby
/// Vision capability, without repeats: which node serves the page must not
/// decide which identities count.
async fn fragment_identity_options_any_node(
    state: &AppState,
    file: &plurx_core::domain::MediaFile,
) -> Result<Vec<(plurx_core::transcode::CopyVideoOptions, String)>, ApiError> {
    Ok(crate::fragindex::video_identity_options_any_node(state.store.as_ref(), file).await?)
}

/// The identity among `options` whose pipeline under `engine` is `digest`.
/// The match is exact, so the wider set cannot pick a wrong identity; two
/// distinct matches are refused.
fn fragment_identity_for_digest(
    file: &plurx_core::domain::MediaFile,
    options: &[(plurx_core::transcode::CopyVideoOptions, String)],
    engine: &str,
    digest: &str,
) -> Result<Option<String>, ApiError> {
    let mut matching = options.iter().filter(|(video, _)| {
        crate::fragment_index_cluster::pipeline_digest(file, engine, *video) == digest
    });
    let found = matching.next().map(|(_, fingerprint)| fingerprint.clone());
    if matching.next().is_some() {
        return Err(ApiError::Conflict(
            "the original video identity is ambiguous; request a specific analysis".into(),
        ));
    }
    Ok(found)
}

/// Plan the retry of a failed fragment build from the job's own record
/// ([`plan_fragment_retry`]), so the same Retry does the same thing
/// whichever node serves the page.
async fn fragment_retry_plan(
    state: &AppState,
    job: &BackgroundJob,
    file: &plurx_core::domain::MediaFile,
    digest: &str,
    node_id: Option<&str>,
) -> Result<FragmentRetryPlan, ApiError> {
    let waiters = state
        .store
        .job_waiters(WaiterQuery {
            job_id: job.id.clone(),
            after: None,
            limit: 100,
        })
        .await?
        .waiters;
    let mut candidates = Vec::new();
    for origin in fragment_origins(&waiters) {
        match origin {
            FragmentOrigin::Request(request_id) => {
                let Some(request) = state.store.analysis_request(&request_id).await? else {
                    continue;
                };
                if request.component == "fragment_index"
                    && request.file_id == file.id
                    && request.source_size == file.size
                    && request.source_mtime == file.mtime
                    && !request.pipeline_version.is_empty()
                    && !request.target_node_id.is_empty()
                {
                    candidates.push(FragmentRetryCandidate::Request {
                        engine: request.pipeline_version,
                        video_identity: request.video_identity,
                        target_node_id: request.target_node_id,
                    });
                }
            }
            FragmentOrigin::Target(target) => {
                candidates.push(FragmentRetryCandidate::Target(target));
            }
        }
    }
    // Whether a target is live, and on which engine, is a cluster fact: an
    // admin action may wait on the peer inventory for it.
    let engines =
        crate::background_jobs::analysis_reconcile::engines_in(state.reconcile_context()).await?;
    let options = fragment_identity_options_any_node(state, file).await?;
    plan_fragment_retry(
        candidates,
        &engines,
        |engine| fragment_identity_for_digest(file, &options, engine, digest),
        node_id,
    )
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
    if settled_failure(job) {
        return Err(ApiError::Conflict(
            match job.last_error_code.as_deref() {
                Some("publication_superseded") => {
                    "A newer index of this file replaced the one this job was building, so there is nothing to run again."
                }
                Some("pipeline_superseded" | "source_superseded" | "source_deleted") => {
                    "The engine or the file this job was made for is no longer the current one, so there is nothing to run again."
                }
                _ => {
                    "This file cannot be processed as it is, and running the job again would end the same way. A changed file is analysed again automatically."
                }
            }
            .into(),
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
        let plan = fragment_retry_plan(state, job, &file, &pipeline_digest, node_id).await?;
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
                    pipeline_version: plan.engine,
                    video_identity: plan.video_identity,
                    requested_generation: request_id.clone(),
                    priority: "forced".into(),
                    trigger: "admin".into(),
                    force_rebuild: true,
                    target_node_id: plan.target_node_id,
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
        EnqueueOutcome::GroupDraining => Err(ApiError::group_draining(job_group(
            job.payload
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ))),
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
    // One switch, three states: pausing ends a drain of the same scope, in
    // the same write, so a concurrent drain cannot leave both off.
    if body.paused {
        let drain = job_drain_key(body.group.as_deref());
        state
            .store
            .put_settings(&[(key.as_str(), "true"), (drain.as_str(), "false")])
            .await?;
    } else {
        state.store.put_setting(&key, "false").await?;
    }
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
pub struct DrainBody {
    /// A job group, or `null` for all background work.
    group: Option<String>,
    draining: bool,
}

/// `POST /api/v1/cluster/jobs/drain`: a replicated drain of one group or of
/// all background work. While draining, the admission of new work of that
/// group declines it (`group_draining`; automatic producers skip), and queued
/// and running work continues. A viewer's request is still accepted, as a
/// pause still lets it run. Draining ends a pause of the same scope: the
/// switch has three states.
pub async fn drain(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Json(body): Json<DrainBody>,
) -> Result<Json<Value>, ApiError> {
    if let Some(group) = &body.group {
        valid_group(group)?;
    }
    let scope = body.group.as_deref();
    let key = job_drain_key(scope);
    if body.draining {
        // Draining ends a pause of the same scope in the same write.
        let pause = job_pause_key(scope);
        state
            .store
            .put_settings(&[(key.as_str(), "true"), (pause.as_str(), "false")])
            .await?;
        // Ending a pause lets the queued work be claimed now.
        if matches!(scope, None | Some("analysis")) {
            super::analysis::kick_analysis_queue(&state);
        }
    } else {
        state.store.put_setting(&key, "false").await?;
    }
    tracing::info!(
        user_id = admin.id,
        group = scope.unwrap_or("all"),
        draining = body.draining,
        "background work drain changed"
    );
    Ok(Json(
        json!({"group": body.group, "draining": body.draining}),
    ))
}

/// 409 `group_draining` while `group`, or all work, is draining: the routes
/// that create new work without a job admission (analysis request retries)
/// ask this, as do cause retries before they start.
pub(crate) async fn refuse_while_draining(state: &AppState, group: &str) -> Result<(), ApiError> {
    let keys = [job_drain_key(None), job_drain_key(Some(group))];
    let settings = state
        .store
        .get_settings(&[keys[0].as_str(), keys[1].as_str()])
        .await?;
    if keys
        .iter()
        .any(|key| settings.get(key).is_some_and(|value| value == "true"))
    {
        return Err(ApiError::group_draining(group));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryCauseBody {
    group: String,
    code: String,
    #[serde(default)]
    node_id: Option<String>,
    /// The `cursor` of the previous reply, to go on where it stopped.
    #[serde(default)]
    cursor: Option<String>,
}

/// At most this many failures are acted on by one request; past it the
/// reply carries `more` and a `cursor` to go on from.
const RETRY_CAUSE_LIMIT: usize = 500;

/// Where a cause retry goes on: the failed-job phase after a keyset row
/// (newest first), or the request-only analysis phase (oldest first).
///
/// On the wire it is opaque: `j`, `j:<updated_at_ms>:<job id>`, `r`, or
/// `r:<updated_at_ms>:<request id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CauseCursor {
    Jobs(Option<plurx_core::store::background_jobs::JobListCursor>),
    Requests(Option<RequestFailure>),
}

impl CauseCursor {
    fn parse(cursor: Option<&str>) -> Result<Self, ApiError> {
        let invalid = || ApiError::BadRequest("invalid retry cursor".into());
        let Some(cursor) = cursor else {
            return Ok(Self::Jobs(None));
        };
        match cursor {
            "j" => return Ok(Self::Jobs(None)),
            "r" => return Ok(Self::Requests(None)),
            _ => {}
        }
        let mut parts = cursor.splitn(3, ':');
        let (Some(phase), Some(at), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(invalid());
        };
        let updated_at_ms = at.parse::<i64>().map_err(|_| invalid())?;
        if id.is_empty() || id.len() > 128 || updated_at_ms < 0 {
            return Err(invalid());
        }
        match phase {
            "j" => Ok(Self::Jobs(Some(
                plurx_core::store::background_jobs::JobListCursor {
                    updated_at_ms,
                    id: id.to_owned(),
                },
            ))),
            "r" => Ok(Self::Requests(Some(RequestFailure {
                request_id: id.to_owned(),
                updated_at_ms,
            }))),
            _ => Err(invalid()),
        }
    }

    fn encode(&self) -> String {
        match self {
            Self::Jobs(None) => "j".to_owned(),
            Self::Jobs(Some(after)) => format!("j:{}:{}", after.updated_at_ms, after.id),
            Self::Requests(None) => "r".to_owned(),
            Self::Requests(Some(after)) => {
                format!("r:{}:{}", after.updated_at_ms, after.request_id)
            }
        }
    }
}

/// `POST /api/v1/cluster/jobs/retry-cause`: retry every retained failure of
/// the overview's cause (group and last error code) that the overview counts
/// in `retry_count`: failed jobs whose kind takes a retry and that have no
/// live later run, by the kind's own retry path (`retry_job`), optionally
/// pinned to one node; and, for analysis, failed analysis requests that never
/// had a job, each reopened as `retry_analysis_request_admin` does, within
/// the headroom the bulk reopen keeps for other producers (with `node_id`,
/// only those for that target node: a reopen keeps its request's node).
/// Each retry is a live later run of its failure, so a second call right
/// after acts on none. At most [`RETRY_CAUSE_LIMIT`] failures per call;
/// `cursor` goes on past the ones a call already acted on, so failures that
/// could not be retried never hold back the ones behind them.
pub async fn retry_cause(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Json(body): Json<RetryCauseBody>,
) -> Result<Json<Value>, ApiError> {
    retry_cause_up_to(&state, admin.id, &body, RETRY_CAUSE_LIMIT)
        .await
        .map(Json)
}

/// What a cause retry says it did. A released copy index coordinator is not
/// running again: it is rebuilt when its title is next played as a copy. A
/// superseded request is not running again either: no node runs the
/// indexing engine it names any more.
fn retry_cause_note(retried: usize, released: usize, superseded: usize, skipped: usize) -> String {
    let mut said = Vec::new();
    if retried > 0 {
        said.push(format!("Retried {retried} failed job{}", plural(retried)));
    }
    if released > 0 {
        said.push(format!(
            "{} {released} failed copy index request{}, rebuilt when the title is next played as a copy",
            if retried > 0 { "released" } else { "Released" },
            plural(released)
        ));
    }
    if superseded > 0 {
        said.push(format!(
            "{} {superseded} request{} for a retired indexing engine as superseded",
            if said.is_empty() {
                "Settled"
            } else {
                "settled"
            },
            plural(superseded)
        ));
    }
    match (said.is_empty(), skipped) {
        (true, 0) => "No failed jobs match this cause any more.".to_owned(),
        (true, skipped) => format!(
            "None of the {skipped} failed job{} could be retried: their source changed, or they must run on their own node.",
            plural(skipped)
        ),
        (false, 0) => format!("{}.", said.join("; ")),
        (false, skipped) => format!("{}; {skipped} could not be retried.", said.join("; ")),
    }
}

/// [`retry_cause`] acting on at most `limit` failures.
pub(crate) async fn retry_cause_up_to(
    state: &AppState,
    user_id: i64,
    body: &RetryCauseBody,
    limit: usize,
) -> Result<Value, ApiError> {
    valid_group(&body.group)?;
    valid_error_code(&body.code)?;
    if let Some(node_id) = &body.node_id {
        eligible_node(state, node_id, None).await?;
    }
    let mut cursor = CauseCursor::parse(body.cursor.as_deref())?;
    refuse_while_draining(state, &body.group).await?;
    let now_ms = crate::state::clock_ms();
    let (mut retried, mut existing, mut skipped) = (0_usize, 0_usize, 0_usize);
    // Copy index coordinators released rather than queued again; only the
    // request failures of the analysis group hold any.
    let mut released = 0_usize;
    // Build requests whose engine is retired: settled, nothing queued.
    let mut superseded = 0_usize;
    let acted = |retried: usize, existing: usize, skipped: usize| retried + existing + skipped;
    // Where the next call goes on, set only when a next row exists.
    let mut next: Option<CauseCursor> = None;
    if let CauseCursor::Jobs(mut after) = cursor.clone() {
        // Keyset over (updated_at_ms, id): a retry can touch the rows behind
        // it, and an offset would then skip or repeat jobs.
        'jobs: loop {
            let page = state
                .store
                .list_job_rows(JobListQuery {
                    state: Some(JobListState::Failed),
                    group: Some(body.group.clone()),
                    error_code: Some(body.code.clone()),
                    // What the overview's `retry_count` counts, and no more.
                    retryable_only: true,
                    without_live_retry: true,
                    without_superseded: true,
                    after: after.clone(),
                    limit: 100,
                    now_ms,
                    ..Default::default()
                })
                .await?;
            for row in &page.rows {
                if acted(retried, existing, skipped) >= limit {
                    next = Some(CauseCursor::Jobs(after));
                    break 'jobs;
                }
                let request_id = uuid::Uuid::new_v4().to_string();
                match retry_job(
                    state,
                    user_id,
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
                after = Some(plurx_core::store::background_jobs::JobListCursor {
                    updated_at_ms: row.job.updated_at_ms,
                    id: row.job.id.clone(),
                });
            }
            if page.next_offset.is_none() || page.rows.is_empty() {
                break;
            }
        }
        cursor = CauseCursor::Requests(None);
    }
    if let (None, CauseCursor::Requests(after)) = (&next, cursor) {
        if body.group == "analysis" {
            let (requests, request_next) = retry_request_failures(
                state,
                &body.code,
                body.node_id.as_deref(),
                after,
                limit.saturating_sub(acted(retried, existing, skipped)),
                now_ms,
            )
            .await?;
            retried += requests.retried;
            released += requests.released;
            superseded += requests.superseded;
            skipped += requests.skipped;
            next = request_next.map(CauseCursor::Requests);
        }
    }
    let note = retry_cause_note(retried + existing, released, superseded, skipped);
    let more = next.is_some();
    tracing::info!(
        user_id,
        group = body.group,
        code = body.code,
        retried,
        released,
        superseded,
        existing,
        skipped,
        more,
        "failure cause retried"
    );
    Ok(json!({
        "retried": retried,
        "released": released,
        "superseded": superseded,
        "existing": existing,
        "skipped": skipped,
        "more": more,
        "cursor": next.map(|next| next.encode()),
        "note": note,
    }))
}

/// Reopen up to `limit` failed analysis requests of `code` that never had a
/// job (with `node_id`, only those for that target node), oldest first after
/// `after`, as the bulk reopen does: each gets a forced successor derived for
/// its target under the engine that node reports now, and the
/// calls stop short of the active-request headroom the reopen leaves to
/// discovery, playback and single retries. A copy coordinator is released
/// instead, which queues nothing and so is not held to that headroom.
/// Answers what it did and, when a next failure exists that this call did
/// not reach, the keyset to go on from (`None` inside means from the start).
async fn retry_request_failures(
    state: &AppState,
    code: &str,
    node_id: Option<&str>,
    mut after: Option<RequestFailure>,
    limit: usize,
    now_ms: i64,
) -> Result<(RequestRetries, Option<Option<RequestFailure>>), ApiError> {
    let live = super::analysis::retry_inventory(state).await;
    let summary = state.store.analysis_status_summary(live.as_deref()).await?;
    let headroom = usize::try_from(
        (plurx_core::store::MAX_ACTIVE_ANALYSIS_REQUESTS
            - super::analysis::ANALYSIS_REOPEN_HEADROOM
            - summary.working)
            .max(0),
    )
    .unwrap_or(0);
    let mut done = RequestRetries::default();
    let mut next = None;
    'pages: loop {
        let page = state
            .store
            .analysis_request_failures(code, node_id, after.clone(), 100, live.as_deref())
            .await?;
        for failure in &page {
            if done.acted() >= limit {
                next = Some(after);
                break 'pages;
            }
            // Only what this call queues has to fit under the ceiling: a
            // copy coordinator is released, which queues nothing.
            if done.retried >= headroom
                && !state
                    .store
                    .analysis_request(&failure.request_id)
                    .await?
                    .is_some_and(|request| super::analysis::is_copy_coordinator(&request))
            {
                next = Some(after);
                break 'pages;
            }
            let successor_id = uuid::Uuid::new_v4().to_string();
            match state
                .store
                .retry_analysis_request_admin(
                    &failure.request_id,
                    &successor_id,
                    now_ms,
                    live.as_deref(),
                )
                .await?
            {
                Some(retried)
                    if super::analysis::settled_as_superseded(&retried, &failure.request_id) =>
                {
                    done.superseded += 1
                }
                Some(retried) if retried.request_id == failure.request_id => done.released += 1,
                Some(_) => done.retried += 1,
                // Released already, by this call's retry of another
                // coordinator of its source.
                None if super::analysis::released_with_a_sibling(
                    state,
                    &failure.request_id,
                    now_ms,
                )
                .await? =>
                {
                    done.released += 1
                }
                // It stopped being runnable, or a successor appeared, since
                // the read.
                None => done.skipped += 1,
            }
            after = Some(failure.clone());
        }
        if page.len() < 100 {
            break;
        }
    }
    if done.retried > 0 {
        super::analysis::kick_analysis_queue(state);
    }
    Ok((done, next))
}

/// What [`retry_request_failures`] did: requests queued again, copy
/// coordinators released (nothing is queued for them), build requests
/// settled as superseded because their engine is retired (nothing is queued
/// for them either), and requests it could do none of these for.
#[derive(Default)]
struct RequestRetries {
    retried: usize,
    released: usize,
    superseded: usize,
    skipped: usize,
}

impl RequestRetries {
    fn acted(&self) -> usize {
        self.retried + self.released + self.superseded + self.skipped
    }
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
mod retry_cause_note_tests {
    use super::retry_cause_note;

    /// A request settled as superseded is not said to have been retried.
    #[test]
    fn the_note_says_what_was_settled_instead_of_retried() {
        assert_eq!(
            retry_cause_note(0, 0, 2, 0),
            "Settled 2 requests for a retired indexing engine as superseded."
        );
        assert_eq!(
            retry_cause_note(3, 0, 1, 1),
            "Retried 3 failed jobs; settled 1 request for a retired indexing engine as superseded; 1 could not be retried."
        );
        assert_eq!(retry_cause_note(1, 0, 0, 0), "Retried 1 failed job.");
    }
}

#[cfg(test)]
mod fragment_origin_tests {
    use super::{
        fragment_origins, plan_fragment_retry, ApiError, FragmentOrigin, FragmentRetryCandidate,
        FragmentRetryPlan,
    };
    use plurx_core::store::background_jobs::JobWaiter;
    use std::collections::BTreeMap;

    fn engines(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(node, engine)| ((*node).to_owned(), (*engine).to_owned()))
            .collect()
    }

    fn request(engine: &str, identity: &str, target: &str) -> FragmentRetryCandidate {
        FragmentRetryCandidate::Request {
            engine: engine.into(),
            video_identity: identity.into(),
            target_node_id: target.into(),
        }
    }

    fn plan(engine: &str, identity: &str, target: &str) -> FragmentRetryPlan {
        FragmentRetryPlan {
            engine: engine.into(),
            video_identity: identity.into(),
            target_node_id: target.into(),
        }
    }

    /// The digest was built under engine `built` with identity `id-built`.
    fn built_under(built: &'static str) -> impl Fn(&str) -> Result<Option<String>, ApiError> {
        move |engine| Ok((engine == built).then(|| "id-built".to_owned()))
    }

    /// The admitting request is reused as is while its target is live on its
    /// engine, whatever engine the serving node runs.
    #[test]
    fn a_live_request_target_is_reused() {
        let live = engines(&[("node-a", "engine-a"), ("node-b", "engine-b")]);
        let got = plan_fragment_retry(
            vec![request("engine-b", "id-request", "node-b")],
            &live,
            built_under("engine-b"),
            None,
        )
        .expect("plan");
        assert_eq!(got, plan("engine-b", "id-request", "node-b"));
    }

    /// A removed target, or one now on another engine, would strand a forced
    /// row: the retry goes to a live node whose engine built this digest.
    #[test]
    fn a_gone_or_upgraded_request_target_falls_through_to_a_live_engine() {
        let live = engines(&[("node-a", "engine-a"), ("node-c", "engine-b")]);
        for gone in [
            request("engine-b", "id-request", "node-removed"),
            request("engine-b", "id-request", "node-a"),
        ] {
            let got = plan_fragment_retry(vec![gone], &live, built_under("engine-b"), None)
                .expect("plan");
            assert_eq!(got, plan("engine-b", "id-built", "node-c"));
        }
    }

    /// A recorded automatic target runs on the engine it reports, with the
    /// identity its digest names; a stale request ahead of it is skipped.
    #[test]
    fn a_recorded_target_uses_its_reported_engine() {
        let live = engines(&[("node-a", "engine-a"), ("node-b", "engine-b")]);
        let got = plan_fragment_retry(
            vec![
                request("engine-old", "id-request", "node-b"),
                FragmentRetryCandidate::Target("node-b".into()),
            ],
            &live,
            built_under("engine-b"),
            None,
        )
        .expect("plan");
        assert_eq!(got, plan("engine-b", "id-built", "node-b"));
    }

    /// No live engine built the digest: refused, the same from every node.
    #[test]
    fn a_retired_pipeline_is_refused() {
        let live = engines(&[("node-a", "engine-a")]);
        let refused = plan_fragment_retry(
            vec![request("engine-old", "id", "node-a")],
            &live,
            built_under("engine-old"),
            None,
        );
        assert!(matches!(refused, Err(ApiError::Conflict(_))), "{refused:?}");
    }

    /// A pin runs it on that node's own engine with the same identity, and is
    /// refused for a node that has not reported one.
    #[test]
    fn a_pin_uses_the_pinned_nodes_engine() {
        let live = engines(&[("node-a", "engine-a"), ("node-b", "engine-b")]);
        let candidates = || vec![request("engine-b", "id-request", "node-b")];
        let got = plan_fragment_retry(candidates(), &live, built_under("engine-b"), Some("node-a"))
            .expect("plan");
        assert_eq!(got, plan("engine-a", "id-request", "node-a"));
        let refused = plan_fragment_retry(
            candidates(),
            &live,
            built_under("engine-b"),
            Some("node-silent"),
        );
        assert!(matches!(refused, Err(ApiError::Conflict(_))), "{refused:?}");
    }

    fn waiter(scope: &str, request_id: &str, updated_at_ms: i64) -> JobWaiter {
        JobWaiter {
            scope: scope.into(),
            request_id: request_id.into(),
            job_id: "job".into(),
            consumer_kind: "analysis".into(),
            consumer_ref: "ref".into(),
            state: "failed".into(),
            priority: 1,
            target_node_id: None,
            deadline_ms: None,
            result_ref: None,
            updated_at_ms,
            failed_attempts: 0,
            attempt_limit: 3,
            not_before_ms: 0,
            retry_deadline_ms: 0,
            last_error_code: None,
        }
    }

    /// Analysis requests come first (they name engine and identity), newest
    /// first, then automatic and repair targets; other scopes and repeats are
    /// left out.
    #[test]
    fn requests_outrank_targets_and_repeats_are_dropped() {
        let origins = fragment_origins(&[
            waiter("fragment-automatic:node-a", "key", 50),
            waiter("analysis", "older", 10),
            waiter("internal:test", "x", 99),
            waiter("analysis", "newer", 20),
            waiter("fragment-repair:node-b", "key:1", 60),
            waiter("fragment-automatic:node-a", "key2", 40),
            waiter("fragment-repair:", "key:2", 70),
        ]);
        assert_eq!(
            origins,
            vec![
                FragmentOrigin::Request("newer".into()),
                FragmentOrigin::Request("older".into()),
                FragmentOrigin::Target("node-b".into()),
                FragmentOrigin::Target("node-a".into()),
            ]
        );
    }
}

#[cfg(test)]
mod placement_tests {
    use super::{mark_stranded_pins, node_takes_work, waiting_on_nodes};
    use plurx_core::cluster::membership_types::ClusterNodeRecord;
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
        // AI subtitle work is voter work (owner, 2026-12-19); plain
        // embedded-track extraction is not AI work and stays learner work.
        assert!(
            node_takes_work(&learner, Some(JobKind::SubtitleTranslationPrepare))
                .is_err_and(|reason| reason.contains("not this kind"))
        );
        assert!(node_takes_work(&voter, Some(JobKind::SubtitleTranslationPrepare)).is_ok());
        assert!(node_takes_work(&learner, Some(JobKind::SubtitleExtract)).is_ok());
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

    /// A job whose payload names its node cannot run elsewhere. While that
    /// node takes no work it waits for it, with the reason, and is counted
    /// once per server; when the node only does not run that kind of job the
    /// row says that and is not counted as waiting. A job waiting for an
    /// unreachable artwork holder is counted under the holder.
    #[test]
    fn jobs_that_wait_for_a_server_are_counted_by_it() {
        let nodes = vec![
            node("draining", "voter", true, true, true),
            node("voter", "voter", true, true, false),
            node("learner", "learner", false, true, false),
        ];
        let bound = |kind: &str, target: &str| {
            json!({"state": "queued", "kind": kind, "blocked": false, "node_bound": true,
                "target_node_id": target})
        };
        let mut rows = vec![
            bound("artifact_hydrate", "draining"),
            bound("artifact_verify", "draining"),
            json!({"state": "queued", "kind": "library_scan", "blocked": false, "node_bound": false,
                "target_node_id": "draining"}),
            bound("library_scan", "learner"),
        ];
        mark_stranded_pins(&mut rows, Some(&nodes));
        for row in &rows[..2] {
            assert_eq!(row["blocked"], true);
            assert_eq!(row["refused_by"], "draining");
            assert_eq!(row["waits_for_node"], "draining");
            assert_eq!(row["suggested_node"], serde_json::Value::Null, "{row}");
            let reason = row["reason"].as_str().expect("reason");
            assert!(
                reason.contains("so it waits for it") && reason.contains("is in maintenance"),
                "{reason}"
            );
            assert!(!reason.contains("another node"), "{reason}");
        }
        assert!(rows[2]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("Run it on another node.")));
        assert_eq!(rows[2]["suggested_node"], "voter");
        assert!(rows[2]["waits_for_node"].is_null());
        // A serving learner never runs a library scan: nothing to wait for.
        let reason = rows[3]["reason"].as_str().expect("reason");
        assert!(
            reason.contains("does not run this kind of job") && !reason.contains("waits"),
            "{reason}"
        );
        assert!(rows[3]["waits_for_node"].is_null());
        assert_eq!(rows[3]["suggested_node"], serde_json::Value::Null);

        // The store's own blocked rows: one waiting for an unreachable holder,
        // and a node-bound one blocked for another reason, which is neither
        // counted nor hidden.
        rows.push(
            json!({"state": "queued", "kind": "artifact_hydrate", "blocked": true,
            "node_bound": false, "refused_by": "voter", "waits_for_node": "voter"}),
        );
        rows.push(
            json!({"state": "queued", "kind": "artifact_verify", "blocked": true,
            "node_bound": true, "refused_by": "draining"}),
        );
        let not_serving = vec![
            (
                "draining".to_owned(),
                "draining is in maintenance and is not taking new work.".to_owned(),
                true,
            ),
            (
                "idle".to_owned(),
                "idle is a learner that is not serving.".to_owned(),
                false,
            ),
        ];
        assert_eq!(
            waiting_on_nodes(&rows, &not_serving, &nodes, false),
            vec![
                json!({"node_id": "draining", "count": 2, "bound": 2, "unreachable": 0, "more": true,
                    "reason": "draining is in maintenance and is not taking new work."}),
                json!({"node_id": "voter", "count": 1, "bound": 0, "unreachable": 1, "more": false,
                    "reason": "voter cannot be reached."}),
            ],
            "one entry per server, counting exactly the rows marked as waiting for it"
        );
    }
}
