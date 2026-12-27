//! Exact-auth worker endpoints for cluster-owned HLS sessions.

use crate::http::hls::processed_upgrade::RemoteUpgradeOwner;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use plurx_core::cluster::membership_types::InternalPeerAuth;

use super::hls::processed_upgrade::{self, RemoteUpgradeStart};
use super::peer_transport::exact_auth_from_headers;
use crate::media_sessions::{
    unix_ms, DurableRouteResolution, RelayRequest, RelayResource, RemoteAbortRequest,
    RemoteActivateRequest, RemotePrepareRequest, RemoteStartRequest, RemoteStartResponse,
    ABORT_PATH, ACTIVATE_PATH, CONTROL_PATH, PREPARE_PATH, RELAY_PATH,
    REMOTE_ACTIVATION_CONFIRMATION_WINDOW, REMOTE_START_OWNERSHIP_HEADER,
    REMOTE_START_OWNERSHIP_V1, START_DEADLINE, START_PATH,
};
use crate::state::AppState;

#[cfg(target_os = "linux")]
pub(super) fn adaptive_attempt_router() -> axum::Router<AppState> {
    use axum::extract::DefaultBodyLimit;
    use axum::routing::post;
    axum::Router::new()
        .route(
            crate::media_sessions::ADAPTIVE_ATTEMPT_PREPARE_PATH,
            post(adaptive_attempt_prepare),
        )
        .route(
            crate::media_sessions::ADAPTIVE_ATTEMPT_STATUS_PATH,
            post(adaptive_attempt_status).layer(DefaultBodyLimit::max(
                crate::media_sessions::MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES,
            )),
        )
        .route(
            crate::media_sessions::ADAPTIVE_ATTEMPT_ADOPT_PATH,
            post(adaptive_attempt_adopt).layer(DefaultBodyLimit::max(
                crate::media_sessions::MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES,
            )),
        )
        .route(
            crate::media_sessions::ADAPTIVE_ATTEMPT_CANCEL_PATH,
            post(adaptive_attempt_cancel).layer(DefaultBodyLimit::max(
                crate::media_sessions::MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES,
            )),
        )
}

#[cfg(not(target_os = "linux"))]
pub(super) fn adaptive_attempt_router() -> axum::Router<AppState> {
    axum::Router::new()
}

pub(crate) enum RemoteStartError {
    Status(StatusCode),
    RestartDrain,
    ServingFence,
    /// A capacity refusal no retry of the same start can outlive. Still the
    /// 503 every refusal of the class answers, so an older ingress reads it
    /// exactly as before; the body names the code for one that can tell.
    TerminalCapacity(&'static str),
    /// This owner's plan at the request's binding differs even from
    /// Authority (D3b): the 409 a changed source has always answered, with a
    /// body naming the code so the ingress can close its own view.
    PlanChanged,
}

impl From<StatusCode> for RemoteStartError {
    fn from(status: StatusCode) -> Self {
        Self::Status(status)
    }
}

impl IntoResponse for RemoteStartError {
    fn into_response(self) -> Response {
        match self {
            Self::Status(status) => status.into_response(),
            Self::RestartDrain => {
                let mut response = (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::CONTENT_TYPE, "application/json")],
                    crate::serving_fence::RESTART_DRAIN_JSON,
                )
                    .into_response();
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
                response
            }
            Self::ServingFence => {
                let mut response = (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::CONTENT_TYPE, "application/json")],
                    crate::serving_fence::SERVING_FENCED_JSON,
                )
                    .into_response();
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                response
            }
            Self::PlanChanged => (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "code": crate::media_sessions::REMOTE_START_PLAN_CHANGED
                })),
            )
                .into_response(),
            Self::TerminalCapacity(code) => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({ "code": code })),
            )
                .into_response(),
        }
    }
}

const REMOTE_ABORT_CAPACITY: usize = 128;
const REMOTE_ABORT_WAIT: Duration = Duration::from_secs(5);

fn admit_remote_start_serving_authority(
    state: &AppState,
) -> Result<(crate::serving_fence::ServingAuthority, u64), RemoteStartError> {
    let authority = state.cluster.authority();
    let generation = authority.admit().ok_or(RemoteStartError::ServingFence)?;
    Ok((authority, generation))
}

fn remote_start_ownership_v1(headers: &HeaderMap) -> bool {
    headers
        .get(REMOTE_START_OWNERSHIP_HEADER)
        .and_then(|value| value.to_str().ok())
        == Some(REMOTE_START_OWNERSHIP_V1)
}

fn remote_start_success_status(headers: &HeaderMap, created: bool) -> StatusCode {
    let ownership_v1 = remote_start_ownership_v1(headers);
    match (ownership_v1, created) {
        (true, true) => StatusCode::CREATED,
        (true, false) => StatusCode::ALREADY_REPORTED,
        (false, true) => StatusCode::OK,
        // A legacy ingress cannot distinguish a replay and would arm an
        // abort against a worker it did not create. Refuse that one response;
        // its idempotent public retry will recover the durable route instead.
        (false, false) => StatusCode::CONFLICT,
    }
}

pub(super) async fn pin_shared_session_before_deadline<F>(
    deadline: tokio::time::Instant,
    pin: F,
) -> Result<bool, String>
where
    F: std::future::Future<Output = Result<bool, plurx_core::error::StoreError>>,
{
    tokio::time::timeout_at(deadline, pin)
        .await
        .map_err(|_| {
            crate::transcode::start_infrastructure_error(
                "shared cache pin exceeded the start deadline",
            )
        })?
        .map_err(|error| {
            crate::transcode::start_infrastructure_error(format!(
                "pinning the shared cache session: {error}"
            ))
        })
}

async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    path: &'static str,
    body: &[u8],
) -> Result<(), StatusCode> {
    authorize_exact_context(state, headers, path, body)
        .await
        .map(drop)
}

async fn authorize_exact_context(
    state: &AppState,
    headers: &HeaderMap,
    path: &'static str,
    body: &[u8],
) -> Result<InternalPeerAuth, StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    authenticate_exact_request(state, &auth, path, body).await?;
    Ok(auth)
}

