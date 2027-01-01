//! Same-request placement retry. Store fences coordinate ownership; they never
//! certify native extinction. Unknown outcomes hold the original attempt.
use super::*;
use plurx_core::store::adaptive_resource_attempts::{
    AttemptClaim, AttemptFence, AttemptMutation, AttemptPhase, AttemptRefusal, MutationContext,
    RequestBinding, RequestDisposition, RequestStatus,
};

pub(in crate::http::hls) enum AdaptiveOriginFailure {
    NextWorker(ApiError),
    /// This worker refused a deferred FEL attempt and its row is Closed, so
    /// another worker may be asked.
    SettledDeferredFelRefusal(ApiError),
    Hold(ApiError),
}
impl From<ApiError> for AdaptiveOriginFailure {
    fn from(error: ApiError) -> Self {
        Self::Hold(error)
    }
}
/// Explicit advertised-protocol/authentication refusals are not capacity.
/// Their original row is still fenced, but placement must hold afterwards.
pub(super) enum AdaptivePrepareFailure {
    Retry(ApiError),
    Hold(ApiError),
}
impl From<ApiError> for AdaptivePrepareFailure {
    fn from(error: ApiError) -> Self {
        Self::Retry(error)
    }
}
#[cfg(target_os = "linux")]
pub(super) fn local_prepare_refusal(
    error: crate::transcode::adaptive_attempts::AdaptivePrepareError,
) -> AdaptivePrepareFailure {
    if let Some(reason) = error.processed_refusal {
        return match reason {
            crate::media_sessions::AdaptiveProcessedRefusal::AdmissionLimit => {
                AdaptivePrepareFailure::Retry(reason.into_api_error())
            }
            _ => AdaptivePrepareFailure::Hold(reason.into_api_error()),
        };
    }
    AdaptivePrepareFailure::Retry(match error.trial_refusal {
        Some(reason) => crate::media_sessions::AdaptiveTrialRefusalV1::new(reason).into_api_error(),
        None => ApiError::ServiceUnavailable(error.message.into_string()),
    })
}
pub(super) fn prepare_http_refusal(status: reqwest::StatusCode) -> AdaptivePrepareFailure {
    let error = held("adaptive peer refused Prepare");
    match status.as_u16() {
        400 | 401 | 403 | 404 | 405 | 413 | 415 | 422 | 428 => AdaptivePrepareFailure::Hold(error),
        _ => AdaptivePrepareFailure::Retry(error),
    }
}

#[cfg(target_os = "linux")]
tokio::task_local! {
    /// Whether this Prepare's remote outcome was already counted.
    static REMOTE_OUTCOME_RECORDED: std::cell::Cell<bool>;
}

/// Run one original Prepare and say whether a remote placement outcome was
/// counted inside it, so the caller counts any other failure exactly once.
#[cfg(target_os = "linux")]
pub(in crate::http::hls) async fn tracking_remote_outcome<F: std::future::Future>(
    prepare: F,
) -> (F::Output, bool) {
    REMOTE_OUTCOME_RECORDED
        .scope(std::cell::Cell::new(false), async move {
            let output = prepare.await;
            (output, REMOTE_OUTCOME_RECORDED.with(std::cell::Cell::get))
        })
        .await
}

#[cfg(target_os = "linux")]
fn record_remote(outcome: crate::media_pool::RemotePlacementOutcome, worker: &str, detail: &str) {
    let _ = REMOTE_OUTCOME_RECORDED.try_with(|recorded| recorded.set(true));
    crate::media_pool::record_remote_placement(outcome, worker, detail);
}

/// The worker's typed refusal code, when its body carries one.
#[cfg(target_os = "linux")]
fn refusal_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("code")?
        .as_str()
        .map(str::to_owned)
}

/// The typed trial refusal's reason (`unknown_memory`, `cooldown`, ...), so
/// an operator sees which policy refused, not only that one did.
#[cfg(target_os = "linux")]
fn refusal_reason(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("reason")?
        .as_str()
        .map(str::to_owned)
}