async fn authenticate_exact_request(
    state: &AppState,
    auth: &InternalPeerAuth,
    path: &'static str,
    body: &[u8],
) -> Result<(), StatusCode> {
    if state
        .cluster
        .authentication()
        .authorize_exact_request(auth, "POST", path, body)
        .await
        .unwrap_or(false)
    {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

#[cfg(target_os = "linux")]
async fn authorize_read(
    state: &AppState,
    headers: &HeaderMap,
    path: &'static str,
    body: &[u8],
) -> Result<(), StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    if state
        .cluster
        .authentication()
        .authorize_read_request(&auth, "POST", path, body)
        .await
        .unwrap_or(false)
    {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Independent output custody admitted BEFORE an adaptive RPC can mutate its
/// original owner. Consuming serialization leaves the original allocation in
/// core until the final transport alias is actually destroyed.
#[cfg(target_os = "linux")]
struct AdaptiveRpcReply {
    funding: plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit,
}
#[cfg(target_os = "linux")]
impl AdaptiveRpcReply {
    fn reserve(state: &AppState) -> Result<Self, StatusCode> {
        Self::admit(|| state.transcode.reserve_adaptive_origin_reply())
    }
    fn admit(
        reserve: impl FnOnce() -> Result<
            plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit,
            String,
        >,
    ) -> Result<Self, StatusCode> {
        reserve()
            .map(|funding| Self { funding })
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
    }
    fn json<T: serde::Serialize>(self, status: StatusCode, value: T) -> Response {
        let bytes = serde_json::to_vec(&value);
        drop(value); // Actual DTO and temporary JSON graph precede its alias.
        let Ok(bytes) = bytes else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        match self.funding.publish_serialized(bytes) {
            Ok(body) => (
                status,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                axum::body::Body::from(body),
            )
                .into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    }
    fn error(self, error: super::error::ApiError) -> Response {
        error.fund_origin(self.funding).into_response()
    }
}

/// A status read reports the durable Store row and the local registered
/// original owner separately. The Store row cannot manufacture native proof.
#[cfg(target_os = "linux")]
pub(crate) async fn adaptive_attempt_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    use crate::media_sessions::{AdaptiveAttemptStatusV1, ADAPTIVE_ATTEMPT_STATUS_PATH};
    if let Err(status) = authorize_read(&state, &headers, ADAPTIVE_ATTEMPT_STATUS_PATH, &body).await
    {
        return status.into_response();
    }
    let Ok(request) = serde_json::from_slice::<AdaptiveAttemptStatusV1>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if request.version != crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION
        || request.key.validate(&request.binding).is_err()
        || request.binding.principal.local_user_id().is_none()
        || request.key.worker_node_id != state.node_id
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let funding = match AdaptiveRpcReply::reserve(&state) {
        Ok(funding) => funding,
        Err(status) => return status.into_response(),
    };
    let status = match state
        .store
        .adaptive_request_status(&request.binding.key, &request.binding.principal)
        .await
    {
        Ok(Some(status)) if status.binding == request.binding && status.validate().is_ok() => {
            status
        }
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Ok(Some(_)) => return StatusCode::CONFLICT.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let local = state
        .transcode
        .adaptive_attempt_local_status(request.key.attempt_id)
        .await;
    funding.json(
        StatusCode::OK,
        serde_json::json!({
            "version": crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
            "request": status,
            "local": local,
        }),
    )
}

#[cfg(target_os = "linux")]
static ADAPTIVE_PREPARE_BODY_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(
    plurx_core::adaptive_resources::runtime::attempt_root::ATTEMPT_SLOTS,
);

#[cfg(target_os = "linux")]
const ADAPTIVE_PREPARE_INGRESS_WINDOW: Duration = Duration::from_secs(2);

#[cfg(target_os = "linux")]
async fn read_adaptive_prepare_body(
    body: axum::body::Body,
    cutoff: tokio::time::Instant,
) -> Result<Bytes, StatusCode> {
    use crate::media_sessions::MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES;
    use futures_util::TryStreamExt;

    tokio::time::timeout_at(cutoff, async {
        let mut stream = body.into_data_stream();
        let mut bytes = Vec::with_capacity(MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES);
        while let Some(chunk) = stream
            .try_next()
            .await
            .map_err(|_| StatusCode::BAD_REQUEST)?
        {
            if tokio::time::Instant::now() >= cutoff {
                return Err(StatusCode::REQUEST_TIMEOUT);
            }
            if chunk.len() > MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES - bytes.len() {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(bytes))
    })
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn adaptive_prepare_body_bounds_fragmented_payload_before_decoding() {
    use crate::media_sessions::MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES;
    let prefix = Bytes::from(vec![1; MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES - 1]);
    let tail = Bytes::from_static(&[2]);
    let body = axum::body::Body::from_stream(futures_util::stream::iter([
        Ok::<_, std::io::Error>(prefix.clone()),
        Ok(tail.clone()),
    ]));
    let cutoff = tokio::time::Instant::now() + ADAPTIVE_PREPARE_INGRESS_WINDOW;
    let accepted = read_adaptive_prepare_body(body, cutoff)
        .await
        .expect("exact ingress bound");
    assert_eq!(accepted.len(), MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES);
    assert_eq!(accepted.last(), Some(&2));

    let body = axum::body::Body::from_stream(futures_util::stream::iter([
        Ok::<_, std::io::Error>(prefix),
        Ok(tail.clone()),
        Ok(tail),
    ]));
    assert_eq!(
        read_adaptive_prepare_body(body, cutoff).await,
        Err(StatusCode::PAYLOAD_TOO_LARGE)
    );
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test(start_paused = true)]
async fn adaptive_prepare_ingress_cutoff_releases_a_stalled_body() {
    use futures_util::StreamExt;

    let initial = Bytes::from_static(b"partial");
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(initial)])
        .chain(futures_util::stream::pending());
    let before = tokio::time::Instant::now();
    assert_eq!(
        read_adaptive_prepare_body(
            axum::body::Body::from_stream(stream),
            before + ADAPTIVE_PREPARE_INGRESS_WINDOW,
        )
        .await,
        Err(StatusCode::REQUEST_TIMEOUT),
    );
    assert_eq!(before.elapsed(), ADAPTIVE_PREPARE_INGRESS_WINDOW);
}

#[cfg(target_os = "linux")]
pub(crate) async fn adaptive_attempt_prepare(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Response {
    use crate::media_sessions::{AdaptiveAttemptPrepareV1, ADAPTIVE_ATTEMPT_PREPARE_PATH};

    let (parts, incoming) = request.into_parts();
    let Some(auth) =
        exact_auth_from_headers(&parts.headers).filter(|auth| auth.target_node_id == state.node_id)
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    drop(parts);
    // The pre-auth buffer has its own paid slot and absolute lifetime.
    let Ok(body_slot) = ADAPTIVE_PREPARE_BODY_SLOTS.try_acquire() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let cutoff = tokio::time::Instant::now() + ADAPTIVE_PREPARE_INGRESS_WINDOW;
    let body = match read_adaptive_prepare_body(incoming, cutoff).await {
        Ok(body) => body,
        Err(status) => return status.into_response(),
    };
    match tokio::time::timeout_at(
        cutoff,
        authenticate_exact_request(&state, &auth, ADAPTIVE_ATTEMPT_PREPARE_PATH, &body),
    )
    .await
    {
        Ok(Ok(())) if tokio::time::Instant::now() < cutoff => {}
        Ok(Err(status)) => return status.into_response(),
        Ok(Ok(())) | Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    }
    // One paid origin slot follows the decoded request through dispatch and
    // any serialized reply. Hold it before constructing either JSON graph.
    let funding = match AdaptiveRpcReply::reserve(&state) {
        Ok(funding) => funding,
        Err(status) => return status.into_response(),
    };
    if let Ok(control) =
        serde_json::from_slice::<crate::media_sessions::AdaptiveAttemptPrepareControlV2>(&body)
    {
        drop(body);
        drop(body_slot);
        return adaptive_attempt_causal_prepare(&state, control, funding).await;
    }
    let Some(mut request) = serde_json::from_slice::<AdaptiveAttemptPrepareV1>(&body)
        .ok()
        .filter(AdaptiveAttemptPrepareV1::is_valid)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    drop(body);
    drop(body_slot);
    if request.claim.key.worker_node_id != state.node_id
        || request.claim.binding.principal.local_user_id().is_none()
        || state
            .resource_runtime
            .as_ref()
            .is_none_or(|runtime| runtime.owner().owner_id != request.claim.worker_instance_id)
    {
        return StatusCode::CONFLICT.into_response();
    }
    // A foreign wall-clock expiry and even a received relative allowance
    // cannot prove the origin's remaining monotonic B under unknown delivery
    // or skew. Never mint a fresh native window here. Existing registered
    // work may replay its original verdict without new restart admission.
    match state
        .transcode
        .replay_registered_adaptive_prepare(&mut request)
        .await
    {
        Ok(Some(crate::transcode::adaptive_attempts::AdaptivePrepareReplay::Prepared(reply))) => {
            reply.into_http_response()
        }
        Ok(Some(crate::transcode::adaptive_attempts::AdaptivePrepareReplay::Pending)) => {
            StatusCode::ACCEPTED.into_response()
        }
        Ok(None) => funding.json(
            StatusCode::PRECONDITION_REQUIRED,
            serde_json::json!({
                "code": "insufficient_evidence",
                "error": "new remote preparation requires proof of the original create deadline"
            }),
        ),
        Err(error) => match error.trial_refusal {
            Some(reason) => funding
                .error(crate::media_sessions::AdaptiveTrialRefusalV1::new(reason).into_api_error()),
            None => StatusCode::CONFLICT.into_response(),
        },
    }
}

/// A refused Register leaves its committed Claim without an owner. Close it
/// before the refusal is sent, so the origin finds the row closed and can use
/// its next worker. The Store calls carry their own bound, and an origin
/// without a quorum could not fence the row either.
#[cfg(target_os = "linux")]
async fn close_refused_registration(
    state: &AppState,
    claim: &plurx_core::store::adaptive_resource_attempts::AttemptClaim,
) {
    let Some(runtime) = state.resource_runtime.as_deref() else {
        return;
    };
    let worker = crate::transcode::adaptive_attempts::AttemptWorker {
        node_id: &state.node_id,
        runtime,
    };
    match state
        .transcode
        .close_refused_registration(worker, claim)
        .await
    {
        Ok(true) => {}
        Ok(false) => tracing::warn!(target: "plurxd::http::internal_media_sessions",
            attempt_id = %claim.key.attempt_id,
            "a refused adaptive registration stays held: its owner may still exist"),
        Err(error) => tracing::warn!(target: "plurxd::http::internal_media_sessions",
            attempt_id = %claim.key.attempt_id, %error,
            "a refused adaptive registration stays held"),
    }
}

/// Authentication and bounded body decoding are performed once by the SAME
/// existing Prepare route before this private versioned dispatch.
#[cfg(target_os = "linux")]
async fn adaptive_attempt_causal_prepare(
    state: &AppState,
    control: crate::media_sessions::AdaptiveAttemptPrepareControlV2,
    funding: AdaptiveRpcReply,
) -> Response {
    use crate::media_sessions::{AdaptiveAttemptPrepareControlV2, ADAPTIVE_CAUSAL_PREPARE_VERSION};
    use crate::transcode::adaptive_attempts::{
        AdaptivePrepareReplay, AdaptiveRemoteRegistrationStart,
    };
    match control {
        AdaptiveAttemptPrepareControlV2::Register {
            version,
            mut prepare,
        } => {
            if version != ADAPTIVE_CAUSAL_PREPARE_VERSION || !prepare.is_valid() {
                return StatusCode::BAD_REQUEST.into_response();
            }
            if prepare.claim.key.worker_node_id != state.node_id
                || prepare.claim.binding.principal.local_user_id().is_none()
                || state.resource_runtime.as_ref().is_none_or(|runtime| {
                    runtime.owner().owner_id != prepare.claim.worker_instance_id
                })
            {
                close_refused_registration(state, &prepare.claim).await;
                return StatusCode::CONFLICT.into_response();
            }
            // Original registered replay does not acquire fresh restart or
            // serving authority, including while a drain waits for its owner.
            let started = match state
                .transcode
                .replay_remote_adaptive_registration(&mut prepare)
                .await
            {
                Ok(Some(original)) => Ok(original),
                Err(error) => Err(error),
                Ok(None) => {
                    if state.cluster.authority().admit() != Some(prepare.claim.serving_generation) {
                        close_refused_registration(state, &prepare.claim).await;
                        return StatusCode::CONFLICT.into_response();
                    }
                    let Some(admission) = state.cluster.try_restart_admission().await else {
                        close_refused_registration(state, &prepare.claim).await;
                        return RemoteStartError::RestartDrain.into_response();
                    };
                    state
                        .transcode
                        .begin_remote_adaptive_registration(
                            crate::http::transcode_deps::owned(state.clone()),
                            prepare,
                            admission,
                        )
                        .await
                }
            };
            match started {
                Ok(AdaptiveRemoteRegistrationStart::Registered(reply)) => {
                    funding.json(StatusCode::OK, reply)
                }
                Ok(AdaptiveRemoteRegistrationStart::Pending) => {
                    StatusCode::ACCEPTED.into_response()
                }
                Ok(AdaptiveRemoteRegistrationStart::Started { reply, deadline }) => {
                    match tokio::time::timeout_at(deadline.into(), reply).await {
                        Ok(Ok(Ok(reply))) => funding.json(StatusCode::OK, reply),
                        Err(_) => StatusCode::ACCEPTED.into_response(),
                        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    }
                }
                Err(_) => StatusCode::PRECONDITION_REQUIRED.into_response(),
            }
        }
        AdaptiveAttemptPrepareControlV2::Grant {
            version,
            claim,
            nonce,
            allowance_ms,
        } => {
            if version != ADAPTIVE_CAUSAL_PREPARE_VERSION || claim.validate().is_err() {
                return StatusCode::BAD_REQUEST.into_response();
            }
            if claim.key.worker_node_id != state.node_id
                || claim.binding.principal.local_user_id().is_none()
                || state
                    .resource_runtime
                    .as_ref()
                    .is_none_or(|runtime| runtime.owner().owner_id != claim.worker_instance_id)
            {
                return StatusCode::CONFLICT.into_response();
            }
            match state
                .transcode
                .grant_remote_adaptive_registration(&claim, nonce, allowance_ms)
                .await
            {
                Ok(AdaptivePrepareReplay::Prepared(reply)) => reply.into_http_response(),
                Ok(AdaptivePrepareReplay::Pending) => {
                    match state
                        .transcode
                        .wait_remote_adaptive_prepared(claim.key.attempt_id)
                        .await
                    {
                        Ok(reply) => reply.into_http_response(),
                        Err(error) if error.processed_refusal.is_some() => funding.error(
                            error
                                .processed_refusal
                                .expect("processed refusal checked")
                                .into_api_error(),
                        ),
                        Err(error) => match error.trial_refusal {
                            Some(reason) => funding.error(
                                crate::media_sessions::AdaptiveTrialRefusalV1::new(reason)
                                    .into_api_error(),
                            ),
                            None => StatusCode::ACCEPTED.into_response(),
                        },
                    }
                }
                Err(crate::transcode::adaptive_attempts::RemoteGrantError::Processed(reason)) => {
                    funding.error(reason.into_api_error())
                }
                Err(crate::transcode::adaptive_attempts::RemoteGrantError::TrialRefused(
                    reason,
                )) => funding.error(
                    crate::media_sessions::AdaptiveTrialRefusalV1::new(reason).into_api_error(),
                ),
                // Cluster-clock evidence is capacity-like, not a protocol
                // fault: the registration stays ungranted and fenceable, and
                // the coordinator retries its next candidate.
                Err(
                    error @ crate::transcode::adaptive_attempts::RemoteGrantError::ClusterClock(_),
                ) => funding.error(super::error::ApiError::typed(
                    StatusCode::SERVICE_UNAVAILABLE,
                    crate::media_sessions::ADAPTIVE_GRANT_CLOCK_REFUSED,
                    error.to_string(),
                )),
                Err(_) => StatusCode::PRECONDITION_REQUIRED.into_response(),
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) async fn adaptive_attempt_causal_prepare_for_test(
    state: &AppState,
    control: crate::media_sessions::AdaptiveAttemptPrepareControlV2,
) -> Response {
    let funding = match AdaptiveRpcReply::reserve(state) {
        Ok(funding) => funding,
        Err(status) => return status.into_response(),
    };
    adaptive_attempt_causal_prepare(state, control, funding).await
}

#[cfg(target_os = "linux")]
pub(crate) async fn adaptive_attempt_adopt(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    use crate::media_sessions::{AdaptiveAttemptAdoptV1, ADAPTIVE_ATTEMPT_ADOPT_PATH};
    let auth =
        match authorize_exact_context(&state, &headers, ADAPTIVE_ATTEMPT_ADOPT_PATH, &body).await {
            Ok(auth) => auth,
            Err(status) => return status.into_response(),
        };
    if let Ok(request) =
        serde_json::from_slice::<crate::media_sessions::AdaptiveAttemptStagedAdoptV1>(&body)
    {
        return adaptive_attempt_staged_adopt(&state, request).await;
    }
    let Ok(request) = serde_json::from_slice::<AdaptiveAttemptAdoptV1>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let adoption = request.adoption;
    let preview_json = request.preview_json;
    if request.version != crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION
        || adoption.key.validate(&adoption.binding).is_err()
        || adoption.binding.principal.local_user_id().is_none()
        || adoption
            .worker
            .validate(&adoption.binding, &adoption.key)
            .is_err()
        || adoption.key.worker_node_id != state.node_id
        || state
            .resource_runtime
            .as_ref()
            .is_none_or(|runtime| runtime.owner().owner_id != adoption.worker.worker_instance_id)
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let authority = state.cluster.authority();
    let remaining = adoption
        .binding
        .original_deadline_ms
        .saturating_sub(unix_ms());
    let Ok(remaining) = u64::try_from(remaining) else {
        return StatusCode::CONFLICT.into_response();
    };
    if remaining == 0 {
        return StatusCode::CONFLICT.into_response();
    }
    let deadline = Instant::now() + Duration::from_millis(remaining);
    let funding = match AdaptiveRpcReply::reserve(&state) {
        Ok(funding) => funding,
        Err(status) => return status.into_response(),
    };
    let receiver =
        match state
            .transcode
            .begin_adaptive_adopt(adoption, preview_json, authority, deadline)
        {
            Ok(receiver) => receiver,
            Err(_) => return StatusCode::CONFLICT.into_response(),
        };
    match tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), receiver).await {
        Ok(Ok(Ok(start))) => funding.json(
            StatusCode::OK,
            serde_json::json!({
                "version": crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
                "session_id": start.session_id,
                "duration_ms": start.duration_ms,
            }),
        ),
        Ok(Ok(Err(error))) if error.adopt_authority_lost() => {
            signed_adopt_authority_refusal(&state, &auth)
        }
        Ok(Ok(Err(_))) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Ok(Err(_)) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => StatusCode::ACCEPTED.into_response(),
    }
}

#[cfg(target_os = "linux")]
fn signed_adopt_authority_refusal(state: &AppState, auth: &InternalPeerAuth) -> Response {
    use crate::http::peer_transport::{signed_response_payload, RESPONSE_SIGNATURE_HEADER};

    let payload = signed_response_payload(
        StatusCode::SERVICE_UNAVAILABLE.as_u16(),
        crate::serving_fence::SERVING_FENCED_JSON.as_bytes(),
    );
    let signature = state.cluster.authentication().sign_exact_response(
        &auth.node_id,
        &auth.nonce,
        crate::media_sessions::ADAPTIVE_ATTEMPT_ADOPT_PATH,
        &payload,
    );
    let Ok(signature) = signature else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(signature) = HeaderValue::from_str(signature.as_str()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut response = RemoteStartError::ServingFence.into_response();
    response
        .headers_mut()
        .insert(RESPONSE_SIGNATURE_HEADER, signature);
    response
}

#[cfg(target_os = "linux")]
async fn adaptive_attempt_staged_adopt(
    state: &AppState,
    request: crate::media_sessions::AdaptiveAttemptStagedAdoptV1,
) -> Response {
    let adoption = request.adoption;
    if request.version != crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION
        || adoption.key.validate(&adoption.binding).is_err()
        || adoption
            .worker
            .validate(&adoption.binding, &adoption.key)
            .is_err()
        || adoption.binding.principal.local_user_id().is_none()
        || adoption.key.worker_node_id != state.node_id
        || state
            .resource_runtime
            .as_ref()
            .is_none_or(|runtime| runtime.owner().owner_id != adoption.worker.worker_instance_id)
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let authority = state.cluster.authority();
    if authority.admit() != Some(adoption.worker.serving_generation) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let remaining = adoption
        .binding
        .original_deadline_ms
        .saturating_sub(unix_ms());
    if remaining <= 0 {
        return StatusCode::CONFLICT.into_response();
    }
    // The original worker checks its retained continuous cutoff too.
    let deadline = Instant::now() + Duration::from_millis(remaining as u64);
    let Ok(funding) = AdaptiveRpcReply::reserve(state) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let receiver = match state.transcode.begin_adaptive_staged_adopt(
        adoption,
        request.preview_json,
        authority,
        deadline,
    ) {
        Ok(receiver) => receiver,
        Err(_) => return StatusCode::CONFLICT.into_response(),
    };
    match tokio::time::timeout_at(deadline.into(), receiver).await {
        Ok(Ok(Ok(start))) => funding.json(StatusCode::OK, start),
        Ok(Ok(Err(_)) | Err(_)) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => StatusCode::ACCEPTED.into_response(),
    }
}

/// Close a cancelled attempt that this worker never registered. `Ok(false)`
/// changed nothing: an owner exists, or its absence is not proven. After an
/// error the row may already be fenced, and a later trigger closes it.
#[cfg(target_os = "linux")]
pub(crate) async fn close_cancelled_ownerless(
    state: &AppState,
    fence: &plurx_core::store::adaptive_resource_attempts::AttemptFence,
) -> Result<bool, String> {
    let Some(runtime) = state.resource_runtime.as_deref() else {
        return Ok(false);
    };
    let worker = crate::transcode::adaptive_attempts::AttemptWorker {
        node_id: &state.node_id,
        runtime,
    };
    state
        .transcode
        .close_cancelled_ownerless(worker, fence)
        .await
        .inspect_err(|error| {
            tracing::warn!(target: "plurxd::http::internal_media_sessions",
                attempt_id = %fence.key.attempt_id, %error,
                "a cancelled adaptive attempt without an owner stays held");
        })
}

#[cfg(target_os = "linux")]
pub(crate) async fn adaptive_attempt_cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    use crate::media_sessions::{AdaptiveAttemptCancelV1, ADAPTIVE_ATTEMPT_CANCEL_PATH};
    if let Err(status) = authorize(&state, &headers, ADAPTIVE_ATTEMPT_CANCEL_PATH, &body).await {
        return status.into_response();
    }
    let Ok(request) = serde_json::from_slice::<AdaptiveAttemptCancelV1>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let fence = request.fence;
    if request.version != crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION
        || fence.key.validate(&fence.binding).is_err()
        || fence.binding.principal.local_user_id().is_none()
        || fence.context.validate().is_err()
        || fence.key.worker_node_id != state.node_id
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    settle_adaptive_cancel(&state, fence).await
}

/// What an origin learns from an authenticated Cancel. 202: the original owner
/// has it, or there was none and the row is closed. 409: the row stays held.
/// 503: the outcome is unknown.
#[cfg(target_os = "linux")]
async fn settle_adaptive_cancel(
    state: &AppState,
    fence: plurx_core::store::adaptive_resource_attempts::AttemptFence,
) -> Response {
    let receiver = match state.transcode.begin_adaptive_cancel(fence.clone()) {
        Ok(receiver) => receiver,
        Err(_) => {
            return match close_cancelled_ownerless(state, &fence).await {
                Ok(true) => StatusCode::ACCEPTED.into_response(),
                Ok(false) => StatusCode::CONFLICT.into_response(),
                Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
        }
    };
    match tokio::time::timeout(Duration::from_secs(5), receiver).await {
        Ok(Ok(Ok(()))) => StatusCode::ACCEPTED.into_response(),
        Ok(Ok(Err(_))) | Ok(Err(_)) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => StatusCode::ACCEPTED.into_response(),
    }
}

pub(crate) async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, RemoteStartError> {
    let start_deadline = tokio::time::Instant::now() + START_DEADLINE;
    authorize(&state, &headers, START_PATH, &body).await?;
    // The authenticated caller is the node that placed this work here; the
    // Activity page shows it as the viewer's node for the stream.
    let placed_by = exact_auth_from_headers(&headers)
        .map(|auth| auth.node_id)
        .filter(|node_id| *node_id != state.node_id);
    let restart_admission = state
        .cluster
        .try_restart_admission()
        .await
        .ok_or(RemoteStartError::RestartDrain)?;
    let (serving_authority, admitted_serving_generation) =
        admit_remote_start_serving_authority(&state)?;
    let (mut request, hardware_cutoff, remote_upgrade) =
        if let Ok(envelope) = serde_json::from_slice::<RemoteUpgradeStart>(&body) {
            (envelope.start, None, Some(envelope.upgrade))
        } else if let Ok(envelope) = serde_json::from_slice::<
            crate::media_sessions::InitialHardwareRemoteStart<RemoteStartRequest>,
        >(&body)
        {
            (envelope.start, Some(envelope.cutoff_unix_ms), None)
        } else {
            (
                serde_json::from_slice::<RemoteStartRequest>(&body)
                    .map_err(|_| StatusCode::BAD_REQUEST)?,
                None,
                None,
            )
        };
    if !request.is_valid()
        || hardware_cutoff
            .is_some_and(|cutoff| cutoff <= 0 || !request.initial_hardware_start_shape())
    {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    let initial_hardware = hardware_cutoff
        .map(|cutoff| {
            // The inherited wall ceiling is usable only under the existing
            // strict cluster offset bound. Remove the full possible skew.
            let capture = state
                .cluster
                .clock()
                .capture_continuous()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            let remaining = cutoff
                .checked_sub(crate::media_sessions::unix_ms())
                .and_then(|ms| ms.checked_sub(plurx_core::cluster::clock::CLOCK_OFFSET_REFUSAL_MS))
                .and_then(|ms| u64::try_from(ms).ok())
                .filter(|ms| *ms > 0)
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            let proof = capture
                .grant_deadline_after(Duration::from_millis(remaining).min(START_DEADLINE))
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            crate::vodserve::InitialHardwareStart::peer(start_deadline, proof)
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)
        })
        .transpose()?;
    let start_deadline = initial_hardware.as_ref().map_or(
        start_deadline,
        crate::vodserve::InitialHardwareStart::deadline,
    );
    // Until the shared ownership store and grant admission are installed,
    // reject a forwarded sharing principal before resource allocation.
    let user_id = request
        .principal
        .local_user_id()
        .ok_or(StatusCode::FORBIDDEN)?;
    // This owner's one plan for the start (D3b, contract §4.3): its own view
    // at the binding the ingress planned at, Authority once on a mismatch,
    // and Authority for a legacy route that carries no binding. Read first so
    // placement answers from it; its refusals keep their order below.
    // Bounded as the restore stage it replaced (review S4): the owner's
    // snapshot read ran under `deadline.min(create_stage_deadline(2 s))`.
    let plan = tokio::time::timeout_at(
        start_deadline.min(crate::media_pool::create_stage_deadline(
            std::time::Duration::from_secs(2),
        )),
        super::hls::start_plan::owner_plan(
            &state.applied,
            request.request.file_id,
            request
                .candidate_catalog
                .as_ref()
                .map(|catalog| &catalog.binding),
        ),
    )
    .await
    .unwrap_or_else(|_| {
        Err(super::hls::start_plan::OwnerPlanError::Store(
            plurx_core::error::StoreError::Task(
                "the owner's planning read exceeded its stage deadline".to_owned(),
            ),
        ))
    });
    if !state
        .media_pool
        .remote_placement_ready(
            &crate::media_pool::MediaPoolDeps::from(&state),
            plan.as_ref().ok().and_then(Option::as_ref),
        )
        .await
    {
        return Err(StatusCode::SERVICE_UNAVAILABLE.into());
    }
    let plan = match plan {
        Ok(plan) => plan,
        // Authority holds another revision than the ingress planned at: the
        // answer this route has always given a changed source.
        Err(super::hls::start_plan::OwnerPlanError::Changed) => {
            return Err(RemoteStartError::PlanChanged)
        }
        Err(super::hls::start_plan::OwnerPlanError::Store(error)) => {
            tracing::warn!(target: "plurxd::http::hls",
                incarnation_id = %request.incarnation_id,
                %error,
                "remote start could not read its planning inputs"
            );
            return Err(StatusCode::SERVICE_UNAVAILABLE.into());
        }
    };
    let user = state
        .store
        .get_user(user_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    state
        .transcode
        .restore_candidate_context_with_deadline(&mut request, start_deadline, plan.as_ref())
        .await
        .map_err(|error| {
            if error.is_incompatible() {
                StatusCode::CONFLICT
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            }
        })?;
    let negotiated_ownership = remote_start_ownership_v1(&headers);
    // The worker publication and its activation-confirmation watcher are one
    // owned operation. If the peer disconnects after ffmpeg starts, dropping
    // this HTTP future cannot strand the worker before the watcher is armed.
    let start_state = state.clone();
    // A spawned task does not inherit the request's Store-operation scope, so
    // without this the owner's own planning, settings, probe and file reads
    // were attributed to nothing. `spawn_in_http_store_scope` carries the
    // request's counts in, and this start reports its own window by Store
    // method (D3a, section 7.1-2). The confirmation watcher below, the
    // activation task and the abort settlement outlive their request on
    // purpose and stay unscoped: the watcher makes one route read after the
    // response, and neither of the others is a start.
    let start_task = plurx_core::store::spawn_in_http_store_scope(|owner_counts| {
        async move {
            let _restart_admission = restart_admission;
            if initial_hardware
                .as_ref()
                .is_some_and(|start| !start.entry_is_live())
            {
                return Err(crate::transcode::replacement_deadline_error());
            }
            let owner_before = owner_counts.snapshot();
            let owner_methods_before = owner_counts.method_snapshot();
            let recovery_identity = crate::transcode::SessionRecoveryIdentity {
                principal: request.principal.clone(),
                incarnation_id: request.incarnation_id.clone(),
                recovery_epoch: String::new(),
            };
            let worker_start = start_state.transcode.create_cluster_session_for_receiver(
                (
                    &request.request,
                    request.retained_output_receiver,
                    request.retained_output.as_ref(),
                ),
                // A relayed worker start carries no epoch: `RemoteStartRequest`
                // is the recipe the owning node sends, and the epoch is not on
                // it. Adding one is a change to a relayed type and therefore a
                // fleet rollout, so it is deliberately not taken here — an
                // empty epoch is refused by the ledger, which makes this "no
                // budget" rather than a second one.
                //
                // **This gap is inverted, and it is worse than it reads.** The
                // owning node runs the same activation for a relayed start as
                // for a local one, so the durable row *does* get a real epoch;
                // it is only the node holding the producer that does not. And
                // ranked placement steers work away from a busy local node, so
                // the relayed path is the loaded one — which is where decode
                // faults cluster. The durable bound is therefore available on
                // the least-loaded path and absent on the most-loaded one.
                // Owed until the epoch reaches this recipe.
                &recovery_identity,
                &user.username,
                start_deadline,
                admitted_serving_generation,
                placed_by.as_deref(),
                plan.as_ref(),
            );
            let started = crate::vodserve::INITIAL_HARDWARE_START
                .scope(initial_hardware, worker_start)
                .await;
            // The owner's own window, by Store method, keyed by the incarnation:
            // the reads and writes a remote start makes that the ingress never
            // sees (D3 acceptance reads the planning, settings, probe and file
            // reads here and wants them to be zero).
            let owner_after = owner_counts.snapshot();
            tracing::info!(target: "plurxd::http::hls",
                incarnation_id = %request.incarnation_id,
                authority_reads = owner_after[1].saturating_sub(owner_before[1]),
                local_reads = owner_after[0].saturating_sub(owner_before[0]),
                mutations = owner_after[2].saturating_sub(owner_before[2]),
                methods = %plurx_core::store::format_method_counts(
                    &owner_counts.method_snapshot_since(&owner_methods_before),
                ),
                "remote start store operations finished"
            );
            let started = started?;
            // Creation publishes the local worker before the shared-cache pin can
            // complete. Keep the exact worker, request claim, and replacement
            // gate owned across every cancellation, error, or panic after that
            // publication point; the confirmation watcher takes this guard below.
            let crate::transcode::ClusterSessionStart {
                info,
                replacement,
                created,
            } = started;
            let guard = Some(if created {
                super::hls::StartedSessionGuard::worker_only(
                    start_state.clone(),
                    start_state.node_id.clone(),
                    request.incarnation_id.clone(),
                    info.session_id.clone(),
                    request.principal.clone(),
                    request.incarnation_id.clone(),
                    Some(replacement),
                )
            } else {
                super::hls::StartedSessionGuard::replayed(
                    start_state.clone(),
                    start_state.node_id.clone(),
                    request.incarnation_id.clone(),
                    info.session_id.clone(),
                    request.principal.clone(),
                    request.incarnation_id.clone(),
                    Some(replacement),
                )
            });
            if !serving_authority.is_current(admitted_serving_generation) {
                return Err(crate::transcode::serving_fence_error(
                    "the node lost authority before the remote worker could be pinned",
                ));
            }
            let provisional_pin_ms =
                i64::try_from(REMOTE_ACTIVATION_CONFIRMATION_WINDOW.as_millis())
                    .unwrap_or(i64::MAX);
            let pinned = pin_shared_session_before_deadline(
                start_deadline,
                start_state.transcode.pin_shared_session(
                    &info.session_id,
                    &request.incarnation_id,
                    1,
                    unix_ms().saturating_add(provisional_pin_ms),
                ),
            )
            .await?;
            if !pinned {
                return Err("shared cache generation changed before activation".to_owned());
            }
            if !serving_authority.is_current(admitted_serving_generation) {
                return Err(crate::transcode::serving_fence_error(
                    "the node lost authority before remote activation confirmation",
                ));
            }
            let mut response = RemoteStartResponse::from(info);
            if negotiated_ownership {
                response.activation_generation = Some(admitted_serving_generation);
            }
            let confirmation_state = start_state.clone();
            let confirmation_incarnation = request.incarnation_id.clone();
            let confirmation_session = response.session_id.clone();
            // A recovered START joins the original worker and watcher. It
            // must never re-arm an upgrade that has already been consumed.
            let mut pending_upgrade = if created {
                remote_upgrade
                    .zip(plan.as_ref())
                    .and_then(|(upgrade, plan)| {
                        upgrade
                            .for_owner(&request, plan, &user, &confirmation_session)
                            .filter(|intent| {
                                matches!(
                                    crate::transcode::TranscodeManager::processed_upgrade_gates(
                                        &intent.request,
                                        &plan.snapshot,
                                        intent.hdr10_intent,
                                    ),
                                    Ok(Some(_))
                                )
                            })
                    })
            } else {
                None
            };
            tokio::spawn(async move {
                // Ownership crosses into this cancellation-independent watcher
                // before the start task returns its response.
                let mut guard = guard;
                let mut confirmed_lease = None;
                let deadline = tokio::time::Instant::now() + REMOTE_ACTIVATION_CONFIRMATION_WINDOW;
                loop {
                    match tokio::time::timeout_at(
                        deadline,
                        confirmation_state
                            .store
                            .media_session_route_by_incarnation(&confirmation_incarnation),
                    )
                    .await
                    {
                        Ok(Ok(Some(route)))
                            if route.session_id == confirmation_session
                                && route.owner_node_id == confirmation_state.node_id
                                && route.owner_epoch == 1
                                && route.state == "active"
                                && route.publication_ready_at_ms
                                    != plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
                                && route.lease_expires_at_ms > unix_ms() =>
                        {
                            if !serving_authority.is_current(admitted_serving_generation) {
                                break;
                            }
                            processed_upgrade::register_confirmed_remote(
                                &mut pending_upgrade,
                                &route,
                                &confirmation_state.node_id,
                            );
                            if confirmed_lease.is_some_and(|lease_expires_at_ms| {
                                route.lease_expires_at_ms > lease_expires_at_ms
                            }) {
                                // Both a finite predecessor handoff and a
                                // response-published route enter owner inventory.
                                // A lease advance proves the ordinary lease loop
                                // accepted durable worker ownership; publication
                                // remains fenced until the request resolves, but
                                // the provisional START owner may now retire.
                                if let Some(guard) = guard.as_mut() {
                                    guard.disarm();
                                }
                                return;
                            }
                            confirmed_lease = Some(route.lease_expires_at_ms);
                            let remaining =
                                deadline.saturating_duration_since(tokio::time::Instant::now());
                            tokio::time::sleep(Duration::from_millis(500).min(remaining)).await;
                        }
                        Ok(Ok(Some(route)))
                            if route.session_id == confirmation_session
                                && route.owner_node_id == confirmation_state.node_id
                                && route.owner_epoch == 1
                                && route.state == "active"
                                && route.publication_ready_at_ms
                                    == plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
                                && route.lease_expires_at_ms > unix_ms()
                                && tokio::time::Instant::now() < deadline =>
                        {
                            let remaining =
                                deadline.saturating_duration_since(tokio::time::Instant::now());
                            tokio::time::sleep(Duration::from_millis(500).min(remaining)).await;
                        }
                        Ok(Ok(Some(_))) => break,
                        Ok(Ok(None)) | Ok(Err(_)) if tokio::time::Instant::now() < deadline => {
                            let remaining =
                                deadline.saturating_duration_since(tokio::time::Instant::now());
                            tokio::time::sleep(Duration::from_millis(500).min(remaining)).await;
                        }
                        Ok(Ok(None)) | Ok(Err(_)) | Err(_) => break,
                    }
                }
                // Dropping the armed guard performs exact local cleanup and
                // releases the replacement gate after an unconfirmed outcome.
            });
            Ok::<(RemoteStartResponse, bool), String>((response, created))
        }
    });
    let (response, created) = start_task
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map_err(|error| {
            if let Some((crate::transcode::CapacityRefusal::Terminal(code), _)) =
                crate::transcode::capacity_refusal(&error)
            {
                return RemoteStartError::TerminalCapacity(code);
            }
            RemoteStartError::from(if error.contains("already used") {
                StatusCode::CONFLICT
            } else if crate::transcode::is_serving_fence_error(&error)
                || crate::transcode::is_start_infrastructure_error(&error)
                || crate::transcode::is_retryable_capacity_error(&error)
            {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            })
        })?;
    let status = remote_start_success_status(&headers, created);
    let processed_header = response.processed_dv_header();
    let hdr10plus_header = response.hdr10plus_header();
    let mut output = (status, Json(response)).into_response();
    if let Some(value) =
        processed_header.and_then(|value| axum::http::HeaderValue::from_str(&value).ok())
    {
        output.headers_mut().insert("x-plurx-dv-processing", value);
    }
    if let Some(value) =
        hdr10plus_header.and_then(|value| axum::http::HeaderValue::from_str(&value).ok())
    {
        output
            .headers_mut()
            .insert(crate::media_sessions::REMOTE_START_HDR10PLUS_HEADER, value);
    }
    Ok(output)
}

pub(crate) async fn activate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = authorize(&state, &headers, ACTIVATE_PATH, &body).await {
        return status.into_response();
    }
    let Some(request) = serde_json::from_slice::<RemoteActivateRequest>(&body)
        .ok()
        .filter(|request| request.is_valid_for(&state.node_id))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    // Exact-auth validation and the owner check precede translation. The
    // target uses the same local expiry basis as its route predicate, and
    // captures this once before admission/ownership awaits can consume it.
    let activation_deadline = super::hls::activation_lease_deadline(&request.activation);
    let Some(restart_admission) = state.cluster.try_restart_admission().await else {
        return RemoteStartError::RestartDrain.into_response();
    };
    let authority = state.cluster.authority();
    if authority.admit() != Some(request.target_generation) {
        return RemoteStartError::ServingFence.into_response();
    }
    if !state
        .transcode
        .owns_session_for_owner(
            &request.activation.incarnation_id,
            &request.activation.session_id,
            1,
        )
        .await
    {
        return StatusCode::CONFLICT.into_response();
    }
    let activation = request.activation.clone();
    let activation_state = state.clone();
    let mut activation_task = tokio::spawn(async move {
        let _restart_admission = restart_admission;
        super::hls::activate_session_under_authority(
            activation_state,
            request.activation,
            None,
            authority,
            request.target_generation,
            None,
            activation_deadline,
        )
        .await
    });
    match tokio::time::timeout_at(
        activation_deadline
            .min(tokio::time::Instant::now() + crate::media_sessions::ACTIVATION_STORE_DEADLINE),
        &mut activation_task,
    )
    .await
    {
        Ok(Ok(Ok(_))) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(Err(error))) => {
            let confirmation_deadline = activation_deadline.min(
                tokio::time::Instant::now() + crate::media_sessions::ACTIVATION_STORE_DEADLINE,
            );
            if super::hls::wait_for_confirmed_activation(&state, &activation, confirmation_deadline)
                .await
                .is_some()
            {
                StatusCode::ACCEPTED.into_response()
            } else {
                error.into_response()
            }
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "target-owned media activation task failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(_) => {
            tokio::spawn(async move {
                match activation_task.await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(
                            ?error,
                            "detached target-owned media activation was rejected"
                        );
                    }
                    Err(error) => {
                        tracing::error!(%error, "detached target-owned media activation task failed");
                    }
                }
            });
            StatusCode::ACCEPTED.into_response()
        }
    }
}

/// Prime an unpublished successor on the owner named by its durable row.
///
/// This is deliberately separate from remote START. START allocates first and
/// waits for an activation; preparation must do the inverse: the predecessor
/// owner reserves admission and the exact successor identity before a peer is
/// allowed to allocate media resources.
pub(crate) async fn prepare(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = authorize(&state, &headers, PREPARE_PATH, &body).await {
        return status.into_response();
    }
    prepare_authorized(state, body).await
}

/// Exact peer authentication stays at ingress; this owner operation rechecks
/// the reserved durable route and seals private capture before its 204 receipt.
pub(crate) async fn prepare_authorized(state: AppState, body: Bytes) -> Response {
    let Some(request) = serde_json::from_slice::<RemotePrepareRequest>(&body)
        .ok()
        .filter(RemotePrepareRequest::is_valid)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(user_id) = request.principal.local_user_id() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let route = match state
        .store
        .media_session_route_by_incarnation(&request.incarnation_id)
        .await
    {
        Ok(Some(route))
            if route.incarnation_id == request.incarnation_id
                && route.session_id == request.session_id
                && route.principal == request.principal
                && route.owner_node_id == state.node_id
                && route.owner_epoch == request.expected_owner_epoch
                && route.state == "active"
                && route.publication_ready_at_ms
                    == plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
                && route.lease_expires_at_ms > unix_ms() =>
        {
            route
        }
        Ok(_) => return StatusCode::CONFLICT.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let Some(recipe) = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json)
        .ok()
        .filter(RemoteStartRequest::is_valid)
        .filter(|recipe| {
            recipe.incarnation_id == request.incarnation_id
                && recipe.principal == request.principal
                && recipe.request.request_id.as_deref() == Some(request.incarnation_id.as_str())
        })
    else {
        return StatusCode::CONFLICT.into_response();
    };
    let deadline_ms = route.lease_expires_at_ms.saturating_sub(unix_ms()).max(0) as u64;
    let deadline = tokio::time::Instant::now()
        + Duration::from_millis(deadline_ms).min(Duration::from_secs(45));
    if recipe.request.presentation == crate::transcode::Presentation::Live {
        return if super::hls::prime_live_prepared_session(
            &state,
            &recipe,
            &request.session_id,
            &route.recovery_epoch,
            request.expected_owner_epoch,
            deadline,
        )
        .await
        {
            StatusCode::NO_CONTENT.into_response()
        } else {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        };
    }
    let Some(_restart_admission) = state.cluster.try_restart_admission().await else {
        return RemoteStartError::RestartDrain.into_response();
    };
    let authority = state.cluster.authority();
    let Some(admitted_generation) = authority.admit() else {
        return RemoteStartError::ServingFence.into_response();
    };
    let adoption = loop {
        if !authority.is_current(admitted_generation) || tokio::time::Instant::now() >= deadline {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if let Some(adoption) = state.transcode.session_adoption_token(&request.session_id) {
            break adoption;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let owner = crate::transcode::PreparedVodOwner {
        node_id: state.node_id.clone(),
        source_authority: Some(std::sync::Arc::new(state.clone())),
    };
    // Dropping this handler (the predecessor gave up) cancels the prime.
    let mut prime = state.transcode.spawn_vod_prepare_first(
        route.recipe_json.clone(),
        request.session_id.clone(),
        user_id,
        owner,
        adoption,
        request.expected_predecessor_owner_epoch,
        deadline.into(),
    );
    if prime.join().await && authority.is_current(admitted_generation) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}

pub(crate) async fn abort(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, StatusCode> {
    authorize(&state, &headers, ABORT_PATH, &body).await?;
    let request = serde_json::from_slice::<RemoteAbortRequest>(&body)
        .ok()
        .filter(remote_abort_request_is_valid)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let deadline = tokio::time::Instant::now() + REMOTE_ABORT_WAIT;
    let permit = tokio::time::timeout_at(deadline, remote_abort_slots().acquire_owned())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let settlement = tokio::spawn(async move {
        let _permit = permit;
        settle_remote_abort(state, request).await
    });
    match tokio::time::timeout_at(deadline, settlement).await {
        Ok(Ok(true)) => Ok(StatusCode::NO_CONTENT),
        Ok(Ok(false)) => Err(StatusCode::SERVICE_UNAVAILABLE),
        Ok(Err(error)) => {
            tracing::warn!(%error, "remote exact-abort settlement task failed");
            Err(StatusCode::SERVICE_UNAVAILABLE)
        }
        // The exact cleanup and its bounded slot survive transport/request
        // cancellation; an idempotent retry may join it through the actor.
        Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

fn remote_abort_request_is_valid(request: &RemoteAbortRequest) -> bool {
    request.is_valid()
}

fn remote_abort_slots() -> std::sync::Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    std::sync::Arc::clone(
        SLOTS.get_or_init(|| {
            std::sync::Arc::new(tokio::sync::Semaphore::new(REMOTE_ABORT_CAPACITY))
        }),
    )
}

pub(super) async fn settle_remote_abort(state: AppState, request: RemoteAbortRequest) -> bool {
    let reason = remote_abort_reason(&request);
    let terminal = crate::vodserve::Terminal::from_control_reason(reason);
    if let Some(terminal) = terminal {
        let exact_terminal_owner = state
            .store
            .media_session_route_by_incarnation(&request.incarnation_id)
            .await
            .ok()
            .flatten()
            .filter(|route| {
                route.incarnation_id == request.incarnation_id
                    && route.session_id == request.session_id
                    && route.owner_node_id == state.node_id
                    && route.owner_epoch == request.expected_owner_epoch
                    && route.state == "ended"
            });
        let Some(exact_terminal_owner) = exact_terminal_owner else {
            return false;
        };
        let terminal = crate::vodserve::Terminal::from_durable_reason(
            exact_terminal_owner.terminal_reason.as_deref(),
        )
        .unwrap_or(terminal);
        let reason = terminal.control_reason();
        let Some(initial_release) = state
            .media_sessions
            .complete_release_with_route(exact_terminal_owner.clone())
            .await
        else {
            return false;
        };
        processed_upgrade::cancel_for_session(&request.session_id);
        state
            .transcode
            .begin_session_terminal(&request.session_id, terminal, reason)
            .await;
        let durable_release = if initial_release.terminal_projection_complete() {
            initial_release
        } else {
            let Some(projected) = state
                .media_sessions
                .complete_terminal_projection(
                    &exact_terminal_owner,
                    plurx_core::domain::MediaSessionProjectionCompletion::PredecessorAcknowledged,
                )
                .await
                .filter(|proof| proof.terminal_projection_complete())
            else {
                return false;
            };
            projected
        };
        state
            .transcode
            // The exact owner/epoch Store row was verified terminal above;
            // fresh requests cannot re-enter through this process-local gate.
            .complete_session_release_durable(&durable_release);
        return true;
    }
    if request.expected_owner_epoch > 0 {
        state
            .transcode
            .stop_session_for_owner(
                &request.incarnation_id,
                &request.session_id,
                request.expected_owner_epoch,
                reason,
            )
            .await
            || (request.expected_owner_epoch == 1
                && state
                    .transcode
                    .stop_vod_session_for_request(
                        &request.incarnation_id,
                        &request.session_id,
                        reason,
                    )
                    .await)
    } else {
        // Wire-legacy peers predate takeover and can only own epoch 1.
        state
            .transcode
            .stop_session_for_request(&request.incarnation_id, &request.session_id, reason)
            .await
    }
}

fn remote_abort_reason(request: &RemoteAbortRequest) -> &'static str {
    match request.reason.as_deref() {
        None | Some("cluster start aborted") => "cluster start aborted",
        Some(reason) if crate::vodserve::Terminal::from_control_reason(reason).is_some() => {
            crate::vodserve::Terminal::from_control_reason(reason)
                .expect("guarded terminal control reason")
                .control_reason()
        }
        // Deserialization is filtered through `remote_abort_request_is_valid`
        // before settlement. Keep this helper total so a future internal caller
        // still cannot smuggle request-owned text into the actor.
        Some(_) => "cluster start aborted",
    }
}

pub(crate) async fn relay(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(request) = serde_json::from_slice::<RelayRequest>(&body)
        .ok()
        .filter(RelayRequest::is_valid)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if request.resource.is_read() {
        return relay_read(&state, &headers, &body, request).await;
    }
    if let Err(status) = authorize(&state, &headers, RELAY_PATH, &body).await {
        return status.into_response();
    }
    let Some(request_deadline) = relay_deadline(&request) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    relay_authorized(&state, request, request_deadline).await
}

/// A read is authorized in two halves around the hold for this node's own
/// loss of quorum. The sender's proof needs no quorum and comes first, so that
/// only a peer can wait here. That the peer is still a member is a quorum
/// read, which this node cannot make until it is back.
async fn relay_read(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    request: RelayRequest,
) -> Response {
    let Some(auth) = exact_auth_from_headers(headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let authentication = state.cluster.authentication();
    let Ok(Some(peer)) = authentication
        .admit_read_request(&auth, "POST", RELAY_PATH, body)
        .await
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(request_deadline) = relay_deadline(&request) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if let Err(response) = hold_relayed_read(state, request_deadline).await {
        return response;
    }
    let confirmed = tokio::time::timeout_at(
        tokio::time::Instant::from_std(request_deadline),
        authentication.confirm_read_peer(peer),
    )
    .await;
    match confirmed {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return StatusCode::UNAUTHORIZED.into_response(),
        // A read that failed or ran out of time says nothing about the
        // sender. This node cannot prove its authority, so it answers as it
        // does while fenced, which a player retries.
        Ok(Err(_)) | Err(_) => return super::hls::serving_fenced_error().into_response(),
    }
    relay_authorized(state, request, request_deadline).await
}

fn relay_deadline(request: &RelayRequest) -> Option<std::time::Instant> {
    let now = tokio::time::Instant::now().into_std();
    Some(now + request.owner_budget_at(unix_ms())?)
}

async fn hold_relayed_read(
    state: &AppState,
    request_deadline: std::time::Instant,
) -> Result<(), Response> {
    super::hls::fence::hold_for_outage_resolution(state, Some(request_deadline)).await;
    if !state.cluster.authority().state().ready {
        return Err(super::hls::serving_fenced_error().into_response());
    }
    if tokio::time::Instant::now().into_std() >= request_deadline {
        return Err(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    Ok(())
}

async fn relay_authorized(
    state: &AppState,
    mut request: RelayRequest,
    request_deadline: std::time::Instant,
) -> Response {
    // There is no relay capability/version negotiation yet. A legacy sender
    // can supply Range without the newer If-Range proof, so the receiver must
    // independently downgrade every unversioned relay to a full response.
    // Exact authentication was checked against the original wire body above.
    request = sanitize_unversioned_relay(request);
    let media_resource =
        request.resource.is_read() && !matches!(request.resource, RelayResource::Status);
    let resolution = if media_resource {
        state
            .media_sessions
            .authoritative_media_route_resolution_before(
                &request.session_id,
                &state.node_id,
                request_deadline,
            )
            .await
    } else {
        state
            .media_sessions
            .authoritative_route_resolution_before(
                &request.session_id,
                &state.node_id,
                request_deadline,
            )
            .await
    };
    let route = match resolution {
        Ok(DurableRouteResolution::ActiveLocal(route)) => route,
        Ok(DurableRouteResolution::Terminal(route))
            if matches!(&request.resource, RelayResource::Delete)
                && route.owner_node_id == state.node_id =>
        {
            route
        }
        Ok(DurableRouteResolution::Terminal(_)) => return StatusCode::GONE.into_response(),
        Ok(DurableRouteResolution::Absent) => return StatusCode::NOT_FOUND.into_response(),
        Ok(DurableRouteResolution::OwnerTransition(_)) => {
            return StatusCode::CONFLICT.into_response()
        }
        Ok(DurableRouteResolution::ActiveRemote(_)) => return StatusCode::CONFLICT.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if matches!(&request.resource, RelayResource::Delete) && route.state != "active" {
        state
            .media_sessions
            .cache_terminal_route(route.clone())
            .await;
    }
    if let Some(status) = post_classification_route_rejection(&request.resource, &route, unix_ms())
    {
        return status.into_response();
    }
    super::hls::relay_local(state, request, request_deadline).await
}

fn sanitize_unversioned_relay(mut request: RelayRequest) -> RelayRequest {
    request.headers = request.headers.for_unversioned_peer();
    request
}

fn post_classification_route_rejection(
    resource: &RelayResource,
    route: &plurx_core::domain::MediaSessionRoute,
    now_unix_ms: i64,
) -> Option<StatusCode> {
    if matches!(resource, RelayResource::Delete) {
        return None;
    }
    if route.state != "active" {
        return Some(StatusCode::GONE);
    }
    // An active row whose lease crossed its boundary after the authoritative
    // classification is still a takeover/settlement transition, never a
    // durable terminal fact. 409 makes ingress reclassify.
    (route.lease_expires_at_ms <= now_unix_ms).then_some(StatusCode::CONFLICT)
}

/// Cancellation discovery and mutation use the same exact-write peer auth as
/// ordinary control, in a separate envelope unknown to legacy parsers.
pub(crate) async fn quality_control(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = authorize(&state, &headers, super::hls::QUALITY_CONTROL_PATH, &body).await
    {
        return status.into_response();
    }
    let Ok(request) = serde_json::from_slice::<super::hls::QualityControlRelayRequest>(&body)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !request.request.valid() || request.expected_owner_node_id != state.node_id {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(budget) =
        crate::playback_control::inherited_exchange_budget(request.deadline_unix_ms, unix_ms())
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match tokio::time::timeout(
        budget,
        super::hls::quality_control_routed(
            &state,
            &request.session_id,
            request.request,
            Some(&request.expected_owner_node_id),
            request.deadline_unix_ms,
        ),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Exact-write-authenticated control relay. The envelope repeats the durable
/// owner tuple so a delayed peer request cannot mutate whichever owner happens
/// to hold the public session id when it arrives.
pub(crate) async fn control(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(request) =
        serde_json::from_slice::<crate::playback_control::ControlRelayRequest>(&body)
            .ok()
            .filter(crate::playback_control::ControlRelayRequest::is_valid)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let generation = request.generation.clone();
    let owner_epoch = u64::try_from(request.expected_owner_epoch).ok();
    let Some(budget) = crate::playback_control::inherited_exchange_budget(
        request.deadline_unix_ms,
        crate::media_sessions::unix_ms(),
    ) else {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
        return super::hls::control_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "control_unavailable",
            "the relayed control exchange arrived after its ingress deadline",
            Some(generation),
            owner_epoch,
            Some(500),
            None,
        );
    };
    match tokio::time::timeout(budget, control_inner(state, headers, body, request)).await {
        Ok(response) => response,
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            super::hls::control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the owner exceeded the inherited control deadline",
                Some(generation),
                owner_epoch,
                Some(500),
                None,
            )
        }
    }
}

async fn control_inner(
    state: AppState,
    headers: HeaderMap,
    body: Bytes,
    request: crate::playback_control::ControlRelayRequest,
) -> Response {
    if let Err(status) = authorize(&state, &headers, CONTROL_PATH, &body).await {
        return status.into_response();
    }
    control_authorized(state, request).await
}

/// The owner side of a relayed control exchange, after the peer signature has
/// been proved.
///
/// Split from the signature check so the refusals below can be driven by a
/// test. Signing an internal request needs a live replicated membership — a
/// hiqlite client — which no unit fixture has, so before this split the whole
/// body was unreachable from `cargo test` and a mutation reverting any of its
/// gates survived the suite. The one line this leaves untested is the
/// `authorize` call itself, which is proved by the router's own auth tests.
pub(crate) async fn control_authorized(
    state: AppState,
    request: crate::playback_control::ControlRelayRequest,
) -> Response {
    let route = match crate::media_sessions::read_media_session_route(
        &*state.store,
        crate::media_sessions::RouteReadSite::Verdict,
        &request.session_id,
    )
    .await
    {
        Ok(Some(route)) => route,
        Ok(None) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return super::hls::control_error(
                StatusCode::NOT_FOUND,
                "session_gone",
                "no durable media session has this capability",
                None,
                None,
                None,
                None,
            );
        }
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return super::hls::control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the durable media route is temporarily unavailable",
                None,
                None,
                Some(500),
                None,
            );
        }
    };
    let owner_epoch = u64::try_from(route.owner_epoch).ok();
    if route.owner_node_id != state.node_id
        || route.owner_node_id != request.expected_owner_node_id
        || route.owner_epoch != request.expected_owner_epoch
    {
        crate::playback_control::record(crate::playback_control::MetricOutcome::OwnerChanged);
        return super::hls::control_error(
            StatusCode::CONFLICT,
            "owner_changed",
            "the durable media owner changed before the relayed control arrived",
            Some(route.incarnation_id),
            owner_epoch,
            None,
            None,
        );
    }
    if route.incarnation_id != request.generation {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Stale);
        return super::hls::control_error(
            StatusCode::CONFLICT,
            "stale_control",
            "the durable media generation changed before the relayed control arrived",
            Some(route.incarnation_id),
            owner_epoch,
            None,
            None,
        );
    }
    match super::hls::terminal_ack_replay(
        &state,
        &route,
        &request.control,
        request.deadline_unix_ms,
    )
    .await
    {
        Ok(Some(replay)) => return super::hls::terminal_ack_response(replay),
        Ok(None) => {}
        Err(()) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return super::hls::control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the terminal control acknowledgement is temporarily unavailable",
                Some(route.incarnation_id.clone()),
                owner_epoch,
                Some(500),
                None,
            );
        }
    }
    match super::hls::preparation_ack_replay(
        &state,
        &route,
        &request.control,
        request.deadline_unix_ms,
    )
    .await
    {
        Ok(Some(replay)) => return super::hls::terminal_ack_response(replay),
        Ok(None) => {}
        Err(()) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return super::hls::control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the preparation acknowledgement replay is temporarily unavailable",
                Some(route.incarnation_id.clone()),
                owner_epoch,
                Some(500),
                None,
            );
        }
    }
    if let Err(retry_after_ms) = state.media_sessions.admit_control(&request.session_id) {
        crate::playback_control::record(crate::playback_control::MetricOutcome::RateLimited);
        return super::hls::control_error(
            StatusCode::TOO_MANY_REQUESTS,
            "control_rate_limited",
            "the owner control budget is exhausted",
            None,
            None,
            Some(retry_after_ms),
            None,
        );
    }
    if route.state != "active" {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
        return super::hls::control_error(
            StatusCode::GONE,
            "session_ended",
            "this media session has ended or been superseded",
            Some(route.incarnation_id),
            owner_epoch,
            None,
            None,
        );
    }
    // The owner side of the relay. This returns before `control_local` ever
    // reaches `verify_authority`, so it has to classify rather than assume, or
    // the same binary answers one route two ways depending on which node the
    // client happened to reach. Condition and answer both live in the shared
    // function; this site owns no part of the decision.
    if let Some(refusal) =
        super::hls::control_exchange_refusal(state.store.as_ref(), &route, owner_epoch).await
    {
        return refusal;
    }
    super::hls::control_local(&state, &route, request.control, request.deadline_unix_ms).await
}

pub(crate) async fn quality_schedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = authorize(&state, &headers, super::hls::QUALITY_SCHEDULE_PATH, &body).await
    {
        return status.into_response();
    }
    let Ok(request) = serde_json::from_slice::<super::hls::QualityScheduleRelayRequest>(&body)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !request.request.valid() || request.expected_owner_node_id != state.node_id {
        return StatusCode::BAD_REQUEST.into_response();
    }
    super::hls::quality_schedule_admitted(
        state,
        request.session_id,
        request.request,
        Some(request.expected_owner_node_id),
        request.deadline_unix_ms,
    )
    .await
}

pub(crate) async fn retain_output(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = authorize(&state, &headers, super::hls::RETAIN_OUTPUT_PATH, &body).await {
        return status.into_response();
    }
    let Ok(request) = serde_json::from_slice::<super::hls::RetainOutputRelayRequest>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    super::hls::retain_output_relayed(&state, request).await
}

#[cfg(test)]
pub(crate) fn output_capture_test_state() -> AppState {
    super::tests::test_app_with_state().1
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) use tests::advance_claim;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn adaptive_rpc_original_wire_aliases_hold_paid_root_and_full_pool_refuses_before_dispatch(
    ) {
        use http_body_util::BodyExt;
        use plurx_core::adaptive_resources::runtime::attempt_root;
        let session_id = uuid::Uuid::new_v4();
        let cases = [
            serde_json::json!({ "version": crate::media_sessions::ADAPTIVE_CAUSAL_PREPARE_VERSION,
                "nonce": uuid::Uuid::new_v4(), "attempt_id": uuid::Uuid::new_v4(),
                "worker_instance_id": uuid::Uuid::new_v4(), "serving_generation": 7 }),
            serde_json::json!({ "version": crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
                "session_id": session_id, "duration_ms": 1234 }),
        ];
        for expected in cases {
            let (_dir, runtime, mut root, client) = attempt_root::bookkeeping_fixture().await;
            let before = runtime.accounting().expect("actual paid root").used;
            let reply = AdaptiveRpcReply::admit(|| {
                client.reserve_reply().map_err(|error| format!("{error:?}"))
            })
            .unwrap_or_else(|_| panic!("independent custody before protocol dispatch"));
            let response = reply.json(StatusCode::OK, expected.clone());
            assert_eq!(response.status(), StatusCode::OK);
            let body = response
                .into_body()
                .collect()
                .await
                .expect("actual axum body")
                .to_bytes();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).expect("same protocol wire"),
                expected
            );
            let alias = body.slice(1..4);
            drop(body);
            let others: Vec<_> = (1..64)
                .map(|_| {
                    client
                        .reserve_reply()
                        .expect("other independent response records")
                })
                .collect();
            let dispatched = std::cell::Cell::new(false);
            let refusal = AdaptiveRpcReply::admit(|| {
                client.reserve_reply().map_err(|error| format!("{error:?}"))
            })
            .map(|funding| {
                dispatched.set(true);
                funding.json(
                    StatusCode::OK,
                    serde_json::json!({"unexpected": "dispatch"}),
                )
            });
            assert!(refusal.is_err());
            assert!(
                !dispatched.get(),
                "full original response pool refuses before the side-effect dispatcher can execute"
            );
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert!(
                client.reserve_reply().is_err(),
                "transport slice still owns the actual original backing"
            );
            assert_eq!(
                runtime.accounting().expect("same original charge").used,
                before
            );
            drop((others, client));
            assert!(
                root.shutdown(Instant::now() + Duration::from_millis(120))
                    .await
                    .is_err(),
                "root cannot release while actual dynamic RPC wire backing survives"
            );
            drop(alias);
            root.shutdown(Instant::now() + Duration::from_secs(1))
                .await
                .expect("same original root resumes and closes after final backing destruction");
            assert!(runtime
                .accounting()
                .expect("actual support released")
                .attempt_support
                .is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn adaptive_rpc_refusal_body_preserves_code_and_original_transport_custody() {
        use http_body_util::BodyExt;
        use plurx_core::adaptive_resources::runtime::attempt_root;
        let (_dir, _runtime, mut root, client) = attempt_root::bookkeeping_fixture().await;
        let reply = AdaptiveRpcReply::admit(|| {
            client.reserve_reply().map_err(|error| format!("{error:?}"))
        })
        .unwrap_or_else(|_| panic!("original RPC error custody"));
        let response = reply.error(super::super::error::ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "adaptive_trial_refused",
            "same original diagnostic",
        ));
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("actual funded error body")
            .to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)
                .expect("same existing wire contract"),
            serde_json::json!({"code": "adaptive_trial_refused", "message": "same original diagnostic"})
        );
        drop(client);
        assert!(
            root.shutdown(Instant::now() + Duration::from_millis(120))
                .await
                .is_err(),
            "error transport output retains actual original storage"
        );
        drop(body);
        root.shutdown(Instant::now() + Duration::from_secs(1))
            .await
            .expect("original error backing actually destroyed");
    }

    /// Every refusal before registration leaves the worker with no owner to
    /// clean up: it is draining, it restarted since its quote, or it lost its
    /// serving authority since then.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_draining_restarted_or_fenced_worker_registers_no_adaptive_attempt() {
        use crate::media_sessions::{
            test_support::adaptive_prepare_fixture, AdaptiveAttemptPrepareControlV2,
            ADAPTIVE_CAUSAL_PREPARE_VERSION,
        };
        use http_body_util::BodyExt;
        use plurx_core::adaptive_resources::runtime::attempt_root;

        let (_dir, runtime, mut root, client) = attempt_root::bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let generation = state.cluster.authority().admit().expect("serving worker");
        let register = async |worker: uuid::Uuid, generation: u64| {
            let mut prepare = adaptive_prepare_fixture(state.node_id.clone());
            prepare.claim.worker_instance_id = worker;
            prepare.claim.serving_generation = generation;
            assert!(prepare.is_valid());
            let attempt = prepare.claim.key.attempt_id;
            let funding = AdaptiveRpcReply::admit(|| {
                client.reserve_reply().map_err(|error| format!("{error:?}"))
            })
            .unwrap_or_else(|_| panic!("reply custody"));
            let response = adaptive_attempt_causal_prepare(
                &state,
                AdaptiveAttemptPrepareControlV2::Register {
                    version: ADAPTIVE_CAUSAL_PREPARE_VERSION,
                    prepare,
                },
                funding,
            )
            .await;
            assert_eq!(
                state.transcode.adaptive_attempt_local_status(attempt).await,
                "not_registered"
            );
            let status = response.status();
            let body = response
                .into_body()
                .collect()
                .await
                .expect("refusal body")
                .to_bytes();
            (status, body)
        };
        let owner = runtime.owner().owner_id;
        assert_eq!(
            register(uuid::Uuid::new_v4(), generation).await.0,
            StatusCode::CONFLICT,
            "a restarted worker is a different owner"
        );
        assert_eq!(
            register(owner, generation + 1).await.0,
            StatusCode::CONFLICT,
            "the quoted serving generation is no longer held"
        );
        let expiry = u64::try_from(unix_ms()).expect("clock") + 60_000;
        let token = state
            .cluster
            .operations()
            .prepare_restart_fence(expiry)
            .await
            .expect("restart drain");
        let (status, body) = register(owner, generation).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, crate::serving_fence::RESTART_DRAIN_JSON.as_bytes());
        state
            .cluster
            .operations()
            .cancel_outage_fence(token, 0)
            .await;
        drop(client);
        root.shutdown(Instant::now() + Duration::from_secs(1))
            .await
            .expect("no attempt retains the root");
    }

    /// A create's committed Claim on this node for the given instance.
    #[cfg(target_os = "linux")]
    async fn claimed_prepare(
        state: &AppState,
        worker: uuid::Uuid,
        generation: u64,
    ) -> crate::media_sessions::AdaptiveAttemptPrepareV1 {
        claimed_prepare_before(state, worker, generation, 0).await
    }

    /// The same, committed `age_ms` ago by its own clock and deadline.
    #[cfg(target_os = "linux")]
    async fn claimed_prepare_before(
        state: &AppState,
        worker: uuid::Uuid,
        generation: u64,
        age_ms: i64,
    ) -> crate::media_sessions::AdaptiveAttemptPrepareV1 {
        use plurx_core::store::adaptive_resource_attempts::AttemptMutation;
        let user = state
            .store
            .create_user(
                &format!("ownerless-{}", uuid::Uuid::new_v4()),
                "unused-fixture-hash",
                false,
            )
            .await
            .expect("local user");
        let mut prepare = crate::media_sessions::test_support::adaptive_prepare_fixture_for_user(
            state.node_id.clone(),
            user.id,
        );
        prepare.claim.worker_instance_id = worker;
        prepare.claim.serving_generation = generation;
        prepare.claim.context.now_ms -= age_ms;
        prepare.claim.binding.original_deadline_ms -= age_ms;
        assert!(prepare.is_valid());
        let claim = &prepare.claim;
        assert!(matches!(
            state
                .store
                .claim_media_session_request(
                    &claim.binding.principal,
                    &claim.binding.key.request_id,
                    &claim.binding.request_fingerprint,
                    &claim.binding.playback_id,
                    &claim.binding.key.request_incarnation_id.to_string(),
                    claim.context.now_ms,
                    claim.binding.original_deadline_ms,
                )
                .await
                .expect("root request"),
            plurx_core::domain::MediaSessionRequestClaim::Acquired { .. }
        ));
        assert!(matches!(
            state
                .store
                .claim_adaptive_attempt(claim)
                .await
                .expect("durable Claim"),
            AttemptMutation::Applied(_)
        ));
        prepare
    }

    #[cfg(target_os = "linux")]
    async fn attempt_phase(
        state: &AppState,
        claim: &plurx_core::store::adaptive_resource_attempts::AttemptClaim,
    ) -> plurx_core::store::adaptive_resource_attempts::AttemptPhase {
        state
            .store
            .adaptive_request_status(&claim.binding.key, &claim.binding.principal)
            .await
            .expect("attempt status")
            .expect("durable request")
            .attempts[0]
            .phase
    }

    #[cfg(target_os = "linux")]
    async fn register_status(
        state: &AppState,
        client: &plurx_core::adaptive_resources::runtime::attempt_root::AttemptRootClient,
        prepare: crate::media_sessions::AdaptiveAttemptPrepareV1,
    ) -> StatusCode {
        let funding = AdaptiveRpcReply::admit(|| {
            client.reserve_reply().map_err(|error| format!("{error:?}"))
        })
        .unwrap_or_else(|_| panic!("reply custody"));
        adaptive_attempt_causal_prepare(
            state,
            crate::media_sessions::AdaptiveAttemptPrepareControlV2::Register {
                version: crate::media_sessions::ADAPTIVE_CAUSAL_PREPARE_VERSION,
                prepare,
            },
            funding,
        )
        .await
        .status()
    }

    /// The refusal closes the Claim that no owner will ever hold, and the same
    /// Register stays refused once the worker serves again.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_register_refused_by_a_drain_is_closed_and_its_replay_stays_refused() {
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::AttemptPhase;
        let (_dir, runtime, _root, client) = attempt_root::bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let generation = state.cluster.authority().admit().expect("serving worker");
        let prepare = claimed_prepare(&state, runtime.owner().owner_id, generation).await;
        let token = state
            .cluster
            .operations()
            .prepare_restart_fence(u64::try_from(unix_ms()).expect("clock") + 60_000)
            .await
            .expect("restart drain");
        assert_eq!(
            register_status(&state, &client, prepare.clone()).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            attempt_phase(&state, &prepare.claim).await,
            AttemptPhase::Closed
        );
        state
            .cluster
            .operations()
            .cancel_outage_fence(token, 0)
            .await;
        assert_eq!(
            register_status(&state, &client, prepare.clone()).await,
            StatusCode::PRECONDITION_REQUIRED
        );
        assert_eq!(
            state
                .transcode
                .adaptive_attempt_local_status(prepare.claim.key.attempt_id)
                .await,
            "not_registered"
        );
    }

    /// A Register quoted by an earlier instance or an earlier serving
    /// generation is closed too, unless that instance's children may survive.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_register_for_an_earlier_instance_or_generation_is_closed_when_proven() {
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::AttemptPhase;
        let (_dir, runtime, _root, client, earlier) =
            attempt_root::restarted_bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let generation = state.cluster.authority().admit().expect("serving worker");
        for (instance, generation, expected) in [
            (earlier.rebooted, generation, AttemptPhase::Closed),
            (earlier.replaced, generation, AttemptPhase::Closed),
            (
                runtime.owner().owner_id,
                generation + 1,
                AttemptPhase::Closed,
            ),
            (earlier.crashed, generation, AttemptPhase::Provisional),
            (uuid::Uuid::new_v4(), generation, AttemptPhase::Provisional),
        ] {
            let prepare = claimed_prepare(&state, instance, generation).await;
            assert_eq!(
                register_status(&state, &client, prepare.clone()).await,
                StatusCode::CONFLICT
            );
            assert_eq!(attempt_phase(&state, &prepare.claim).await, expected);
        }
    }

    /// The origin's own Fence is the one applied, so its later replay of that
    /// Fence is recognised.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_cancel_without_an_owner_closes_the_attempt() {
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::{
            AttemptFence, AttemptMutation, AttemptPhase, MutationContext,
        };
        let (_dir, runtime, _root, _client) = attempt_root::bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let claim = claimed_prepare(&state, runtime.owner().owner_id, 1)
            .await
            .claim;
        let fence = AttemptFence {
            context: MutationContext {
                operation_id: uuid::Uuid::new_v4(),
                expected_request_sequence: 1,
                expected_attempt_sequence: 1,
                now_ms: unix_ms(),
            },
            binding: claim.binding.clone(),
            key: claim.key.clone(),
            cancel_request: false,
        };
        assert!(state
            .transcode
            .begin_adaptive_cancel(fence.clone())
            .is_err());
        assert_eq!(close_cancelled_ownerless(&state, &fence).await, Ok(true));
        assert_eq!(attempt_phase(&state, &claim).await, AttemptPhase::Closed);
        assert!(matches!(
            state
                .store
                .fence_adaptive_attempt(&fence)
                .await
                .expect("origin replay"),
            AttemptMutation::Replay(_)
        ));
        assert_eq!(
            close_cancelled_ownerless(&state, &fence).await,
            Ok(true),
            "a repeated Cancel is settled already"
        );
    }

    /// The status is all that the origin has to go on: it retries elsewhere,
    /// holds, or asks again.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_ownerless_cancel_answers_closed_held_or_unknown() {
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::{
            AttemptClaim, AttemptFence, AttemptPhase, MutationContext,
        };
        let (_dir, runtime, _root, _client, earlier) =
            attempt_root::restarted_bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let cancel = |claim: &AttemptClaim| AttemptFence {
            context: MutationContext {
                operation_id: uuid::Uuid::new_v4(),
                expected_request_sequence: 1,
                expected_attempt_sequence: 1,
                now_ms: unix_ms(),
            },
            binding: claim.binding.clone(),
            key: claim.key.clone(),
            cancel_request: false,
        };
        for (instance, status, expected) in [
            (
                runtime.owner().owner_id,
                StatusCode::ACCEPTED,
                AttemptPhase::Closed,
            ),
            (
                earlier.crashed,
                StatusCode::CONFLICT,
                AttemptPhase::Provisional,
            ),
        ] {
            let claim = claimed_prepare(&state, instance, 1).await.claim;
            assert_eq!(
                settle_adaptive_cancel(&state, cancel(&claim))
                    .await
                    .status(),
                status
            );
            assert_eq!(attempt_phase(&state, &claim).await, expected);
        }
        let unclaimed = crate::media_sessions::test_support::adaptive_prepare_fixture_for_user(
            state.node_id.clone(),
            1,
        )
        .claim;
        assert_eq!(
            settle_adaptive_cancel(&state, cancel(&unclaimed))
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "without a durable request the outcome is unknown"
        );
    }

    /// Take a committed Claim as far as its worker's own Store steps would, at
    /// the Claim's own time.
    #[cfg(target_os = "linux")]
    pub(crate) async fn advance_claim(
        state: &AppState,
        claim: &plurx_core::store::adaptive_resource_attempts::AttemptClaim,
        winner: bool,
        adopted: bool,
    ) {
        use plurx_core::store::adaptive_resource_attempts::{
            selected_recipe_digest, AdaptiveAdoption, AttemptAdoption, AttemptMutation,
            MutationContext, PreparedAttempt, WinnerSelection, WorkerBinding,
        };
        let context = |sequence: i64| MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: sequence,
            expected_attempt_sequence: sequence,
            now_ms: claim.context.now_ms,
        };
        let worker = WorkerBinding {
            node_id: claim.key.worker_node_id.clone(),
            worker_instance_id: claim.worker_instance_id,
            serving_generation: claim.serving_generation,
            planning_generation: claim.binding.planning_generation,
            planning_source_digest: claim.binding.planning_source_digest.clone(),
            selected_recipe_digest: selected_recipe_digest("{}").expect("recipe"),
            prepared_handle_digest: "f".repeat(64),
            held_source_version: None,
            output_digest: "0".repeat(64),
            prepared_expires_at_ms: claim.binding.original_deadline_ms - 1,
        };
        assert!(matches!(
            state
                .store
                .record_adaptive_prepared(&PreparedAttempt {
                    context: context(1),
                    binding: claim.binding.clone(),
                    key: claim.key.clone(),
                    worker: worker.clone(),
                })
                .await
                .expect("Prepared"),
            AttemptMutation::Applied(_)
        ));
        if !winner {
            return;
        }
        assert!(matches!(
            state
                .store
                .select_adaptive_winner(&WinnerSelection {
                    context: context(2),
                    binding: claim.binding.clone(),
                    key: claim.key.clone(),
                    worker: worker.clone(),
                })
                .await
                .expect("Winner"),
            AttemptMutation::Applied(_)
        ));
        if !adopted {
            return;
        }
        let context = context(3);
        let activation = plurx_core::domain::MediaSessionActivation {
            incarnation_id: claim.key.route_incarnation_id.to_string(),
            session_id: claim.key.session_id.to_string(),
            principal: claim.binding.principal.clone(),
            playback_id: claim.binding.playback_id.clone(),
            recovery_epoch: claim.binding.recovery_epoch.to_string(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(claim.binding.key.request_id.clone()),
            request_fingerprint: claim.binding.request_fingerprint.clone(),
            owner_node_id: claim.key.worker_node_id.clone(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: context.now_ms,
            lease_expires_at_ms: claim.binding.original_deadline_ms,
            expected_desired_revision: None,
        };
        assert!(matches!(
            state
                .store
                .adopt_adaptive_winner(&AdaptiveAdoption {
                    context,
                    binding: claim.binding.clone(),
                    key: claim.key.clone(),
                    worker,
                    activation,
                })
                .await
                .expect("Adopt"),
            AttemptAdoption::Applied(_)
        ));
    }

    /// Only a Claim can lack an owner while its process lives. What a proven
    /// dead process won closes too, but what it adopted only after the route's
    /// End. A live owner settles its own adopted attempt.
    ///
    /// The rows are ten minutes old. Maintenance and the sweeps then run on the
    /// actual clock, as they do in the daemon.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_sweep_keeps_live_products_and_adopted_routes() {
        use crate::transcode::adaptive_attempts::{AttemptWorker, OwnerlessRows, OwnerlessSweep};
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::AttemptPhase;
        let (_dir, runtime, _root, _client, earlier) =
            attempt_root::restarted_bookkeeping_fixture().await;
        let state = output_capture_test_state();
        let live = runtime.owner().owner_id;
        let mut rows = Vec::new();
        for (instance, winner, adopted, before, after) in [
            (
                live,
                false,
                false,
                AttemptPhase::Prepared,
                AttemptPhase::Prepared,
            ),
            (
                live,
                true,
                false,
                AttemptPhase::Winner,
                AttemptPhase::Winner,
            ),
            (live, true, true, AttemptPhase::Winner, AttemptPhase::Winner),
            (
                earlier.rebooted,
                false,
                false,
                AttemptPhase::Prepared,
                AttemptPhase::Closed,
            ),
            (
                earlier.rebooted,
                true,
                false,
                AttemptPhase::Winner,
                AttemptPhase::Closed,
            ),
            (
                earlier.rebooted,
                true,
                true,
                AttemptPhase::Winner,
                AttemptPhase::Winner,
            ),
            (
                earlier.crashed,
                true,
                false,
                AttemptPhase::Winner,
                AttemptPhase::Winner,
            ),
            (
                earlier.crashed,
                true,
                true,
                AttemptPhase::Winner,
                AttemptPhase::Winner,
            ),
        ] {
            let claim = claimed_prepare_before(&state, instance, 1, 600_000)
                .await
                .claim;
            advance_claim(&state, &claim, winner, adopted).await;
            assert_eq!(attempt_phase(&state, &claim).await, before);
            rows.push((claim, after));
        }
        let sweep = || async {
            state
                .transcode
                .close_ownerless_rows(
                    AttemptWorker {
                        node_id: &state.node_id,
                        runtime: &runtime,
                    },
                    OwnerlessRows::All,
                )
                .await
                .expect("sweep")
        };
        assert_eq!(sweep().await, OwnerlessSweep { closed: 2, held: 6 });
        for (claim, after) in &rows {
            assert_eq!(attempt_phase(&state, claim).await, *after);
        }

        // Every adopted route's lease ran out nine minutes ago.
        state
            .store
            .maintain_media_sessions(unix_ms())
            .await
            .expect("maintenance");
        // The Close also needs an expired job lease. Until then the row is
        // held like any other, and the sweep does not fail.
        let (ended, _) = rows
            .iter()
            .find(|(claim, after)| {
                claim.worker_instance_id == earlier.rebooted && *after == AttemptPhase::Winner
            })
            .expect("adopted by the proven instance");
        let lease_end = ended.binding.original_deadline_ms;
        let mut extended = false;
        for revision in 1..=16 {
            let lease = plurx_core::cluster::coordination::Lease {
                resource: format!("session:{}", ended.key.route_incarnation_id),
                owner_node_id: ended.key.worker_node_id.clone(),
                fence: 1,
                revision,
                expires_at_unix_ms: lease_end,
            };
            extended |= state
                .store
                .renew_lease(&lease, lease_end - 1, unix_ms() + 600_000)
                .await
                .expect("job lease renewal")
                .is_some();
        }
        assert!(extended);
        assert_eq!(sweep().await, OwnerlessSweep { closed: 0, held: 6 });
        state
            .store
            .maintain_media_sessions(unix_ms())
            .await
            .expect("maintenance of the job lease");
        assert_eq!(sweep().await, OwnerlessSweep { closed: 1, held: 5 });
        for (claim, after) in &rows {
            let adopted_and_proven =
                claim.worker_instance_id == earlier.rebooted && *after == AttemptPhase::Winner;
            let expected = if adopted_and_proven {
                AttemptPhase::Closed
            } else {
                *after
            };
            assert_eq!(attempt_phase(&state, claim).await, expected);
        }
    }

    /// A pass that the Store could not answer yet runs once it can.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn startup_waits_for_serving_authority_before_it_closes_rows() {
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::AttemptPhase;
        let (_dir, runtime, _root, _client, earlier) =
            attempt_root::restarted_bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let claim = claimed_prepare(&state, earlier.rebooted, 1).await.claim;
        state.cluster.test_fence().validation_set_ready(false).await;
        let maintenance = tokio::sync::watch::Sender::new(());
        let pass = crate::close_previous_adaptive_attempts(
            state.clone(),
            maintenance.subscribe(),
            tokio_util::sync::CancellationToken::new(),
        );
        tokio::pin!(pass);
        // Far more Store reads than the whole pass needs.
        let unready = async {
            for _ in 0..100 {
                assert_eq!(
                    attempt_phase(&state, &claim).await,
                    AttemptPhase::Provisional
                );
            }
        };
        tokio::select! {
            () = &mut pass => panic!("the pass ran without serving authority"),
            () = unready => {}
        }
        state.cluster.test_fence().validation_set_ready(true).await;
        pass.await;
        assert_eq!(attempt_phase(&state, &claim).await, AttemptPhase::Closed);
    }

    /// A row of this process may still be about to register, and a crashed
    /// instance's children may still run. Only proven rows close at startup.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn startup_closes_only_the_rows_of_proven_earlier_instances() {
        use plurx_core::adaptive_resources::runtime::attempt_root;
        use plurx_core::store::adaptive_resource_attempts::AttemptPhase;
        let (_dir, runtime, _root, _client, earlier) =
            attempt_root::restarted_bookkeeping_fixture().await;
        let mut state = output_capture_test_state();
        state.resource_runtime = Some(std::sync::Arc::clone(&runtime));
        let rebooted = claimed_prepare(&state, earlier.rebooted, 1).await.claim;
        let replaced = claimed_prepare(&state, earlier.replaced, 1).await.claim;
        let crashed = claimed_prepare(&state, earlier.crashed, 1).await.claim;
        let live = claimed_prepare(&state, runtime.owner().owner_id, 1)
            .await
            .claim;
        let maintenance = tokio::sync::watch::Sender::new(());
        let passes = crate::close_previous_adaptive_attempts(
            state.clone(),
            maintenance.subscribe(),
            tokio_util::sync::CancellationToken::new(),
        );
        // Far more Store reads than two whole passes need.
        let observe = async {
            for read in 0..200 {
                if read == 100 {
                    maintenance.send_replace(());
                }
                attempt_phase(&state, &live).await;
            }
        };
        tokio::select! {
            () = passes => panic!("a held row ended the passes"),
            () = observe => {}
        }
        for (claim, expected) in [
            (&rebooted, AttemptPhase::Closed),
            (&replaced, AttemptPhase::Closed),
            (&crashed, AttemptPhase::Provisional),
            (&live, AttemptPhase::Provisional),
        ] {
            assert_eq!(attempt_phase(&state, claim).await, expected);
        }
    }

    /// A durable route this node does not own, already outside its lease.
    async fn activate_expired_relay_route(
        state: &AppState,
        session_id: &str,
        incarnation_id: &str,
        user_id: i64,
        recipe_json: String,
    ) {
        let fingerprint = "a".repeat(64);
        state
            .store
            .claim_media_session_request(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id },
                incarnation_id,
                &fingerprint,
                "relay-player",
                incarnation_id,
                1,
                60_000,
            )
            .await
            .expect("claim relay request");
        assert!(state
            .store
            .assign_media_session_request_owner(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id },
                incarnation_id,
                incarnation_id,
                &state.node_id,
                1,
            )
            .await
            .expect("assign relay owner"));
        let activation = plurx_core::domain::MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: incarnation_id.to_owned(),
            session_id: session_id.to_owned(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id },
            playback_id: "relay-player".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: Some(incarnation_id.to_owned()),
            request_fingerprint: fingerprint,
            owner_node_id: state.node_id.clone(),
            recipe_json,
            response_json: relay_start_response(session_id, incarnation_id),
            publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: 1,
            lease_expires_at_ms: 2,
        };
        state
            .store
            .activate_media_session(&activation)
            .await
            .expect("prepare relay route")
            .expect("relay route preparation accepted");
        state
            .store
            .settle_media_session_activation(
                &activation,
                plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                    publication_ready_at_ms: 0,
                },
                activation.now_ms,
            )
            .await
            .expect("confirm relay route")
            .expect("relay route confirmation accepted");
    }

    fn relay_start_response(session_id: &str, incarnation_id: &str) -> String {
        serde_json::to_string(&crate::http::hls::StartResponse {
            hdr10plus: None,
            processed_upgrade: None,
            enhancement: None,
            effective_processing: None,
            delivered_audio: None,
            quality_catalog_status: None,
            display_aware_auto_protocol: Some("route-v1".to_owned()),
            quality_candidate_id: None,
            quality_candidates: None,
            measured_candidate_outputs: None,
            session_id: session_id.to_owned(),
            playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
            duration_ms: Some(60_000),
            start_seconds: 0.0,
            media_origin_ms: Some(0),
            height: 720,
            encoder: "software".to_owned(),
            vod: false,
            startup_seek_ready_ms: None,
            ladder: vec![],
            prior_kbps: None,
            delivered_dynamic_range: Some("sdr".to_owned()),
            delivered_dolby_vision_profile: None,
            delivered_hdr10plus: None,
            control: crate::playback_control::ControlBootstrap::new(
                session_id,
                incarnation_id,
                1,
                crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
            ),
            plan_notes: Vec::new(),
        })
        .expect("relay start response")
    }

    fn relay_control_request(generation: String) -> crate::playback_control::ControlRequestV1 {
        crate::playback_control::ControlRequestV1 {
            intent: None,
            protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
            generation,
            control_epoch: 1,
            client_instance_id: uuid::Uuid::new_v4().to_string(),
            sequence: 1,
            demand: crate::playback_control::PlaybackDemand::Active,
            position_ms: 1_000,
            buffered_from_ms: Some(0),
            buffered_through_ms: 10_000,
            playback_rate: 1.0,
            render_state: crate::playback_control::RenderState::Rendering,
            seek_target_ms: None,
            observed_download_bps: None,
            selection: crate::playback_control::ClientSelection {
                quality: crate::playback_control::QualitySelection::Auto {
                    height: None,
                    candidate_id: None,
                },
                audio_track: None,
                subtitle: crate::playback_control::SubtitleSelection {
                    mode: crate::playback_control::SubtitleMode::Off,
                    track: None,
                },
                audio_offset_ms: 0,
                codec: crate::playback_control::CodecPolicy::Auto,
                dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
            },
            capabilities: Some(crate::playback_control::DynamicCapabilities {
                presentation_target: None,
                decoder_caps: None,
                platform: crate::playback_control::ClientPlatform::Web,
                max_height: 1080,
                codecs: vec![crate::playback_control::CodecPolicy::H264],
                dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
                dual_player_preparation: false,
            }),
            observation: None,
            acknowledgement: None,
            supported_actions: None,
        }
    }

    async fn relay_error_body(response: Response) -> serde_json::Value {
        use http_body_util::BodyExt as _;
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("collect relay body")
            .to_bytes();
        serde_json::from_slice(&bytes).expect("relay errors are JSON objects")
    }

    /// The owner side of the relay decides an owner transition on its own —
    /// it returns before `control_local` ever reaches `verify_authority` — so
    /// it has to classify rather than assume, or the same binary answers one
    /// route two ways depending on which node the client happened to reach.
    ///
    /// This is the ingress/owner race in the flesh: ingress read a live lease
    /// and relayed, and by the time the owner re-read its own route the lease
    /// had run out. An adversarial review found this gate untested and a
    /// mutation reverting it surviving the suite, because signing an internal
    /// request needs a live replicated membership no unit fixture has.
    /// Splitting the signature check off `control_inner` is what makes it
    /// reachable.
    #[tokio::test]
    async fn the_relay_owner_gate_classifies_a_lost_owner_rather_than_asking_for_a_retry() {
        let (_app, state) = super::super::tests::test_app_with_state();
        let user = state
            .store
            .create_user("relay-owner-loss", "hash", false)
            .await
            .expect("relay-owner-loss user");
        let session_id = uuid::Uuid::new_v4().to_string();
        let incarnation_id = uuid::Uuid::new_v4().to_string();
        // Serving EVENT: a readable recipe nothing can ever take over.
        let recipe_json =
            crate::media_sessions::takeover_eligible_route(&session_id, &incarnation_id)
                .recipe_json
                .replace("\"typeless_playlist\":true", "\"typeless_playlist\":false")
                .replace("\"user_id\":7", &format!("\"user_id\":{}", user.id));

        activate_expired_relay_route(&state, &session_id, &incarnation_id, user.id, recipe_json)
            .await;

        let response = control_authorized(
            state.clone(),
            crate::playback_control::ControlRelayRequest {
                session_id: session_id.clone(),
                generation: incarnation_id.clone(),
                expected_owner_node_id: state.node_id.clone(),
                expected_owner_epoch: 1,
                deadline_unix_ms: crate::media_sessions::unix_ms().saturating_add(4_000),
                control: relay_control_request(incarnation_id.clone()),
            },
        )
        .await;

        assert_eq!(
            response.status(),
            StatusCode::GONE,
            "the relay's own gate must not answer a retry for an owner nothing can replace"
        );
        let body = relay_error_body(response).await;
        assert_eq!(body["code"], "owner_lost");
        assert!(
            body.get("retry_after_ms").is_none(),
            "a hint is what all three reporters read as an instruction to keep going"
        );
    }

    /// Its counterpart through the same gate: a rolling session a survivor
    /// could still claim keeps the retryable answer and its hint.
    #[tokio::test]
    async fn the_relay_owner_gate_keeps_a_claimable_owner_retryable() {
        let (_app, state) = super::super::tests::test_app_with_state();
        let user = state
            .store
            .create_user("relay-owner-transition", "hash", false)
            .await
            .expect("relay-owner-transition user");
        let session_id = uuid::Uuid::new_v4().to_string();
        let incarnation_id = uuid::Uuid::new_v4().to_string();
        let recipe_json =
            crate::media_sessions::takeover_eligible_route(&session_id, &incarnation_id)
                .recipe_json
                .replace("\"user_id\":7", &format!("\"user_id\":{}", user.id));

        activate_expired_relay_route(&state, &session_id, &incarnation_id, user.id, recipe_json)
            .await;

        let response = control_authorized(
            state.clone(),
            crate::playback_control::ControlRelayRequest {
                session_id: session_id.clone(),
                generation: incarnation_id.clone(),
                expected_owner_node_id: state.node_id.clone(),
                expected_owner_epoch: 1,
                deadline_unix_ms: crate::media_sessions::unix_ms().saturating_add(4_000),
                control: relay_control_request(incarnation_id.clone()),
            },
        )
        .await;

        assert_eq!(response.status(), StatusCode::TOO_EARLY);
        let body = relay_error_body(response).await;
        assert_eq!(body["code"], "owner_transition");
        assert_eq!(body["retry_after_ms"], 500);
    }

    /// A lost commit response is answered from the durable receipt.
    ///
    /// It used to be answered because the predecessor's route said `ended`,
    /// which is the same fact only while the commit retires it in its own
    /// transaction. §4 has to stop it doing that, so the gate moved to the
    /// receipt — a stricter fence, since it compares every field of the
    /// exchange and only the identical request that produced it can replay.
    /// Retained under its old name's intent: the answer is the durable one,
    /// not whatever the live control plane would say now.
    #[tokio::test]
    async fn the_relay_replays_a_committed_preparation_from_its_durable_receipt() {
        let (_app, state) = super::super::tests::test_app_with_state();
        let user = state
            .store
            .create_user("relay-preparation-replay", "hash", false)
            .await
            .expect("relay preparation user");
        let session_id = uuid::Uuid::new_v4().to_string();
        let incarnation_id = uuid::Uuid::new_v4().to_string();
        let recipe_json =
            crate::media_sessions::takeover_eligible_route(&session_id, &incarnation_id)
                .recipe_json
                .replace("\"user_id\":7", &format!("\"user_id\":{}", user.id));
        activate_expired_relay_route(
            &state,
            &session_id,
            &incarnation_id,
            user.id,
            recipe_json.clone(),
        )
        .await;

        let successor_incarnation = uuid::Uuid::new_v4().to_string();
        let successor_session = uuid::Uuid::new_v4().to_string();
        state
            .store
            .prepare_media_session(&plurx_core::domain::MediaSessionPreparation {
                quality_cancellation_key: None,
                expected_desired_revision: None,
                incarnation_id: successor_incarnation.clone(),
                session_id: successor_session.clone(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: user.id,
                },
                playback_id: "relay-player".to_owned(),
                expected_predecessor_incarnation_id: incarnation_id.clone(),
                expected_predecessor_owner_node_id: state.node_id.clone(),
                expected_predecessor_owner_epoch: 1,
                request_fingerprint: "b".repeat(64),
                owner_node_id: state.node_id.clone(),
                recipe_json,
                response_json: relay_start_response(&successor_session, &successor_incarnation),
                media_origin_ms: 0,
                now_ms: 3,
                deadline_ms: 60_000,
            })
            .await
            .expect("stage successor")
            .expect("successor accepted");

        let mut control = relay_control_request(incarnation_id.clone());
        control.sequence = 2;
        control.capabilities = None;
        control.supported_actions = Some(vec![
            crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
        ]);
        control.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
            action_id: uuid::Uuid::new_v4().to_string(),
            state: crate::playback_control::AcknowledgementState::Committed,
            buffered_through_ms: None,
            // The successor was staged at origin 0; a commit echoes it.
            committed_media_origin_ms: Some(0),
            first_frame_unix_ms: Some(4),
        });
        let response_time = crate::media_sessions::unix_ms();
        let response = crate::playback_control::ControlResponseV1 {
            protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
            generation: incarnation_id.clone(),
            control_epoch: 1,
            accepted_sequence: 2,
            server_time_unix_ms: response_time,
            lease: crate::playback_control::PlaybackLeaseView {
                state: "active".to_owned(),
                renew_after_ms: crate::playback_control::NEXT_EXCHANGE_MS,
                expires_at_unix_ms: response_time.saturating_add(1_000),
            },
            delivery: crate::playback_control::DeliveryView {
                presentation: "vod".to_owned(),
                producer_state: "complete".to_owned(),
                produced_through_ms: None,
                fetched_through_ms: 0,
                delivered_bps: None,
                delivered_idle_ms: None,
                recent_producer_speed: None,
                client_runway_ms: 0,
                admitted: None,
                producer_decision: None,
                hold_reason: None,
                subtitle_readiness: None,
                subtitle_revision: None,
                preparation: None,
                owner_node_hash: "n-0123456789abcdef".to_owned(),
                owner_epoch: 1,
            },
            effective_selection: crate::playback_control::EffectiveSelection {
                audio_alternates: false,
                candidate_id: None,
                quality_auto: true,
                height: 720,
                audio_track: None,
                subtitle_burn: None,
                audio_offset_ms: 0,
                codec: "server_selected".to_owned(),
                dynamic_range: Some("sdr".to_owned()),
            },
            action: crate::playback_control::ControlAction::None,
        };
        let receipt = plurx_core::domain::MediaSessionTerminalAck {
            incarnation_id: incarnation_id.clone(),
            session_id: session_id.clone(),
            owner_node_id: state.node_id.clone(),
            owner_epoch: 1,
            client_instance_id: control.client_instance_id.clone(),
            sequence: 2,
            request_fingerprint: control.fingerprint().expect("control fingerprint"),
            response_json: serde_json::json!({
                "platform": crate::playback_control::ClientPlatform::Web,
                "response": response,
            })
            .to_string(),
            expires_at_ms: crate::media_sessions::unix_ms().saturating_add(60_000),
            updated_at_ms: crate::media_sessions::unix_ms(),
        };
        state
            .store
            .commit_media_session_preparation(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
                "relay-player",
                &plurx_core::domain::MediaSessionPreparationCommitRequest {
                    expected_desired_revision: None,
                    staged_incarnation_id: successor_incarnation,
                    expected_predecessor_owner_node_id: state.node_id.clone(),
                    expected_predecessor_owner_epoch: 1,
                    now_ms: 4,
                    lease_expires_at_ms: 900_000,
                    control_receipt: Some(receipt),
                },
            )
            .await
            .expect("commit successor")
            .expect("successor commit wins");

        let relayed = control_authorized(
            state.clone(),
            crate::playback_control::ControlRelayRequest {
                session_id,
                generation: incarnation_id,
                expected_owner_node_id: state.node_id.clone(),
                expected_owner_epoch: 1,
                deadline_unix_ms: crate::media_sessions::unix_ms().saturating_add(4_000),
                control,
            },
        )
        .await;
        let status = relayed.status();
        let body = relay_error_body(relayed).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["accepted_sequence"], 2);
        assert_eq!(body["action"]["type"], "none");
    }

    #[tokio::test]
    async fn remote_start_requires_current_local_serving_authority() {
        let (_app, state) = super::super::tests::test_app_with_state();
        let (_, first_generation) = admit_remote_start_serving_authority(&state)
            .unwrap_or_else(|_| panic!("initial serving authority"));

        state.cluster.test_fence().validation_set_ready(false).await;
        assert!(matches!(
            admit_remote_start_serving_authority(&state),
            Err(RemoteStartError::ServingFence)
        ));
        let response = RemoteStartError::ServingFence.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(header::RETRY_AFTER),
            Some(&HeaderValue::from_static("1"))
        );

        state.cluster.test_fence().validation_set_ready(true).await;
        let (authority, recovered_generation) = admit_remote_start_serving_authority(&state)
            .unwrap_or_else(|_| panic!("recovered serving authority"));
        assert_ne!(recovered_generation, first_generation);
        assert!(authority.is_current(recovered_generation));
        assert!(!authority.is_current(first_generation));
    }

    #[tokio::test]
    async fn relayed_hls_read_waits_for_owner_recovery_before_resolving_the_route() {
        let (_app, state) = super::super::tests::test_app_with_state();
        let _owner = tokio::spawn(
            std::sync::Arc::clone(&state.transcode)
                .serving_fence_loop(state.cluster.test_fence().subscribe()),
        );
        state.transcode.outage_owner_started().await;
        state.cluster.test_fence().validation_set_ready(false).await;

        let request = || RelayRequest {
            session_id: uuid::Uuid::new_v4().to_string(),
            resource: RelayResource::Status,
            deadline_unix_ms: unix_ms().saturating_add(4_000),
            headers: Default::default(),
        };
        let run = |request: RelayRequest| {
            let state = &state;
            async move {
                let deadline = relay_deadline(&request).expect("live relay budget");
                match hold_relayed_read(state, deadline).await {
                    Ok(()) => relay_authorized(state, request, deadline).await,
                    Err(response) => response,
                }
            }
        };
        {
            let read = run(request());
            tokio::pin!(read);
            assert!(
                futures_util::poll!(read.as_mut()).is_pending(),
                "the relay must wait while its owner is fenced"
            );
            state.cluster.test_fence().validation_set_ready(true).await;
            // The recovered owner must consult the real Store before reporting
            // absence. The route deadline uses both standard and Tokio clocks.
            assert_eq!(read.await.status(), StatusCode::NOT_FOUND);
        }

        state.cluster.test_fence().validation_set_ready(false).await;
        tokio::time::pause();
        let mut short_request = request();
        let allowance = plurx_core::cluster::timing::media::RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE;
        let held_budget = Duration::from_millis(250);
        let wire_budget = allowance + held_budget;
        short_request.deadline_unix_ms = unix_ms().saturating_add(wire_budget.as_millis() as i64);
        let held_read = run(short_request);
        tokio::pin!(held_read);
        assert!(futures_util::poll!(held_read.as_mut()).is_pending());
        // Allow for Tokio's millisecond timer rounding without allowing the
        // held read to wait for the five-second outage grace.
        let response = tokio::time::timeout(held_budget + Duration::from_millis(2), held_read)
            .await
            .expect("held read must finish within its wire budget");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(relay_error_body(response).await["code"], "serving_fenced");
    }

    #[tokio::test]
    async fn remote_start_pin_error_is_returned_to_the_guarded_start() {
        let result = pin_shared_session_before_deadline(
            tokio::time::Instant::now() + Duration::from_secs(1),
            async {
                Err(plurx_core::error::StoreError::Database(
                    "injected pin failure".to_owned(),
                ))
            },
        )
        .await;
        assert_eq!(
            result,
            Err(crate::transcode::start_infrastructure_error(
                "pinning the shared cache session: database error: injected pin failure"
            ))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn remote_start_pin_timeout_is_bound_to_the_start_deadline() {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let pin = std::future::pending::<Result<bool, plurx_core::error::StoreError>>();
        let pending = pin_shared_session_before_deadline(deadline, pin);
        tokio::pin!(pending);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(
            pending.await,
            Err(crate::transcode::start_infrastructure_error(
                "shared cache pin exceeded the start deadline"
            ))
        );
    }

    #[test]
    fn remote_start_ownership_status_is_explicit_and_legacy_replays_fail_closed() {
        let mut negotiated = HeaderMap::new();
        negotiated.insert(
            REMOTE_START_OWNERSHIP_HEADER,
            HeaderValue::from_static(REMOTE_START_OWNERSHIP_V1),
        );
        assert_eq!(
            remote_start_success_status(&negotiated, true),
            StatusCode::CREATED
        );
        assert_eq!(
            remote_start_success_status(&negotiated, false),
            StatusCode::ALREADY_REPORTED
        );

        let legacy = HeaderMap::new();
        assert_eq!(remote_start_success_status(&legacy, true), StatusCode::OK);
        assert_eq!(
            remote_start_success_status(&legacy, false),
            StatusCode::CONFLICT
        );
    }

    #[tokio::test(start_paused = true)]
    async fn remote_start_request_cancellation_drops_the_inflight_pin() {
        struct PinDropProbe(Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

        impl Drop for PinDropProbe {
            fn drop(&mut self) {
                if let Some(dropped) = self.0.take() {
                    dropped.store(true, std::sync::atomic::Ordering::Release);
                }
            }
        }

        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let probe = PinDropProbe(Some(std::sync::Arc::clone(&dropped)));
        let task = tokio::spawn(pin_shared_session_before_deadline(
            tokio::time::Instant::now() + Duration::from_secs(5),
            async move {
                let _probe = probe;
                std::future::pending::<Result<bool, plurx_core::error::StoreError>>().await
            },
        ));
        task.abort();
        let _ = task.await;
        assert!(
            dropped.load(std::sync::atomic::Ordering::Acquire),
            "request cancellation must drop the in-flight pin operation"
        );
    }

    #[test]
    fn active_lease_expiring_after_classification_is_transition_not_gone() {
        let route = plurx_core::domain::MediaSessionRoute {
            recovery_epoch: String::new(),
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: uuid::Uuid::new_v4().to_string(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            playback_id: "relay-expiry".to_owned(),
            request_fingerprint: "a".repeat(64),
            owner_node_id: "node-a".to_owned(),
            owner_epoch: 1,
            lease_expires_at_ms: 10_000,
            state: "active".to_owned(),
            terminal_reason: None,
            publication_ready_at_ms: 0,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            produced_playable_through_ms: 0,
            fetched_through_ms: 0,
            media_origin_ms: 0,
            media_sequence: 0,
            discontinuity_sequence: 0,
            updated_at_ms: 1,
            drain_deadline_ms: None,
        };
        assert_eq!(
            post_classification_route_rejection(&RelayResource::Status, &route, 10_000),
            Some(StatusCode::CONFLICT)
        );
        let mut ended = route;
        ended.state = "ended".to_owned();
        assert_eq!(
            post_classification_route_rejection(&RelayResource::Status, &ended, 9_999),
            Some(StatusCode::GONE)
        );
    }

    #[test]
    fn remote_exact_abort_preserves_release_reason_and_legacy_default() {
        let mut request = RemoteAbortRequest {
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: uuid::Uuid::new_v4().to_string(),
            expected_owner_epoch: 1,
            reason: Some("released by client".to_owned()),
        };
        assert_eq!(remote_abort_reason(&request), "released by client");
        request.reason = None;
        assert_eq!(remote_abort_reason(&request), "cluster start aborted");
    }

    #[test]
    fn legacy_range_only_relay_is_downgraded_at_the_receiving_endpoint() {
        let request: RelayRequest = serde_json::from_value(serde_json::json!({
            "session_id": uuid::Uuid::new_v4().to_string(),
            "resource": {
                "resource": "segment",
                "segment": "seg00001.m4s"
            },
            "deadline_unix_ms": unix_ms().saturating_add(1_000),
            "headers": {
                "range": "bytes=10-19"
            }
        }))
        .expect("legacy relay envelope");
        assert_eq!(request.headers.range.as_deref(), Some("bytes=10-19"));
        assert!(request.headers.if_range.is_none());

        let sanitized = sanitize_unversioned_relay(request);
        assert!(sanitized.headers.range.is_none());
        assert!(sanitized.headers.if_range.is_none());
        assert_eq!(sanitized.headers.if_none_match, None);
    }
}