/// Count a peer's refusal of an adaptive Prepare/Grant as the
/// `remote_placement` outcome it is: a typed resource-policy or processed
/// capacity refusal is the worker's admission; anything else is "Worker
/// failed". Cluster-clock refusals are counted where they are classified.
#[cfg(target_os = "linux")]
fn record_worker_refusal(worker: &str, stage: &str, status: reqwest::StatusCode, body: &[u8]) {
    use crate::media_pool::RemotePlacementOutcome;
    let code = refusal_code(body);
    let admission = matches!(
        code.as_deref(),
        Some(
            crate::media_sessions::ADAPTIVE_TRIAL_REFUSED
                | crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED
        )
    );
    let outcome = if admission {
        RemotePlacementOutcome::AdmissionRefused
    } else {
        RemotePlacementOutcome::Failed
    };
    let detail = match code.as_deref() {
        Some(crate::media_sessions::ADAPTIVE_TRIAL_REFUSED) => match refusal_reason(body) {
            Some(reason) => format!("worker resource admission refused {stage}: {reason}"),
            None => format!("worker resource admission refused {stage}"),
        },
        Some(crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED) => {
            format!("worker processed capacity refused {stage}")
        }
        _ => format!("worker answered {stage} with HTTP {}", status.as_u16()),
    };
    record_remote(outcome, worker, &detail);
}

/// A peer answered Register with a refusal: counted, then classified by
/// [`prepare_http_refusal`].
#[cfg(target_os = "linux")]
pub(super) fn register_http_refusal(
    worker: &str,
    status: reqwest::StatusCode,
    body: &[u8],
) -> AdaptivePrepareFailure {
    record_worker_refusal(worker, "Register", status, body);
    prepare_http_refusal(status)
}

/// A remote attempt that failed outside the worker's typed answers (its
/// receipt was invalid, the original deadline passed, or its durable
/// maintenance or restart fence refused the Claim): "Worker failed".
#[cfg(target_os = "linux")]
pub(super) fn record_worker_failure(worker: &str, detail: &str) {
    record_remote(
        crate::media_pool::RemotePlacementOutcome::Failed,
        worker,
        detail,
    );
}

/// The coordinator could not mint the original grant after Register. Only a
/// cluster-clock refusal is retryable: the registration is still ungranted,
/// so [`fence_original`] reaches the worker's own cleanup of its P/M before
/// the next candidate. A spent or absent original allowance holds.
#[cfg(target_os = "linux")]
pub(super) fn original_grant_refusal(
    worker: &str,
    refusal: crate::media_pool::RemoteGrantRefusal,
) -> AdaptivePrepareFailure {
    let error = ApiError::ServiceUnavailable(refusal.to_string());
    match refusal {
        crate::media_pool::RemoteGrantRefusal::ClusterClock(_) => {
            record_remote(
                crate::media_pool::RemotePlacementOutcome::GrantRefused,
                worker,
                "cluster clock could not grant the original attempt",
            );
            AdaptivePrepareFailure::Retry(error)
        }
        _ => {
            record_worker_failure(worker, "original grant allowance was spent before Grant");
            AdaptivePrepareFailure::Hold(error)
        }
    }
}

/// The worker answered the original Grant with a refusal. Its typed
/// cluster-clock 503 is retryable and named as such; every other status
/// keeps [`prepare_http_refusal`]'s classification.
#[cfg(target_os = "linux")]
pub(super) fn grant_http_refusal(
    worker: &str,
    status: reqwest::StatusCode,
    body: &[u8],
) -> AdaptivePrepareFailure {
    let clock = status == reqwest::StatusCode::SERVICE_UNAVAILABLE
        && refusal_code(body).as_deref()
            == Some(crate::media_sessions::ADAPTIVE_GRANT_CLOCK_REFUSED);
    if !clock {
        record_worker_refusal(worker, "Grant", status, body);
    }
    if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let processed = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|value| {
                crate::media_sessions::AdaptiveProcessedRefusal::from_code(value["code"].as_str()?)
            });
        if let Some(reason) = processed {
            return match reason {
                crate::media_sessions::AdaptiveProcessedRefusal::AdmissionLimit => {
                    AdaptivePrepareFailure::Retry(reason.into_api_error())
                }
                _ => AdaptivePrepareFailure::Hold(reason.into_api_error()),
            };
        }
        if let Some(refusal) = crate::media_sessions::AdaptiveTrialRefusalV1::decode(body) {
            return AdaptivePrepareFailure::Retry(refusal.into_api_error());
        }
        if crate::media_sessions::AdaptiveTrialRefusalV1::invalid_response_requires_hold(body) {
            return AdaptivePrepareFailure::Hold(held(
                "adaptive policy refusal protocol is uncertain",
            ));
        }
    }
    if !clock {
        return prepare_http_refusal(status);
    }
    record_remote(
        crate::media_pool::RemotePlacementOutcome::GrantRefused,
        worker,
        "worker could not prove the original grant on its cluster clock",
    );
    AdaptivePrepareFailure::Retry(ApiError::ServiceUnavailable(format!(
        "cluster_clock: media worker {worker} could not prove the original grant on its cluster clock"
    )))
}

/// A remote candidate this create could never grant, asked before Claim.
/// The query is the same strict policy the grant mint applies and has no
/// side effect beyond the clock's refusal counter.
#[cfg(target_os = "linux")]
pub(super) fn remote_candidate_refusal(
    local_node_id: &str,
    candidate: &str,
    deadline: tokio::time::Instant,
) -> Option<ApiError> {
    if candidate == local_node_id {
        return None;
    }
    let refusal = crate::media_pool::create_remote_grant(deadline).err()?;
    if matches!(
        refusal,
        crate::media_pool::RemoteGrantRefusal::ClusterClock(_)
    ) {
        crate::media_pool::record_remote_placement(
            crate::media_pool::RemotePlacementOutcome::ClockSkipped,
            candidate,
            "cluster clock could not grant this peer; passed over before Claim",
        );
    }
    Some(ApiError::ServiceUnavailable(format!(
        "media worker {candidate} was not offered this create: {refusal}"
    )))
}

pub(in crate::http::hls) struct AdaptiveOriginContext {
    pub binding: RequestBinding,
    // Cardinality is bounded by the durable three-attempt contract. This is
    // original control payload, not an assertion about Tokio/native peak size.
    attempts: Vec<OriginalAttempt>,
}
struct OriginalAttempt {
    claim: AttemptClaim,
    fence: Option<AttemptFence>,
}
impl AdaptiveOriginContext {
    pub fn new(binding: RequestBinding) -> Self {
        Self {
            binding,
            attempts: Vec::with_capacity(3),
        }
    }
}
fn held(message: &str) -> ApiError {
    ApiError::ServiceUnavailable(message.to_owned())
}
/// The Store was asked in time and never said whether it did this. A deadline
/// something else used up is `held`: the Store is not at fault for that.
fn store_silent(message: &str) -> ApiError {
    super::start_refused(StartCause::StoreUnavailable, message)
}

async fn current_status(
    state: &AppState,
    binding: &RequestBinding,
    deadline: tokio::time::Instant,
) -> Result<Option<RequestStatus>, ApiError> {
    if tokio::time::Instant::now() >= deadline {
        return Err(held("adaptive status asked after the original deadline"));
    }
    let status = tokio::time::timeout_at(
        deadline,
        state
            .store
            .adaptive_request_status(&binding.key, &binding.principal),
    )
    .await
    .map_err(|_| store_silent("adaptive status exceeded the original deadline"))?
    .map_err(|error| session_store_error("reading original adaptive request", error))?;
    if let Some(status) = &status {
        status
            .validate()
            .map_err(|_| held("adaptive request status is invalid"))?;
        if &status.binding != binding {
            return Err(held("adaptive immutable request binding changed"));
        }
    }
    Ok(status)
}

/// None skips an already-used worker without consuming an ordinal. A bound
/// request or unconfirmed predecessor holds, even when another worker is free.
fn next_claim_slot(
    status: Option<&RequestStatus>,
    worker: &str,
) -> Result<Option<(i64, u8)>, ApiError> {
    let Some(status) = status else {
        return Ok(Some((0, 1)));
    };
    if status.disposition != RequestDisposition::Open || status.winner_attempt_id.is_some() {
        return Err(held("adaptive request already selected a winner or ended"));
    }
    if status
        .attempts
        .iter()
        .any(|row| row.key.worker_node_id == worker)
    {
        return Ok(None);
    }
    if status.attempts.len() >= 3
        || status
            .attempts
            .iter()
            .filter(|row| row.phase != AttemptPhase::Closed)
            .count()
            >= 2
    {
        return Err(held("adaptive request reached its durable attempt bound"));
    }
    if status
        .attempts
        .iter()
        .max_by_key(|row| row.key.ordinal)
        .is_some_and(|row| {
            !matches!(
                row.phase,
                AttemptPhase::Cleanup | AttemptPhase::Losing | AttemptPhase::Closed
            )
        })
    {
        return Err(held("adaptive predecessor has no confirmed durable fence"));
    }
    Ok(Some((status.sequence, status.next_ordinal)))
}
fn correct_claim(claim: &mut AttemptClaim, sequence: i64, ordinal: u8) {
    claim.context = MutationContext {
        operation_id: uuid::Uuid::new_v4(),
        expected_request_sequence: sequence,
        expected_attempt_sequence: 0,
        now_ms: unix_ms(),
    };
    claim.key.ordinal = ordinal;
    claim.key.owner_epoch = i64::from(ordinal);
}

pub(super) async fn claim_original(
    state: &AppState,
    context: &mut AdaptiveOriginContext,
    mut claim: AttemptClaim,
    deadline: tokio::time::Instant,
) -> Result<AttemptClaim, AdaptiveOriginFailure> {
    let status = current_status(state, &context.binding, deadline).await?;
    let Some((sequence, ordinal)) = next_claim_slot(status.as_ref(), &claim.key.worker_node_id)?
    else {
        return Err(AdaptiveOriginFailure::NextWorker(held(
            "adaptive worker was already attempted",
        )));
    };
    correct_claim(&mut claim, sequence, ordinal);
    claim
        .validate()
        .map_err(|_| held("adaptive Claim contract is invalid"))?;
    if context.attempts.len() >= 3 {
        return Err(held("adaptive retained attempt bound reached").into());
    }
    context
        .attempts
        .push(OriginalAttempt { claim, fence: None });
    let original = context
        .attempts
        .last_mut()
        .expect("retained original Claim");
    let mut stale_corrected = false;
    let mut unknown_answers = 0;
    loop {
        if tokio::time::Instant::now() >= deadline {
            let unknown = "adaptive Claim remains unknown at original deadline";
            return Err(if unknown_answers > 0 {
                store_silent(unknown)
            } else {
                held(unknown)
            }
            .into());
        }
        let answer = tokio::time::timeout_at(
            deadline,
            state.store.claim_adaptive_attempt(&original.claim),
        )
        .await;
        match answer {
            Ok(Ok(AttemptMutation::Applied(status) | AttemptMutation::Replay(status))) => {
                status
                    .validate()
                    .map_err(|_| held("adaptive Claim status is invalid"))?;
                if status.binding != original.claim.binding
                    || !status.attempts.iter().any(|row| {
                        row.key == original.claim.key && row.phase == AttemptPhase::Provisional
                    })
                {
                    return Err(held("adaptive Claim was changed before Prepare").into());
                }
                return Ok(original.claim.clone());
            }
            Ok(Ok(AttemptMutation::Refused(AttemptRefusal::Bound))) => {
                // A definite refusal did not insert this candidate/ordinal.
                context.attempts.pop();
                return Err(AdaptiveOriginFailure::NextWorker(held(
                    "adaptive candidate is durably bound",
                )));
            }
            Ok(Ok(AttemptMutation::Refused(AttemptRefusal::WorkerFenced))) => {
                // Its offer predates its own maintenance or restart. Nothing
                // was claimed, so the next candidate starts clean.
                #[cfg(target_os = "linux")]
                if original.claim.key.worker_node_id != state.node_id {
                    record_worker_failure(
                        &original.claim.key.worker_node_id,
                        "worker entered maintenance or restart before Claim",
                    );
                }
                context.attempts.pop();
                return Err(AdaptiveOriginFailure::NextWorker(held(
                    "adaptive worker entered maintenance or restart",
                )));
            }
            Ok(Ok(AttemptMutation::Refused(AttemptRefusal::StaleBinding))) if !stale_corrected => {
                stale_corrected = true;
                let status = current_status(state, &context.binding, deadline).await?;
                let Some((sequence, ordinal)) =
                    next_claim_slot(status.as_ref(), &original.claim.key.worker_node_id)?
                else {
                    context.attempts.pop();
                    return Err(AdaptiveOriginFailure::NextWorker(held(
                        "adaptive worker was already attempted",
                    )));
                };
                // Only a definite noncommit permits a new operation identity.
                correct_claim(&mut original.claim, sequence, ordinal);
                unknown_answers = 0;
            }
            Ok(Ok(AttemptMutation::Refused(_))) => {
                return Err(held("adaptive Claim was refused").into())
            }
            Ok(Err(_)) | Err(_) => {
                unknown_answers += 1;
                if unknown_answers >= 2 {
                    return Err(
                        store_silent("adaptive Claim acknowledgement remains unknown").into(),
                    );
                }
                // Replay the identical operation, payload, clock and identities.
            }
        }
    }
}

fn fenced(status: &RequestStatus, claim: &AttemptClaim) -> bool {
    status.binding == claim.binding
        && status.attempts.iter().any(|row| {
            row.key == claim.key
                && matches!(
                    row.phase,
                    AttemptPhase::Cleanup | AttemptPhase::Losing | AttemptPhase::Closed
                )
        })
}
/// This control-plane observation relies on the worker that the row names. It
/// publishes Closed only after a failed P/R owner's actual cleanup and original
/// coordinator join, or after proving that no owner exists or can exist. A
/// Fence or 202 carries no such conclusion; the row itself is not a physical
/// release receipt.
fn policy_refusal_cleanup_confirmed(status: &RequestStatus, claim: &AttemptClaim) -> bool {
    status.binding == claim.binding
        && status.disposition == RequestDisposition::Open
        && status.winner_attempt_id.is_none()
        && status.attempts.iter().any(|row| {
            row.key == claim.key
                && row.worker_instance_id == claim.worker_instance_id
                && row.serving_generation == claim.serving_generation
                && row.phase == AttemptPhase::Closed
        })
}

pub(super) async fn policy_refusal_retry_ready(
    state: &AppState,
    claim: &AttemptClaim,
    deadline: tokio::time::Instant,
) -> bool {
    // Wait only for this original, already fenced owner, within the SAME
    // preparation cutoff. No task, cancellation or new allowance is minted.
    loop {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        let Ok(Some(status)) = current_status(state, &claim.binding, deadline).await else {
            return false;
        };
        if policy_refusal_cleanup_confirmed(&status, claim) {
            return true;
        }
        let original_still_closing = status.binding == claim.binding
            && status.disposition == RequestDisposition::Open
            && status.winner_attempt_id.is_none()
            && status.attempts.iter().any(|row| {
                row.key == claim.key
                    && row.worker_instance_id == claim.worker_instance_id
                    && row.serving_generation == claim.serving_generation
                    && matches!(row.phase, AttemptPhase::Cleanup | AttemptPhase::Losing)
            });
        if !original_still_closing {
            return false;
        }
        tokio::time::sleep_until(
            deadline.min(tokio::time::Instant::now() + Duration::from_millis(50)),
        )
        .await;
    }
}

pub(super) async fn deferred_fel_retry_after_fence(
    state: &AppState,
    claim: &AttemptClaim,
    deadline: tokio::time::Instant,
    may_retry: bool,
    error: ApiError,
) -> AdaptiveOriginFailure {
    use crate::media_sessions::AdaptiveProcessedRefusal;
    // One worker's unverified recipe says nothing about the next worker.
    let another_worker_may_answer = match error.code().and_then(AdaptiveProcessedRefusal::from_code)
    {
        Some(AdaptiveProcessedRefusal::AdmissionLimit) => may_retry,
        Some(AdaptiveProcessedRefusal::RecipeUnverified) => true,
        Some(AdaptiveProcessedRefusal::CleanupPending) | None => false,
    };
    if another_worker_may_answer && policy_refusal_retry_ready(state, claim, deadline).await {
        AdaptiveOriginFailure::SettledDeferredFelRefusal(error)
    } else {
        AdaptiveOriginFailure::Hold(error)
    }
}

fn retain_fence(original: &mut OriginalAttempt, status: &RequestStatus) -> Result<(), ApiError> {
    let row = status
        .attempts
        .iter()
        .find(|row| row.key == original.claim.key)
        .ok_or_else(|| held("adaptive original attempt disappeared before Fence"))?;
    original.fence = Some(AttemptFence {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: status.sequence,
            expected_attempt_sequence: row.sequence,
            now_ms: unix_ms(),
        },
        binding: original.claim.binding.clone(),
        key: original.claim.key.clone(),
        cancel_request: false,
    });
    Ok(())
}

/// Counts possible worker application as well as direct Store calls. Only
/// definite StaleBinding permits one replacement operation, never an unknown.
struct FenceApplications {
    remaining: u8,
    corrected: bool,
}
impl FenceApplications {
    fn new(offered_to_worker: bool) -> Self {
        Self {
            remaining: 2 - u8::from(offered_to_worker),
            corrected: false,
        }
    }
    fn take(&mut self) -> bool {
        let Some(remaining) = self.remaining.checked_sub(1) else {
            return false;
        };
        self.remaining = remaining;
        true
    }
    fn correct_after_definite_stale(&mut self) -> bool {
        if self.corrected {
            return false;
        }
        self.corrected = true;
        self.remaining = 2;
        true
    }
}

pub(super) async fn fence_original(
    state: &AppState,
    context: &mut AdaptiveOriginContext,
    claim: &AttemptClaim,
    deadline: tokio::time::Instant,
) -> Result<(), ApiError> {
    let original = context
        .attempts
        .iter_mut()
        .find(|row| row.claim.key == claim.key)
        .ok_or_else(|| held("adaptive original Claim selector is absent"))?;
    let status = current_status(state, &context.binding, deadline)
        .await?
        .ok_or_else(|| held("adaptive original row disappeared before Fence"))?;
    if status.winner_attempt_id.is_some() {
        return Err(held("adaptive Winner cannot retry"));
    }
    if fenced(&status, claim) {
        return Ok(());
    }
    if tokio::time::Instant::now() >= deadline {
        return Err(held("adaptive Fence deadline expired"));
    }
    if original.fence.is_none() {
        retain_fence(original, &status)?;
    }
    let fence = original.fence.as_ref().expect("retained original Fence");
    // First let the original worker retain and drive its own native cleanup.
    // Transport uncertainty never establishes that the worker reserved nothing.
    let offered_application;
    if claim.key.worker_node_id == state.node_id {
        if let Ok(receiver) = state.transcode.begin_adaptive_cancel(fence.clone()) {
            offered_application = true;
            let _ = tokio::time::timeout_at(deadline, receiver).await;
        } else {
            // This node refused before it registered the attempt. Only an
            // `Ok(false)` says that the Fence was not applied.
            offered_application = !matches!(
                tokio::time::timeout_at(
                    deadline,
                    crate::http::internal_media_sessions::close_cancelled_ownerless(state, fence),
                )
                .await,
                Ok(Ok(false))
            );
        }
    } else {
        offered_application = true;
        let cancel = crate::media_sessions::AdaptiveAttemptCancelV1 {
            version: crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
            fence: fence.clone(),
        };
        let _ = state
            .media_sessions
            .adaptive_attempt_peer_request(
                &claim.key.worker_node_id,
                crate::media_sessions::ADAPTIVE_ATTEMPT_CANCEL_PATH,
                &cancel,
                deadline,
            )
            .await;
    }
    let mut applications = FenceApplications::new(offered_application);
    loop {
        let status = current_status(state, &context.binding, deadline)
            .await?
            .ok_or_else(|| held("adaptive row absent while confirming Fence"))?;
        if status.winner_attempt_id.is_some() {
            return Err(held("adaptive Winner cannot retry"));
        }
        if fenced(&status, claim) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(held("adaptive Fence unconfirmed at the original deadline"));
        }
        if !applications.take() {
            return Err(store_silent(
                "adaptive Fence acknowledgement remains unknown",
            ));
        }
        let fence = original.fence.as_ref().expect("same retained Fence");
        let answer =
            tokio::time::timeout_at(deadline, state.store.fence_adaptive_attempt(fence)).await;
        match answer {
            Ok(Ok(AttemptMutation::Applied(status) | AttemptMutation::Replay(status))) => {
                status
                    .validate()
                    .map_err(|_| held("adaptive Fence status is invalid"))?;
                if status.winner_attempt_id.is_some() || !fenced(&status, claim) {
                    return Err(held(
                        "adaptive Fence did not confirm the original losing attempt",
                    ));
                }
                // A fresh read, rather than this acknowledgement alone, gates
                // the next worker. It also observes a concurrent winner.
            }
            Ok(Ok(AttemptMutation::Refused(AttemptRefusal::StaleBinding)))
                if !applications.corrected =>
            {
                let status = current_status(state, &context.binding, deadline)
                    .await?
                    .ok_or_else(|| held("adaptive stale Fence row disappeared"))?;
                if status.winner_attempt_id.is_some() {
                    return Err(held("adaptive Winner cannot retry"));
                }
                if fenced(&status, claim) {
                    return Ok(());
                }
                if !applications.correct_after_definite_stale() {
                    return Err(held("adaptive Fence stale correction budget exhausted"));
                }
                retain_fence(original, &status)?;
            }
            Ok(Ok(AttemptMutation::Refused(_))) => return Err(held("adaptive Fence was refused")),
            Ok(Err(_)) | Err(_) => {} // Same operation only; no new owner or Close.
        }
    }
}

#[cfg(test)]
#[path = "adaptive_retry/tests.rs"]
mod tests;
